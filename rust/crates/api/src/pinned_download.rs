//! Downloads of files whose size and SHA-256 are known in advance.
//!
//! Model and engine files run to many gigabytes, so a dropped connection
//! must not cost the bytes already on disk: the transfer retries by itself,
//! continues from the partial file, and a later attempt continues it too.

use anyhow::{anyhow, bail, Context, Result};
use reqwest::{header, Client, Response, StatusCode};
use sha2::{Digest, Sha256};
use std::io::SeekFrom;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

/// Attempts in a row that may bring no new byte before giving up.
const MAX_IDLE_ATTEMPTS: u32 = 8;
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// A connection that delivers nothing for this long is dropped and retried.
const STALL_TIMEOUT: Duration = Duration::from_secs(60);
const POLICY_POLL: Duration = Duration::from_millis(250);

/// Stops one download or installation. Quitting only pauses it, so the next
/// start continues the partial files; the user's own Cancel discards them.
#[derive(Debug, Clone, Default)]
pub(crate) struct StopSignal {
    token: CancellationToken,
    discard: Arc<AtomicBool>,
}

impl StopSignal {
    pub(crate) fn cancel(&self) {
        self.discard.store(true, Ordering::Release);
        self.token.cancel();
    }

    pub(crate) fn pause(&self) {
        self.token.cancel();
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.token.is_cancelled()
    }

    pub(crate) fn discards_partial_files(&self) -> bool {
        self.discard.load(Ordering::Acquire)
    }

    pub(crate) async fn stopped(&self) {
        self.token.cancelled().await;
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PinnedFile<'a> {
    pub url: &'a str,
    pub bytes: u64,
    pub sha256: &'a str,
}

enum Failure {
    /// Worth another attempt from where the file stands.
    Retry(anyhow::Error),
    Stop(anyhow::Error),
}

/// Bring `partial` to the complete, verified file. On error the partial file
/// stays for the next attempt, unless its content turned out to be wrong.
pub(crate) async fn fetch(
    client: &Client,
    file: PinnedFile<'_>,
    partial: &Path,
    stop: &StopSignal,
    network_allowed: &impl Fn() -> Result<()>,
    mut on_progress: impl FnMut(u64),
) -> Result<()> {
    // Not append mode: Windows refuses to shorten a file opened that way.
    // Reading the existing bytes leaves the position at the end.
    let mut output = tokio::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(partial)
        .await
        .with_context(|| format!("cannot open partial file {}", partial.display()))?;
    let mut hasher = Sha256::new();
    let mut received = hash_existing(&mut output, &mut hasher, stop, &mut on_progress).await?;
    if received > file.bytes {
        restart(&mut output, &mut hasher, &mut received).await?;
    }

    let mut idle_attempts = 0;
    while received < file.bytes {
        let before = received;
        let attempt = transfer(
            client,
            file,
            &mut output,
            &mut hasher,
            &mut received,
            stop,
            network_allowed,
            &mut on_progress,
        )
        .await;
        output.flush().await.context("could not write the file")?;
        let error = match attempt {
            Ok(()) => continue,
            Err(Failure::Stop(error)) => return Err(error),
            Err(Failure::Retry(error)) => error,
        };
        idle_attempts = if received > before {
            0
        } else {
            idle_attempts + 1
        };
        if idle_attempts >= MAX_IDLE_ATTEMPTS {
            return Err(error.context("the download kept failing; start it again to continue"));
        }
        let wait = Duration::from_millis(500 << idle_attempts).min(MAX_BACKOFF);
        tracing::info!("download interrupted at {received} bytes, retrying: {error:#}");
        let resume_at = tokio::time::Instant::now() + wait;
        while tokio::time::Instant::now() < resume_at {
            tokio::select! {
                _ = stop.stopped() => bail!("download canceled"),
                _ = tokio::time::sleep(POLICY_POLL) => network_allowed()?,
            }
        }
    }
    output
        .sync_all()
        .await
        .context("could not save the downloaded file")?;
    drop(output);

    let actual = format!("{:x}", hasher.finalize());
    if !actual.eq_ignore_ascii_case(file.sha256) {
        let _ = tokio::fs::remove_file(partial).await;
        bail!("The downloaded file failed its SHA-256 check and was deleted.");
    }
    Ok(())
}

async fn hash_existing(
    output: &mut tokio::fs::File,
    hasher: &mut Sha256,
    stop: &StopSignal,
    on_progress: &mut impl FnMut(u64),
) -> Result<u64> {
    let mut received = 0;
    let mut buffer = vec![0_u8; 1024 * 1024];
    loop {
        if stop.is_stopped() {
            bail!("download canceled");
        }
        let count = output
            .read(&mut buffer)
            .await
            .context("could not read the partial file")?;
        if count == 0 {
            return Ok(received);
        }
        hasher.update(&buffer[..count]);
        received += count as u64;
        on_progress(received);
    }
}

async fn restart(
    output: &mut tokio::fs::File,
    hasher: &mut Sha256,
    received: &mut u64,
) -> Result<()> {
    output
        .set_len(0)
        .await
        .context("could not restart the partial file")?;
    output
        .seek(SeekFrom::Start(0))
        .await
        .context("could not restart the partial file")?;
    *hasher = Sha256::new();
    *received = 0;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn transfer(
    client: &Client,
    file: PinnedFile<'_>,
    output: &mut tokio::fs::File,
    hasher: &mut Sha256,
    received: &mut u64,
    stop: &StopSignal,
    network_allowed: &impl Fn() -> Result<()>,
    on_progress: &mut impl FnMut(u64),
) -> Result<(), Failure> {
    let mut request = client.get(file.url);
    if *received > 0 {
        request = request.header(header::RANGE, format!("bytes={received}-"));
    }
    let mut response = guarded(stop, network_allowed, async move {
        request
            .send()
            .await
            .map_err(|_| anyhow!("could not connect to the download server"))
    })
    .await?;
    // Check the whole answer before touching the bytes already on disk.
    let start = offered_start(&response, *received, file.bytes)?;
    if response
        .content_length()
        .is_some_and(|length| length != file.bytes - start)
    {
        return Err(Failure::Stop(anyhow!(
            "The download server advertised an unexpected file size."
        )));
    }
    if start < *received {
        // This server cannot continue a file; take it from the beginning.
        restart(output, hasher, received)
            .await
            .map_err(Failure::Stop)?;
    }
    while *received < file.bytes {
        let chunk = guarded(stop, network_allowed, async {
            response
                .chunk()
                .await
                .map_err(|_| anyhow!("the connection dropped during the download"))
        })
        .await?;
        let Some(chunk) = chunk else {
            return Err(Failure::Retry(anyhow!("the download ended early")));
        };
        if *received + chunk.len() as u64 > file.bytes {
            return Err(Failure::Stop(anyhow!(
                "The download is larger than its pinned size."
            )));
        }
        output
            .write_all(&chunk)
            .await
            .map_err(|error| Failure::Stop(anyhow!(error).context("could not write the file")))?;
        hasher.update(&chunk);
        *received += chunk.len() as u64;
        on_progress(*received);
    }
    Ok(())
}

/// Where in the file the server's answer begins: at `received`, or at 0 when
/// it sends the whole file.
fn offered_start(response: &Response, received: u64, total: u64) -> Result<u64, Failure> {
    let status = response.status();
    if status == StatusCode::OK {
        return Ok(0);
    }
    if status == StatusCode::PARTIAL_CONTENT {
        let range = response
            .headers()
            .get(header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        if range == format!("bytes {received}-{}/{total}", total - 1) {
            return Ok(received);
        }
        return Err(Failure::Stop(anyhow!(
            "The download server sent a different part of the file than requested."
        )));
    }
    if status.is_redirection() {
        return Err(Failure::Stop(anyhow!(
            "The download redirected too often or outside the trusted HTTPS hosts."
        )));
    }
    let error = anyhow!("The download server returned HTTP {}.", status.as_u16());
    let temporary = status.is_server_error()
        || matches!(
            status,
            StatusCode::TOO_MANY_REQUESTS | StatusCode::REQUEST_TIMEOUT
        );
    Err(if temporary {
        Failure::Retry(error)
    } else {
        Failure::Stop(error)
    })
}

/// Run one network step, ending it on cancellation, on a revoked network
/// policy, or when nothing arrives for [`STALL_TIMEOUT`].
async fn guarded<T>(
    stop: &StopSignal,
    network_allowed: &impl Fn() -> Result<()>,
    step: impl std::future::Future<Output = Result<T>>,
) -> Result<T, Failure> {
    let stalled = tokio::time::sleep(STALL_TIMEOUT);
    tokio::pin!(step, stalled);
    loop {
        network_allowed().map_err(Failure::Stop)?;
        tokio::select! {
            _ = stop.stopped() => return Err(Failure::Stop(anyhow!("download canceled"))),
            result = &mut step => return result.map_err(Failure::Retry),
            _ = &mut stalled => return Err(Failure::Retry(anyhow!("the download stalled"))),
            _ = tokio::time::sleep(POLICY_POLL) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    /// Serves `body`, cutting each connection after the next entry of `cuts`
    /// bytes, and returns the `Range` header of every request.
    async fn flaky_server(
        body: Vec<u8>,
        cuts: Vec<usize>,
        ranges: bool,
    ) -> (String, tokio::task::JoinHandle<Vec<Option<u64>>>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let mut starts = Vec::new();
            for cut in cuts {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = vec![0_u8; 4096];
                let count = stream.read(&mut request).await.unwrap();
                let request = String::from_utf8_lossy(&request[..count]).to_ascii_lowercase();
                let start = request
                    .split("range: bytes=")
                    .nth(1)
                    .and_then(|rest| rest.split('-').next())
                    .and_then(|start| start.parse::<u64>().ok());
                starts.push(start);
                let from = start.filter(|_| ranges).unwrap_or(0) as usize;
                let status = if from > 0 {
                    "206 Partial Content"
                } else {
                    "200 OK"
                };
                let rest = &body[from..];
                let head = format!(
                    "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\
                     Content-Range: bytes {from}-{}/{}\r\n\r\n",
                    rest.len(),
                    body.len() - 1,
                    body.len()
                );
                stream.write_all(head.as_bytes()).await.unwrap();
                stream
                    .write_all(&rest[..cut.min(rest.len())])
                    .await
                    .unwrap();
                stream.shutdown().await.unwrap();
            }
            starts
        });
        (url, task)
    }

    fn partial_path() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("pivon-pinned-{}.part", uuid::Uuid::new_v4()))
    }

    async fn run(url: &str, body: &[u8], partial: &Path) -> Result<()> {
        let sha256 = format!("{:x}", Sha256::digest(body));
        let file = PinnedFile {
            url,
            bytes: body.len() as u64,
            sha256: &sha256,
        };
        fetch(
            &Client::new(),
            file,
            partial,
            &StopSignal::default(),
            &|| Ok(()),
            |_| {},
        )
        .await
    }

    #[tokio::test]
    async fn a_dropped_connection_continues_where_it_stopped() {
        let body: Vec<u8> = (0..=255).collect();
        let (url, server) = flaky_server(body.clone(), vec![100, 50, 999], true).await;
        let partial = partial_path();
        run(&url, &body, &partial).await.unwrap();
        assert_eq!(std::fs::read(&partial).unwrap(), body);
        assert_eq!(server.await.unwrap(), [None, Some(100), Some(150)]);
        std::fs::remove_file(partial).unwrap();
    }

    #[tokio::test]
    async fn a_later_attempt_uses_the_partial_file_and_a_server_without_ranges_restarts() {
        let body: Vec<u8> = (0..=255).collect();
        for ranges in [true, false] {
            let partial = partial_path();
            std::fs::write(&partial, &body[..40]).unwrap();
            let (url, server) = flaky_server(body.clone(), vec![999], ranges).await;
            run(&url, &body, &partial).await.unwrap();
            assert_eq!(std::fs::read(&partial).unwrap(), body);
            assert_eq!(server.await.unwrap(), [Some(40)]);
            std::fs::remove_file(partial).unwrap();
        }
    }

    #[tokio::test]
    async fn a_partial_file_larger_than_the_download_starts_over() {
        let body: Vec<u8> = (0..=255).collect();
        let partial = partial_path();
        std::fs::write(&partial, [9_u8; 300]).unwrap();
        let (url, server) = flaky_server(body.clone(), vec![999], true).await;
        run(&url, &body, &partial).await.unwrap();
        assert_eq!(std::fs::read(&partial).unwrap(), body);
        assert_eq!(server.await.unwrap(), [None]);
        std::fs::remove_file(partial).unwrap();
    }

    #[tokio::test]
    async fn wrong_content_is_deleted() {
        let body = vec![7_u8; 64];
        let partial = partial_path();
        std::fs::write(&partial, [9_u8; 32]).unwrap();
        let (url, server) = flaky_server(body.clone(), vec![999], true).await;
        let error = run(&url, &body, &partial).await.unwrap_err();
        assert!(error.to_string().contains("SHA-256"), "{error}");
        assert!(!partial.exists());
        server.await.unwrap();
    }

    /// Answers one request with `head` and `body`.
    async fn answer_once(head: &str, body: &[u8]) -> String {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        let answer = [head.as_bytes(), b"Connection: close\r\n\r\n", body].concat();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = stream.read(&mut [0_u8; 4096]).await;
            let _ = stream.write_all(&answer).await;
            let _ = stream.shutdown().await;
        });
        url
    }

    #[tokio::test]
    async fn a_wrong_answer_leaves_the_partial_file_alone() {
        let body: Vec<u8> = (0..=255).collect();
        for head in [
            // A captive portal's page, an empty success, and another range.
            "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n",
            "HTTP/1.1 204 No Content\r\n",
            "HTTP/1.1 206 Partial Content\r\nContent-Length: 216\r\nContent-Range: bytes 0-215/256\r\n",
            "HTTP/1.1 206 Partial Content\r\nContent-Length: 216\r\n",
            "HTTP/1.1 302 Found\r\nContent-Length: 0\r\n",
        ] {
            let partial = partial_path();
            std::fs::write(&partial, &body[..40]).unwrap();
            let url = answer_once(head, b"login").await;
            run(&url, &body, &partial).await.unwrap_err();
            assert_eq!(std::fs::read(&partial).unwrap(), &body[..40], "{head}");
            std::fs::remove_file(partial).unwrap();
        }
    }
}
