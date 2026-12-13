//! Shared primitive for managed loopback child processes (`llama-server`, SearXNG).
//!
//! Owns child process group / Job Object containment, bounded stderr capture,
//! loopback port conflict checks, listener-owner verification, cancellable
//! readiness polling, and guaranteed reap/shutdown.

use anyhow::{anyhow, Context, Result};
use pivon_tools::shell::ProcessContainment;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::process::ExitStatus;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Child;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

pub(crate) enum PortAvailability {
    Available,
    Occupied,
    Error(std::io::Error),
}

pub(crate) fn check_port_available(port: u16) -> PortAvailability {
    match TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)) {
        Ok(listener) => {
            drop(listener);
            PortAvailability::Available
        }
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => PortAvailability::Occupied,
        Err(error) => PortAvailability::Error(error),
    }
}

#[cfg(any(windows, test))]
pub(crate) fn parse_listening_pid(output: &str, port: u16) -> Option<u32> {
    output.lines().find_map(|line| {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() < 5
            || !fields[0].eq_ignore_ascii_case("TCP")
            || !fields[3].eq_ignore_ascii_case("LISTENING")
            || fields[1].rsplit_once(':')?.1.parse::<u16>().ok() != Some(port)
        {
            return None;
        }
        fields[4].parse().ok()
    })
}

pub(crate) async fn verify_listener_owner(
    port: u16,
    child_pid: Option<u32>,
    label: &str,
) -> std::result::Result<(), String> {
    if listener_ready(port, child_pid, label).await? {
        Ok(())
    } else {
        Err(format!("No verified {label} listener on port {port}"))
    }
}

/// False means startup is still pending. A conflicting owner is an error.
pub(crate) async fn listener_ready(
    port: u16,
    child_pid: Option<u32>,
    label: &str,
) -> std::result::Result<bool, String> {
    let expected_pid =
        child_pid.ok_or_else(|| format!("the managed {label} child has no process ID"))?;
    #[cfg(windows)]
    {
        let system_root = std::env::var_os("SystemRoot").ok_or_else(|| {
            "Windows SystemRoot is unavailable for listener ownership verification".to_string()
        })?;
        let netstat = std::path::PathBuf::from(system_root)
            .join("System32")
            .join("netstat.exe");
        let mut command = tokio::process::Command::new(netstat);
        command
            .args(["-ano", "-p", "tcp"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(2), command.output())
            .await
            .map_err(|_| "timed out checking the Windows listener process ID".to_string())?
            .map_err(|error| {
                format!("could not inspect the Windows listener process ID: {error}")
            })?;
        if !output.status.success() {
            return Err("Windows netstat could not confirm the listener process ID".into());
        }
        let output = String::from_utf8_lossy(&output.stdout);
        let mut listener_pids = output
            .lines()
            .filter_map(|line| parse_listening_pid(line, port))
            .collect::<Vec<_>>();
        listener_pids.sort_unstable();
        listener_pids.dedup();
        if listener_pids.is_empty() {
            Ok(false)
        } else if listener_pids.as_slice() == [expected_pid] {
            Ok(true)
        } else {
            Err(format!(
                "127.0.0.1:{port} is not owned by the managed {label} child (child PID {expected_pid}, listener PIDs {listener_pids:?})"
            ))
        }
    }
    #[cfg(not(windows))]
    {
        let mut command = tokio::process::Command::new("lsof");
        command
            .args(["-nP", &format!("-iTCP:{port}"), "-sTCP:LISTEN", "-t"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let output = match tokio::time::timeout(Duration::from_secs(2), command.output()).await {
            Ok(Ok(output)) => output,
            Ok(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(format!("Cannot verify {label} ownership. Install lsof and retry."));
            }
            Ok(Err(error)) => {
                return Err(format!(
                    "could not inspect the Unix listener process ID via lsof: {error}"
                ));
            }
            Err(_) => {
                return Err("timed out checking the Unix listener process ID".to_string());
            }
        };
        if output.status.code() == Some(1) && output.stdout.is_empty() && output.stderr.is_empty() {
            return Ok(false);
        }
        if !output.status.success() {
            return Err(format!(
                "lsof could not confirm the {label} listener process ID on 127.0.0.1:{port}"
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut listener_pids = stdout
            .lines()
            .filter_map(|line| line.trim().parse::<u32>().ok())
            .collect::<Vec<_>>();
        listener_pids.sort_unstable();
        listener_pids.dedup();
        if listener_pids.is_empty() {
            Ok(false)
        } else if listener_pids.as_slice() == [expected_pid] {
            Ok(true)
        } else {
            Err(format!(
                "127.0.0.1:{port} is not owned by the managed {label} child (child PID {expected_pid}, listener PIDs {listener_pids:?})"
            ))
        }
    }
}

pub(crate) async fn capture_bounded_stream<R>(
    mut pipe: R,
    captured: Arc<Mutex<String>>,
    limit: usize,
) where
    R: AsyncRead + Unpin,
{
    let mut buffer = [0u8; 1024];
    loop {
        let read = match pipe.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        let chunk = String::from_utf8_lossy(&buffer[..read]);
        let mut stored = captured.lock().await;
        if stored.len() >= limit {
            continue;
        }
        for character in chunk.chars() {
            if stored.len() + character.len_utf8() > limit {
                break;
            }
            stored.push(character);
        }
    }
}

pub(crate) async fn finish_task(handle: JoinHandle<()>, timeout: Duration) {
    let mut handle = handle;
    if tokio::time::timeout(timeout, &mut handle).await.is_err() {
        handle.abort();
        let _ = handle.await;
    }
}

/// Owned child process with optional Job Object containment, bounded stderr,
/// and async reader tasks that are joined or aborted on reap/shutdown.
pub(crate) struct LoopbackChild {
    child: Option<Child>,
    pid: Option<u32>,
    _containment: Option<ProcessContainment>,
    stderr_text: Arc<Mutex<String>>,
    readers: Vec<JoinHandle<()>>,
}

impl LoopbackChild {
    pub(crate) fn new(
        child: Child,
        containment: Option<ProcessContainment>,
        stderr_text: Arc<Mutex<String>>,
        readers: Vec<JoinHandle<()>>,
    ) -> Self {
        let pid = child.id();
        Self {
            child: Some(child),
            pid,
            _containment: containment,
            stderr_text,
            readers,
        }
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        self.pid
    }

    pub(crate) fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        match self.child.as_mut() {
            Some(child) => child.try_wait(),
            None => Ok(None),
        }
    }

    #[cfg(test)]
    pub(crate) async fn wait(&mut self) -> std::io::Result<ExitStatus> {
        self.child
            .as_mut()
            .expect("child present for wait")
            .wait()
            .await
    }

    pub(crate) async fn stderr_snapshot(&self) -> String {
        self.stderr_text.lock().await.trim().to_owned()
    }

    pub(crate) async fn finish_readers(&mut self, timeout: Duration) {
        for handle in self.readers.drain(..) {
            finish_task(handle, timeout).await;
        }
    }

    pub(crate) async fn reap_exited(&mut self, reader_timeout: Duration) {
        self.child.take();
        self.pid = None;
        self.finish_readers(reader_timeout).await;
    }

    pub(crate) async fn kill_and_reap(
        &mut self,
        stop_timeout: Duration,
        reader_timeout: Duration,
        label: &str,
    ) -> Result<Option<ExitStatus>> {
        let Some(child) = self.child.as_mut() else {
            return Ok(None);
        };
        if child.try_wait()?.is_none() {
            #[cfg(unix)]
            if let Some(group) = self.pid.and_then(|pid| libc::pid_t::try_from(pid).ok()) {
                // The child leads its own process group (`process_group(0)`);
                // never signal groups 0 or 1.
                if group > 1 {
                    // SAFETY: plain syscall addressing one owned process group.
                    let _ = unsafe { libc::kill(-group, libc::SIGKILL) };
                }
            }
            child
                .start_kill()
                .with_context(|| format!("send termination to the owned {label} child"))?;
        }
        let status = match tokio::time::timeout(stop_timeout, child.wait()).await {
            Ok(Ok(status)) => status,
            Ok(Err(error)) => {
                return Err(error)
                    .with_context(|| format!("wait for owned {label} child termination"))
            }
            Err(_) => {
                return Err(anyhow!(
                "timed out waiting for the owned {label} child; ownership is retained for cleanup"
            ))
            }
        };
        self.child.take();
        self.pid = None;
        self.finish_readers(reader_timeout).await;
        Ok(Some(status))
    }
}

impl Drop for LoopbackChild {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            #[cfg(unix)]
            if let Some(group) = self
                .pid
                .take()
                .and_then(|pid| libc::pid_t::try_from(pid).ok())
            {
                if group > 1 {
                    // SAFETY: plain syscall addressing one owned process group.
                    let _ = unsafe { libc::kill(-group, libc::SIGKILL) };
                }
            }
            let _ = child.start_kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_listening_pid_matches_exact_tcp_port() {
        let netstat = "\
  Proto  Local Address          Foreign Address        State           PID
  TCP    127.0.0.1:8888         0.0.0.0:0              LISTENING       4242
  TCP    127.0.0.1:88880        0.0.0.0:0              LISTENING       9999
";
        assert_eq!(parse_listening_pid(netstat, 8888), Some(4242));
        assert_eq!(parse_listening_pid(netstat, 8080), None);
    }

    #[tokio::test]
    async fn capture_bounded_stream_respects_byte_limit() {
        let captured = Arc::new(Mutex::new(String::new()));
        let data = b"abcdef";
        capture_bounded_stream(&data[..], Arc::clone(&captured), 4).await;
        assert_eq!(&*captured.lock().await, "abcd");
    }
}
