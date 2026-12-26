use crate::config::PivonConfig;
use anyhow::{Context, Result};
use futures_util::StreamExt;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub(crate) use pivon_memory::is_loopback_host;
use pivon_memory::is_loopback_url;

/// Format `host:port` for HTTP URLs, bracketing bare IPv6 addresses like `::1`.
pub(crate) fn format_host_port(host: &str, port: u16) -> String {
    let trimmed = host.trim();
    if trimmed.contains(':') && !trimmed.starts_with('[') {
        format!("[{trimmed}]:{port}")
    } else {
        format!("{trimmed}:{port}")
    }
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
            && !pivon_tools::ToolExecutionPolicy::current()
                .allows(pivon_tools::ToolCapability::PublicNetwork)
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
///
/// An engine is silent while it reads the prompt. One on this computer gets
/// time to read a full context at the pace of a slow laptop.
pub(crate) fn silence_limit(config: &PivonConfig) -> Duration {
    const BASE_SECS: u64 = 150;
    const SLOW_READ_TOKENS_PER_SEC: u64 = 20;
    let reading = if config.engine.kind.is_managed() {
        config.context_tokens() as u64 / SLOW_READ_TOKENS_PER_SEC
    } else {
        0
    };
    Duration::from_secs(BASE_SECS + reading)
}

/// Client for streamed chat: [`silence_limit`] applies to silence, not to the
/// whole response.
pub(crate) fn streaming_inference_client(config: &PivonConfig) -> Result<reqwest::Client> {
    client_builder()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(silence_limit(config))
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
    engine_kind: crate::engines::EngineKind,
) -> Result<reqwest::Response> {
    if is_loopback_host(server_host) {
        // Managed engines (llama-server, oMLX) are started with this key.
        // Never sent to external servers or off-host.
        let request = if engine_kind.is_managed() {
            request.bearer_auth(crate::process::managed_engine_api_key())
        } else {
            request
        };
        request
            .send()
            .await
            .context("Failed to send chat completion request to the inference server")
    } else {
        pivon_tools::run_with_public_policy(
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
        pivon_tools::read_public_response_body(response, "remote inference").await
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
            pivon_tools::run_with_public_policy(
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
