use anyhow::{bail, Result};
use piertanova_core::config::PiertanovaConfig;
use piertanova_core::context::{ContextManager, ContextStats};
use piertanova_core::engine::{InferenceEngine, ToolEngineEvent};
use piertanova_core::tool_dispatch::ToolDispatcher;
use piertanova_memory::{MetadataStore, SessionRecord, SessionTreeNode};
use piertanova_tools::default_native_tools;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use tracing::info;

static CONTEXT_MGR: OnceLock<Mutex<ContextManager>> = OnceLock::new();
static TOOL_APPROVALS: OnceLock<Mutex<HashMap<String, oneshot::Sender<bool>>>> = OnceLock::new();
static ACTIVE_STREAMS: OnceLock<Mutex<HashMap<u64, CancellationToken>>> = OnceLock::new();
static STREAM_COUNTER: AtomicU64 = AtomicU64::new(1);

fn get_context_manager() -> Result<&'static Mutex<ContextManager>> {
    if let Some(mgr) = CONTEXT_MGR.get() {
        return Ok(mgr);
    }

    let config = crate::settings::get_config();
    let db_path = config.data_dir.join("db").join("piertanova.db");
    let store = MetadataStore::open(&db_path)?;

    let manager = ContextManager::new(store, &config);
    let _ = CONTEXT_MGR.set(Mutex::new(manager));

    Ok(CONTEXT_MGR.get().unwrap())
}

fn get_tool_approvals() -> &'static Mutex<HashMap<String, oneshot::Sender<bool>>> {
    TOOL_APPROVALS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn get_active_streams() -> &'static Mutex<HashMap<u64, CancellationToken>> {
    ACTIVE_STREAMS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Structured events emitted during streaming inference to Flutter.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", content = "payload")]
pub enum StreamEvent {
    Token {
        delta: String,
    },
    ThoughtDelta {
        delta: String,
    },
    ToolApprovalRequired {
        request_id: String,
        tool_name: String,
        arguments: Value,
    },
    ToolStarted {
        tool_name: String,
        arguments: Value,
    },
    ToolFinished {
        tool_name: String,
        output: String,
        success: bool,
    },
    ContextUpdate {
        stats: ContextStats,
    },
    Completed {
        full_content: String,
    },
    Cancelled,
    Error {
        message: String,
    },
}

/// Single Source of Truth: Return full list of OpenAI-compatible tool definitions from the Rust ToolDispatcher.
pub fn get_all_tool_definitions() -> Value {
    let mut dispatcher = ToolDispatcher::new();
    dispatcher.register_all(default_native_tools());
    dispatcher.openai_tools_definitions()
}

/// Create a new session via API.
pub fn create_session(title: Option<String>) -> Result<SessionRecord> {
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.create_session(title.as_deref(), None)
}

/// List all stored sessions via API.
pub fn list_sessions() -> Result<Vec<SessionRecord>> {
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.list_sessions()
}

/// Switch active session via API.
pub fn switch_session(session_id: String) -> Result<SessionRecord> {
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.switch_session(&session_id)
}

/// Branch from a specific message in a session.
pub fn branch_session(message_id: String, new_title: Option<String>) -> Result<SessionRecord> {
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.branch_from_message(&message_id, new_title.as_deref())
}

/// Get hierarchical session tree for visual branch navigation.
pub fn get_session_tree(session_id: String) -> Result<Vec<SessionTreeNode>> {
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.get_session_tree(&session_id)
}

/// Get all persisted messages for a session in chronological order.
pub fn get_session_messages(session_id: String) -> Result<Vec<piertanova_memory::MessageRecord>> {
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.metadata_store().get_session_messages(&session_id)
}

/// Get context stats (budget, tokens, consolidating state) via API.
pub fn get_context_stats() -> Result<ContextStats> {
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.get_context_stats()
}

/// Approve or deny a suspended tool execution request.
pub fn approve_tool(request_id: String, approved: bool) -> Result<()> {
    let mut map = get_tool_approvals().lock().unwrap();
    if let Some(sender) = map.remove(&request_id) {
        let _ = sender.send(approved);
        info!(
            "Resolved tool approval request '{}' with approved={}",
            request_id, approved
        );
        Ok(())
    } else {
        bail!(
            "Tool approval request '{}' not found or already resolved",
            request_id
        );
    }
}

/// Cancel an ongoing inference stream by ID.
pub fn cancel_stream(stream_id: u64) -> Result<()> {
    let mut map = get_active_streams().lock().unwrap();
    if let Some(token) = map.remove(&stream_id) {
        token.cancel();
        info!("Cancelled active stream ID {}", stream_id);
        Ok(())
    } else {
        bail!("Active stream ID {} not found", stream_id);
    }
}

/// Allocate a cancellable stream ID before starting asynchronous FFI work.
pub fn allocate_stream_id() -> u64 {
    let stream_id = STREAM_COUNTER.fetch_add(1, Ordering::SeqCst);
    get_active_streams()
        .lock()
        .unwrap()
        .insert(stream_id, CancellationToken::new());
    stream_id
}

/// Return the number of active Rust-owned inference streams.
pub fn active_stream_count() -> usize {
    get_active_streams()
        .lock()
        .map(|streams| streams.len())
        .unwrap_or(0)
}

pub(crate) type EventEmitter = Arc<Mutex<Box<dyn FnMut(StreamEvent) + Send>>>;

fn emit_event(emitter: &EventEmitter, event: StreamEvent) {
    if let Ok(mut callback) = emitter.lock() {
        callback(event);
    }
}

/// Send a streaming chat message with live token events, tool approval suspension, and cancellation.
pub async fn send_message_stream<F>(
    message: String,
    session_id: Option<String>,
    on_event: F,
) -> Result<String>
where
    F: FnMut(StreamEvent) + Send + 'static,
{
    let stream_id = allocate_stream_id();
    let emitter: EventEmitter = Arc::new(Mutex::new(Box::new(on_event)));
    send_message_stream_to_emitter(stream_id, message, session_id, None, emitter).await
}

/// Shared implementation used by the handwritten Rust API and generated FRB boundary.
pub(crate) async fn send_message_stream_to_emitter(
    stream_id: u64,
    message: String,
    session_id: Option<String>,
    config_override: Option<PiertanovaConfig>,
    emitter: EventEmitter,
) -> Result<String> {
    let cancel_token = {
        let mut streams = get_active_streams().lock().unwrap();
        streams.entry(stream_id).or_default().clone()
    };

    // Ensure cleanup of stream on exit
    struct StreamGuard(u64);
    impl Drop for StreamGuard {
        fn drop(&mut self) {
            let mut streams = get_active_streams().lock().unwrap();
            streams.remove(&self.0);
        }
    }
    let _guard = StreamGuard(stream_id);

    let mgr = get_context_manager()?;
    if let Some(ref sid) = session_id {
        let guard = mgr.lock().unwrap();
        guard.switch_session(sid)?;
    }

    // 1. Record user message
    {
        let guard = mgr.lock().unwrap();
        guard.record_user_message(&message)?;
    }

    // 2. Setup Dispatcher with Native Tools
    let mut dispatcher = ToolDispatcher::new();
    dispatcher.register_all(default_native_tools());

    // 3. Assemble sliding window context
    let assembled = {
        let guard = mgr.lock().unwrap();
        guard.assemble_context(300)?
    };

    let mut chat_messages = assembled.messages;

    // 4. Check if cancellation fired early
    if cancel_token.is_cancelled() {
        emit_event(&emitter, StreamEvent::Cancelled);
        return Ok("Inference cancelled.".to_string());
    }

    // 5. In production/test: execute or wake daemon and stream
    let config = config_override.unwrap_or_else(crate::settings::get_config);
    let is_server_reachable = reqwest::Client::new()
        .get(format!(
            "http://{}:{}/health",
            config.server_host, config.server_port
        ))
        .send()
        .await
        .map(|r| r.status().is_success())
        .unwrap_or(false);

    if !is_server_reachable && crate::system::is_daemon_sleeping() {
        let _ = crate::system::trigger_wake().await;
    }

    // `InferenceEngine::load` owns cold-start recovery: it reuses a healthy
    // server or spawns llama-server and waits for /health. Do not gate it on
    // the preflight probe, otherwise every first request fails before the
    // process supervisor gets a chance to start the engine.
    let engine = InferenceEngine::load(&config).await?;

    let tool_cancel = cancel_token.clone();
    let approval_emitter = emitter.clone();
    let should_approve = move |call_id: String, tool_name: String, args: Value| {
        let req_id = format!("{}:{}", stream_id, call_id);
        let (tx, rx) = oneshot::channel();
        {
            let mut map = get_tool_approvals().lock().unwrap();
            map.insert(req_id.clone(), tx);
        }

        emit_event(
            &approval_emitter,
            StreamEvent::ToolApprovalRequired {
                request_id: req_id,
                tool_name,
                arguments: args,
            },
        );

        let cancel = tool_cancel.clone();
        async move {
            tokio::select! {
                res = rx => res.unwrap_or(false),
                _ = cancel.cancelled() => false,
            }
        }
    };

    let mut streamed_content = false;
    let final_content = match engine
        .chat_with_tools_async_approval_streaming(
            &mut chat_messages,
            &dispatcher,
            should_approve,
            |evt| match evt {
                ToolEngineEvent::CallingTool {
                    name, arguments, ..
                } => {
                    emit_event(
                        &emitter,
                        StreamEvent::ToolStarted {
                            tool_name: name.to_string(),
                            arguments: arguments.clone(),
                        },
                    );
                }
                ToolEngineEvent::ToolResult {
                    name,
                    output,
                    success,
                } => {
                    emit_event(
                        &emitter,
                        StreamEvent::ToolFinished {
                            tool_name: name.to_string(),
                            output: output.to_string(),
                            success,
                        },
                    );
                }
            },
            |chunk| match chunk {
                piertanova_core::StreamChunkEvent::Thought(delta) => {
                    emit_event(&emitter, StreamEvent::ThoughtDelta { delta });
                }
                piertanova_core::StreamChunkEvent::Content(delta) => {
                    streamed_content = true;
                    emit_event(&emitter, StreamEvent::Token { delta });
                }
            },
            Some(cancel_token.clone()),
        )
        .await
    {
        Ok(content) => {
            // Compatibility fallback for servers that close a stream without
            // yielding content chunks; normal streamed output is not duplicated.
            if !streamed_content && !content.is_empty() {
                emit_event(
                    &emitter,
                    StreamEvent::Token {
                        delta: content.clone(),
                    },
                );
            }
            content
        }
        Err(e) => {
            if cancel_token.is_cancelled() {
                emit_event(&emitter, StreamEvent::Cancelled);
                return Ok("Inference cancelled.".to_string());
            }

            emit_event(
                &emitter,
                StreamEvent::Error {
                    message: e.to_string(),
                },
            );
            return Err(e);
        }
    };

    // 6. Record assistant response in ContextManager
    {
        let guard = mgr.lock().unwrap();
        guard.record_assistant_message(Some(&final_content), None)?;
    }

    // 7. Emit Completed and updated ContextStats
    emit_event(
        &emitter,
        StreamEvent::Completed {
            full_content: final_content.clone(),
        },
    );

    if let Ok(stats) = get_context_stats() {
        emit_event(&emitter, StreamEvent::ContextUpdate { stats });
    }

    Ok(final_content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_api_session_lifecycle() {
        let session = create_session(Some("API Test Session".to_string())).unwrap();
        assert_eq!(session.title, "API Test Session");

        let sessions = list_sessions().unwrap();
        assert!(!sessions.is_empty());

        let stats = get_context_stats().unwrap();
        assert_eq!(stats.session_id, session.id);
    }

    #[test]
    fn test_tool_approval_oneshot_resolution() {
        let req_id = "test_req_123".to_string();
        let (tx, rx) = oneshot::channel();
        {
            let mut map = get_tool_approvals().lock().unwrap();
            map.insert(req_id.clone(), tx);
        }

        assert!(approve_tool(req_id.clone(), true).is_ok());
        let result = rx.blocking_recv().unwrap();
        assert!(result);
    }

    #[test]
    fn test_cancel_stream_registry() {
        let stream_id = 999;
        let token = CancellationToken::new();
        {
            let mut streams = get_active_streams().lock().unwrap();
            streams.insert(stream_id, token.clone());
        }

        assert!(!token.is_cancelled());
        assert!(cancel_stream(stream_id).is_ok());
        assert!(token.is_cancelled());
    }

    #[tokio::test]
    async fn test_send_message_stream_deterministic() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let event_sink = events.clone();
        let res = send_message_stream("Hello test".to_string(), None, move |evt| {
            event_sink.lock().unwrap().push(evt);
        })
        .await;
        let events = events.lock().unwrap();

        match res {
            Ok(content) => {
                assert!(!content.is_empty());
                assert!(events
                    .iter()
                    .any(|e| matches!(e, StreamEvent::Completed { .. })));
            }
            Err(err) => {
                assert!(events
                    .iter()
                    .any(|e| matches!(e, StreamEvent::Error { .. })));
                assert!(
                    err.to_string().contains("unreachable") || err.to_string().contains("error")
                );
            }
        }
    }
}
