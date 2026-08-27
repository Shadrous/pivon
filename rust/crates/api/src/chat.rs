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
use std::sync::{Mutex, OnceLock};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use tracing::info;
use uuid::Uuid;

static CONTEXT_MGR: OnceLock<Mutex<ContextManager>> = OnceLock::new();
static TOOL_APPROVALS: OnceLock<Mutex<HashMap<String, oneshot::Sender<bool>>>> = OnceLock::new();
static ACTIVE_STREAMS: OnceLock<Mutex<HashMap<u64, CancellationToken>>> = OnceLock::new();
static STREAM_COUNTER: AtomicU64 = AtomicU64::new(1);

fn get_context_manager() -> Result<&'static Mutex<ContextManager>> {
    if let Some(mgr) = CONTEXT_MGR.get() {
        return Ok(mgr);
    }

    let config = PiertanovaConfig::default();
    let db_path = config.data_dir.join("db").join("piertanova.db");
    let store = MetadataStore::open(&db_path).or_else(|_| MetadataStore::open_in_memory())?;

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

/// Send a streaming chat message with live token events, tool approval suspension, and cancellation.
pub async fn send_message_stream<F>(
    message: String,
    session_id: Option<String>,
    mut on_event: F,
) -> Result<String>
where
    F: FnMut(StreamEvent) + Send,
{
    let stream_id = STREAM_COUNTER.fetch_add(1, Ordering::SeqCst);
    let cancel_token = CancellationToken::new();

    {
        let mut streams = get_active_streams().lock().unwrap();
        streams.insert(stream_id, cancel_token.clone());
    }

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
        let _ = guard.switch_session(sid);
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
        on_event(StreamEvent::Cancelled);
        return Ok("Inference cancelled.".to_string());
    }

    // 5. In production/test: execute or wake daemon and stream
    let config = crate::settings::get_config();
    let mut is_server_reachable = reqwest::Client::new()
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
        is_server_reachable = reqwest::Client::new()
            .get(format!(
                "http://{}:{}/health",
                config.server_host, config.server_port
            ))
            .send()
            .await
            .map(|r| r.status().is_success())
            .unwrap_or(false);
    }

    let final_content = if is_server_reachable {
        let engine = InferenceEngine::load(&config).await?;

        let tool_cancel = cancel_token.clone();
        let should_approve = move |_tool_name: String, _args: Value| {
            let req_id = Uuid::new_v4().to_string();
            let (tx, rx) = oneshot::channel();
            {
                let mut map = get_tool_approvals().lock().unwrap();
                map.insert(req_id.clone(), tx);
            }

            let cancel = tool_cancel.clone();
            async move {
                tokio::select! {
                    res = rx => res.unwrap_or(false),
                    _ = cancel.cancelled() => false,
                }
            }
        };

        match engine
            .chat_with_tools_async_approval(
                &mut chat_messages,
                &dispatcher,
                should_approve,
                |evt| match evt {
                    ToolEngineEvent::CallingTool { name, arguments } => {
                        on_event(StreamEvent::ToolStarted {
                            tool_name: name.to_string(),
                            arguments: arguments.clone(),
                        });
                    }
                    ToolEngineEvent::ToolResult {
                        name,
                        output,
                        success,
                    } => {
                        on_event(StreamEvent::ToolFinished {
                            tool_name: name.to_string(),
                            output: output.to_string(),
                            success,
                        });
                    }
                },
                Some(cancel_token.clone()),
            )
            .await
        {
            Ok(content) => {
                for word in content.split_whitespace() {
                    on_event(StreamEvent::Token {
                        delta: format!("{} ", word),
                    });
                }
                content
            }
            Err(e) => {
                if cancel_token.is_cancelled() {
                    on_event(StreamEvent::Cancelled);
                    return Ok("Inference cancelled.".to_string());
                } else {
                    on_event(StreamEvent::Error {
                        message: e.to_string(),
                    });
                    return Err(e);
                }
            }
        }
    } else {
        let err_msg = format!(
            "Local inference engine unreachable at {}:{}. Ensure llama-server is running.",
            config.server_host, config.server_port
        );
        on_event(StreamEvent::Error {
            message: err_msg.clone(),
        });
        bail!(err_msg);
    };

    // 6. Record assistant response in ContextManager
    {
        let guard = mgr.lock().unwrap();
        guard.record_assistant_message(Some(&final_content), None)?;
    }

    // 7. Emit Completed and updated ContextStats
    on_event(StreamEvent::Completed {
        full_content: final_content.clone(),
    });

    if let Ok(stats) = get_context_stats() {
        on_event(StreamEvent::ContextUpdate { stats });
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
        let mut events = Vec::new();
        let res = send_message_stream("Hello test".to_string(), None, |evt| {
            events.push(evt);
        })
        .await;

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
