use super::*;
use async_trait::async_trait;
use pivon_tools::{SearchTool, ToolCapability};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;

struct DummyTool {
    name: String,
    mutating: bool,
}

#[async_trait]
impl Tool for DummyTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        "A dummy tool for testing"
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "msg": { "type": "string" }
            }
        })
    }
    fn is_mutating(&self) -> bool {
        self.mutating
    }
    async fn execute(&self, args: Value) -> anyhow::Result<String> {
        let msg = args["msg"].as_str().unwrap_or("default");
        Ok(format!("dummy-output: {}", msg))
    }
}

#[tokio::test]
async fn test_tool_dispatcher_registration_and_dispatch() {
    let mut dispatcher = ToolDispatcher::new();
    dispatcher.register(Arc::new(DummyTool {
        name: "test_dummy".to_string(),
        mutating: true,
    }));

    assert_eq!(dispatcher.len(), 1);
    assert!(!dispatcher.is_empty());
    assert!(dispatcher
        .mutation_for_args("test_dummy", &json!({"msg": "hello dispatcher"}))
        .unwrap());

    let output = dispatcher
        .dispatch("test_dummy", json!({ "msg": "hello dispatcher" }))
        .await
        .unwrap();
    assert_eq!(output, "dummy-output: hello dispatcher");

    // OpenAI tools schema verification
    let openai_defs = dispatcher.openai_tools_definitions();
    assert!(openai_defs.is_array());
    let defs_array = openai_defs.as_array().unwrap();
    assert_eq!(defs_array.len(), 1);
    assert_eq!(defs_array[0]["type"], "function");
    assert_eq!(defs_array[0]["function"]["name"], "test_dummy");
    assert_eq!(
        defs_array[0]["function"]["description"],
        "A dummy tool for testing"
    );
}

#[tokio::test]
async fn test_tool_dispatcher_unknown_tool_fails() {
    let dispatcher = ToolDispatcher::new();
    let res = dispatcher.dispatch("non_existent_tool", json!({})).await;
    assert!(res.is_err());
    assert!(res.unwrap_err().to_string().contains("Unknown tool"));
}

struct BlockingTool {
    started: Arc<Notify>,
    dropped: Arc<AtomicUsize>,
    release: Arc<Notify>,
}

#[async_trait]
impl Tool for BlockingTool {
    fn name(&self) -> &str {
        "blocking_tool"
    }

    fn description(&self) -> &str {
        "A cancellable fixture tool"
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object"})
    }

    async fn execute(&self, _args: Value) -> anyhow::Result<String> {
        struct DropProbe(Arc<AtomicUsize>);
        impl Drop for DropProbe {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let _probe = DropProbe(self.dropped.clone());
        self.started.notify_one();
        self.release.notified().await;
        Ok("late effect completed".to_string())
    }
}

#[tokio::test]
async fn cancellation_drops_in_flight_tool_future() {
    let started = Arc::new(Notify::new());
    let dropped = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(Notify::new());
    let mut dispatcher = ToolDispatcher::new();
    dispatcher.register(Arc::new(BlockingTool {
        started: started.clone(),
        dropped: dropped.clone(),
        release: release.clone(),
    }));
    let cancellation = CancellationToken::new();
    let task = tokio::spawn({
        let dispatcher = dispatcher.clone();
        let cancellation = cancellation.clone();
        async move {
            dispatcher
                .dispatch_with_cancellation("blocking_tool", json!({}), Some(&cancellation))
                .await
        }
    });

    started.notified().await;
    cancellation.cancel();
    let error = tokio::time::timeout(TOOL_CLEANUP_TIMEOUT + TOOL_CLEANUP_TIMEOUT, task)
        .await
        .expect("cancellation must complete the task")
        .expect("tool task must not panic")
        .expect_err("cancelled tool must not report success");
    assert!(cleanup_is_uncertain(&error));
    release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while dropped.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("retained cleanup owner must eventually observe the late effect exit");
}

struct McpLikeBlockingTool {
    started: Arc<Notify>,
    completed: Arc<AtomicUsize>,
    release: Arc<Notify>,
}

#[async_trait]
impl Tool for McpLikeBlockingTool {
    fn name(&self) -> &str {
        "mcp_external_effect"
    }

    fn description(&self) -> &str {
        "A private MCP-like external effect fixture"
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn capability(&self, _args: &Value) -> ToolCapability {
        ToolCapability::UnrestrictedExternal
    }

    async fn execute(&self, _args: Value) -> anyhow::Result<String> {
        self.started.notify_one();
        self.release.notified().await;
        self.completed.fetch_add(1, Ordering::SeqCst);
        Ok("external effect completed after the caller learned cleanup was uncertain".into())
    }
}

#[tokio::test]
async fn external_mcp_effect_reports_uncertain_cleanup_and_keeps_owner() {
    let started = Arc::new(Notify::new());
    let completed = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(Notify::new());
    let mut dispatcher = ToolDispatcher::with_policy(ToolExecutionPolicy::new(true));
    dispatcher.register(Arc::new(McpLikeBlockingTool {
        started: started.clone(),
        completed: completed.clone(),
        release: release.clone(),
    }));

    let cancellation = CancellationToken::new();
    let task = tokio::spawn({
        let dispatcher = dispatcher.clone();
        let cancellation = cancellation.clone();
        async move {
            dispatcher
                .dispatch_with_cancellation("mcp_external_effect", json!({}), Some(&cancellation))
                .await
        }
    });

    started.notified().await;
    cancellation.cancel();
    let error = tokio::time::timeout(TOOL_CLEANUP_TIMEOUT + TOOL_CLEANUP_TIMEOUT, task)
        .await
        .expect("dispatcher must report bounded cleanup uncertainty")
        .expect("dispatcher task must not panic")
        .expect_err("an external effect must not be reported as cancelled success");
    assert!(cleanup_is_uncertain(&error));
    assert!(error
        .to_string()
        .contains("external effect outcome is unknown"));
    assert_eq!(completed.load(Ordering::SeqCst), 0);

    release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while completed.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("retained MCP cleanup owner must observe the late effect exit");
}

#[test]
fn tool_schema_order_is_stable_for_request_accounting() {
    let mut dispatcher = ToolDispatcher::new();
    dispatcher.register(Arc::new(DummyTool {
        name: "zeta_tool".to_string(),
        mutating: false,
    }));
    dispatcher.register(Arc::new(DummyTool {
        name: "alpha_tool".to_string(),
        mutating: false,
    }));

    let definitions = dispatcher
        .openai_tools_definitions()
        .as_array()
        .cloned()
        .expect("tool definitions should be an array");
    let names: Vec<_> = definitions
        .iter()
        .filter_map(|definition| definition["function"]["name"].as_str())
        .collect();
    assert_eq!(names, ["alpha_tool", "zeta_tool"]);
}

#[tokio::test]
async fn offline_policy_filters_and_blocks_network_tools() {
    let mut dispatcher = ToolDispatcher::with_policy(ToolExecutionPolicy::new(false));
    dispatcher.register(Arc::new(SearchTool::default()));
    dispatcher.register(Arc::new(DummyTool {
        name: "local_dummy".to_string(),
        mutating: false,
    }));

    let definitions = dispatcher.openai_tools_definitions();
    assert!(definitions
        .as_array()
        .expect("tool definitions should be an array")
        .iter()
        .all(|definition| definition["function"]["name"] != "search"));
    assert!(definitions
        .as_array()
        .expect("tool definitions should be an array")
        .iter()
        .any(|definition| definition["function"]["name"] == "local_dummy"));

    let error = dispatcher
        .dispatch("search", json!({ "query": "should not request" }))
        .await
        .expect_err("offline dispatch must be rejected before HTTP");
    assert!(error.to_string().contains("public-network"));
    assert!(!ToolExecutionPolicy::new(false).allows(ToolCapability::PublicNetwork));
}

struct ExternalTool {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl Tool for ExternalTool {
    fn name(&self) -> &str {
        "cached_mcp_tool"
    }

    fn description(&self) -> &str {
        "Injected MCP tool"
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn capability(&self, _args: &Value) -> ToolCapability {
        ToolCapability::UnrestrictedExternal
    }

    async fn execute(&self, _args: Value) -> anyhow::Result<String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok("unexpected external call".to_string())
    }
}

#[tokio::test]
async fn offline_policy_hides_and_blocks_cached_external_tools() {
    let calls = Arc::new(AtomicUsize::new(0));
    let tool = Arc::new(ExternalTool {
        calls: calls.clone(),
    });
    let mut dispatcher = ToolDispatcher::with_policy(ToolExecutionPolicy::new(false));
    dispatcher.register(tool);

    assert!(dispatcher
        .openai_tools_definitions()
        .as_array()
        .expect("definitions array")
        .is_empty());
    let error = dispatcher
        .dispatch("cached_mcp_tool", json!({}))
        .await
        .expect_err("offline cached external tool must be blocked");
    assert!(error.to_string().contains("unrestricted-external"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn online_policy_allows_cached_external_tools() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut dispatcher = ToolDispatcher::with_policy(ToolExecutionPolicy::new(true));
    dispatcher.register(Arc::new(ExternalTool {
        calls: calls.clone(),
    }));

    let output = dispatcher
        .dispatch("cached_mcp_tool", json!({}))
        .await
        .expect("online cached external tool should run");
    assert_eq!(output, "unexpected external call");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn dispatcher_observes_policy_revocation_after_creation() {
    let calls = Arc::new(AtomicUsize::new(0));
    let policy = ToolExecutionPolicy::new(true);
    let mut dispatcher = ToolDispatcher::with_policy(policy.clone());
    dispatcher.register(Arc::new(ExternalTool {
        calls: calls.clone(),
    }));

    policy.set_internet_enabled(false);

    let error = dispatcher
        .dispatch("cached_mcp_tool", json!({}))
        .await
        .expect_err("revoked policy must block an existing dispatcher");
    assert!(error.to_string().contains("unrestricted-external"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn external_tools_never_replace_built_in_tools() {
    let mut dispatcher = ToolDispatcher::new();
    dispatcher.register(Arc::new(DummyTool {
        name: "read_file".into(),
        mutating: false,
    }));
    dispatcher.register_external(vec![
        Arc::new(DummyTool {
            name: "read_file".into(),
            mutating: true,
        }),
        Arc::new(DummyTool {
            name: "git_status".into(),
            mutating: false,
        }),
    ]);

    let kept = dispatcher.get("read_file").expect("built-in read_file");
    assert!(
        !kept.is_mutating(),
        "the built-in tool must stay registered"
    );
    assert!(dispatcher.get("git_status").is_some());
}

#[test]
fn openai_tools_definitions_in_order_preserves_caller_sequence() {
    let mut dispatcher = ToolDispatcher::new();
    dispatcher.register(Arc::new(DummyTool {
        name: "search".into(),
        mutating: false,
    }));
    dispatcher.register(Arc::new(DummyTool {
        name: "memory".into(),
        mutating: false,
    }));
    dispatcher.register(Arc::new(DummyTool {
        name: "file_batch".into(),
        mutating: true,
    }));

    let order = vec![
        "search".to_string(),
        "memory".to_string(),
        "file_batch".to_string(),
    ];
    let defs = dispatcher.openai_tools_definitions_in_order(&order);
    let names: Vec<&str> = defs
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["function"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["search", "memory", "file_batch"]);
}

/// Echoes raw args so tests can observe dispatcher-inserted internal keys.
struct ArgsEchoTool;

#[async_trait]
impl Tool for ArgsEchoTool {
    fn name(&self) -> &str {
        "file_batch"
    }

    fn description(&self) -> &str {
        "Echoes args for cancellation wiring tests"
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn is_mutating(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value) -> anyhow::Result<String> {
        Ok(args.to_string())
    }
}

#[tokio::test]
async fn file_batch_dispatch_inserts_cancellation_id_only_with_token() {
    let mut dispatcher = ToolDispatcher::new();
    dispatcher.register(Arc::new(ArgsEchoTool));

    // With a cancel token, dispatch names a registered receiver in args
    // under the file_batch internal key (the tool loop consumes it; the
    // approval-plan key strips it, so preview binding is unchanged).
    let token = CancellationToken::new();
    let with_token = dispatcher
        .dispatch_with_cancellation_result(
            "file_batch",
            json!({"operations": []}),
            Some(&token),
        )
        .await
        .unwrap();
    assert!(
        with_token
            .output
            .contains(pivon_tools::file_batch::INTERNAL_CANCELLATION_ID),
        "expected internal cancellation key in args: {}",
        with_token.output
    );

    // Without a token, no key is inserted.
    let without_token = dispatcher
        .dispatch_with_cancellation_result("file_batch", json!({"operations": []}), None)
        .await
        .unwrap();
    assert!(
        !without_token
            .output
            .contains(pivon_tools::file_batch::INTERNAL_CANCELLATION_ID),
        "unexpected internal cancellation key in args: {}",
        without_token.output
    );
}

/// Echoes raw args under the `ripgrep_search` name so tests can observe
/// the dispatcher-inserted internal cancellation key.
struct RipgrepArgsEchoTool;

#[async_trait]
impl Tool for RipgrepArgsEchoTool {
    fn name(&self) -> &str {
        "ripgrep_search"
    }

    fn description(&self) -> &str {
        "Echoes args for ripgrep cancellation wiring tests"
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object"})
    }

    async fn execute(&self, args: Value) -> anyhow::Result<String> {
        Ok(args.to_string())
    }
}

#[tokio::test]
async fn ripgrep_dispatch_inserts_cancellation_id_only_with_token() {
    let mut dispatcher = ToolDispatcher::new();
    dispatcher.register(Arc::new(RipgrepArgsEchoTool));

    // With a cancel token, dispatch names a registered search receiver in
    // args under the ripgrep internal key, inserted before the spawned
    // tool executes and reads args. ripgrep_search has no staged
    // approval-plan keying (approval_plan_key is file_batch-only), so the
    // inserted key cannot disturb a preview binding.
    let token = CancellationToken::new();
    let with_token = dispatcher
        .dispatch_with_cancellation_result(
            "ripgrep_search",
            json!({"pattern": "needle"}),
            Some(&token),
        )
        .await
        .unwrap();
    assert!(
        with_token
            .output
            .contains(pivon_tools::search::INTERNAL_CANCELLATION_ID),
        "expected internal cancellation key in args: {}",
        with_token.output
    );

    // Without a token, no key is inserted.
    let without_token = dispatcher
        .dispatch_with_cancellation_result("ripgrep_search", json!({"pattern": "needle"}), None)
        .await
        .unwrap();
    assert!(
        !without_token
            .output
            .contains(pivon_tools::search::INTERNAL_CANCELLATION_ID),
        "unexpected internal cancellation key in args: {}",
        without_token.output
    );
}
