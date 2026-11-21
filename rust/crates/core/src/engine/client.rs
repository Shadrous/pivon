use anyhow::{Context, Result};
use futures_util::StreamExt;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub(crate) fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

fn is_loopback_url(url: &reqwest::Url) -> bool {
    url.host_str().is_some_and(is_loopback_host)
}

/// Validate inference redirect destinations synchronously before reqwest
/// forwards a request to them. Local inference may remain loopback-only while
/// offline; remote destinations require the current public-network policy.
pub(super) fn inference_redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        let source_is_loopback = attempt.previous().first().is_some_and(is_loopback_url);
        let destination_is_loopback = is_loopback_url(attempt.url());

        if source_is_loopback && !destination_is_loopback {
            return attempt.error("loopback inference cannot redirect to a public host");
        }
        if !destination_is_loopback
            && !piertanova_tools::ToolExecutionPolicy::current()
                .allows(piertanova_tools::ToolCapability::PublicNetwork)
        {
            return attempt.error("remote inference redirect revoked by application policy");
        }

        attempt.follow()
    })
}

/// Longest an inference engine may stay silent: no response, or no new
/// streamed data, for this long fails the request. A turn that keeps
/// streaming is never cut off, because a deep thinking turn of several
/// thousand tokens can take minutes on a small laptop or a shared engine.
pub const INFERENCE_TIMEOUT: Duration = Duration::from_secs(150);

/// Client for streamed chat: [`INFERENCE_TIMEOUT`] applies to silence, not
/// to the whole response.
pub(crate) fn streaming_inference_client() -> Result<reqwest::Client> {
    client_builder()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(INFERENCE_TIMEOUT)
        .build()
        .map_err(Into::into)
}

/// Client for short internal requests (health, summaries, memory
/// suggestions), which must finish within `timeout` in total.
pub(crate) fn inference_client(timeout: Duration) -> Result<reqwest::Client> {
    client_builder()
        .timeout(timeout)
        .build()
        .map_err(Into::into)
}

fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .redirect(inference_redirect_policy())
        // llama-server (cpp-httplib) closes idle keep-alive connections on its
        // own schedule; a pooled connection it already closed fails the next
        // turn with "connection closed before message completed" without the
        // request ever reaching the server. A fresh connection costs far less
        // than one generated token.
        .pool_max_idle_per_host(0)
}

pub(crate) async fn send_inference_request(
    request: reqwest::RequestBuilder,
    server_host: &str,
) -> Result<reqwest::Response> {
    if is_loopback_host(server_host) {
        // Managed engines (llama-server, oMLX) are started with this key.
        // Never sent off-host.
        request
            .bearer_auth(crate::process::managed_engine_api_key())
            .send()
            .await
            .context("Failed to send chat completion request to the inference server")
    } else {
        piertanova_tools::run_with_public_policy(
            async move { request.send().await.map_err(anyhow::Error::from) },
            "remote inference",
        )
        .await
    }
}

pub(crate) async fn read_inference_response_body(
    response: reqwest::Response,
    server_host: &str,
) -> Result<Vec<u8>> {
    if is_loopback_host(server_host) {
        Ok(response
            .bytes()
            .await
            .context("Failed to read local inference response")?
            .to_vec())
    } else {
        piertanova_tools::read_public_response_body(response, "remote inference").await
    }
}

/// Await the next inference event while retaining the live cancellation and
/// network-policy boundaries. The policy wrapper must own the pending
/// `stream.next()` future so revocation also interrupts a stalled response.
pub(super) async fn next_inference_stream_item<S, T, E>(
    stream: &mut S,
    remote: bool,
    cancel_token: Option<&CancellationToken>,
) -> Result<Option<Result<T, E>>>
where
    S: futures_core::Stream<Item = Result<T, E>> + Unpin,
{
    let next_item = async {
        if remote {
            piertanova_tools::run_with_public_policy(
                async { Ok::<_, anyhow::Error>(stream.next().await) },
                "remote inference",
            )
            .await
        } else {
            Ok(stream.next().await)
        }
    };

    if let Some(token) = cancel_token {
        tokio::select! {
            item = next_item => item,
            _ = token.cancelled() => anyhow::bail!("Inference cancelled by user."),
        }
    } else {
        next_item.await
    }
}
