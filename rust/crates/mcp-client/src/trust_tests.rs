use crate::transport::{McpSandboxOptions, McpTransport, MockMcpTransport, StdioProcessTransport};
use crate::{McpClient, McpTrustTier};
use async_trait::async_trait;
use pivon_tools::{ToolCapability, ToolExecutionPolicy};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::Mutex as AsyncMutex;

struct CountingTransport {
    shutdowns: AtomicUsize,
}

impl CountingTransport {
    fn new() -> Self {
        Self {
            shutdowns: AtomicUsize::new(0),
        }
    }

    fn shutdowns(&self) -> usize {
        self.shutdowns.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl McpTransport for CountingTransport {
    async fn request(
        &self,
        method: &str,
        _params: Option<serde_json::Value>,
    ) -> anyhow::Result<serde_json::Value> {
        match method {
            "initialize" => Ok(json!({ "protocolVersion": "2024-11-05" })),
            _ => Ok(json!({})),
        }
    }

    async fn notify(
        &self,
        _method: &str,
        _params: Option<serde_json::Value>,
    ) -> anyhow::Result<()> {
        Ok(())
    }

    fn shutdown(&self) {
        self.shutdowns.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn trust_tier_properties_match_policy_contract() {
    assert!(McpTrustTier::UntrustedExternal.is_mutating());
    assert_eq!(
        McpTrustTier::UntrustedExternal.capability(),
        ToolCapability::UnrestrictedExternal
    );
    assert!(!McpTrustTier::UntrustedExternal.allowed_offline());
    assert!(McpTrustTier::UntrustedExternal.kill_on_policy_revocation());

    assert!(!McpTrustTier::CuratedLocalReadOnly.is_mutating());
    assert_eq!(
        McpTrustTier::CuratedLocalReadOnly.capability(),
        ToolCapability::LocalOnly
    );
    assert!(McpTrustTier::CuratedLocalReadOnly.allowed_offline());
    assert!(!McpTrustTier::CuratedLocalReadOnly.kill_on_policy_revocation());

    assert!(McpTrustTier::CuratedLocalMutating.is_mutating());
    assert_eq!(
        McpTrustTier::CuratedLocalMutating.capability(),
        ToolCapability::LocalOnly
    );
    assert!(McpTrustTier::CuratedLocalMutating.allowed_offline());
    assert!(!McpTrustTier::CuratedLocalMutating.kill_on_policy_revocation());
}

#[tokio::test]
async fn curated_local_tools_work_offline_and_survive_policy_revocation() {
    let _lock = crate::tests::POLICY_TEST_LOCK
        .get_or_init(|| AsyncMutex::new(()))
        .lock()
        .await;
    let policy = ToolExecutionPolicy::current();
    let previous = policy.internet_enabled();
    policy.set_internet_enabled(true);

    let curated_ro_transport = Arc::new(CountingTransport::new());
    let curated_rw_transport = Arc::new(CountingTransport::new());
    let untrusted_transport = Arc::new(CountingTransport::new());

    let _curated_ro = McpClient::new_with_trust_tier(
        curated_ro_transport.clone(),
        "office-docs",
        McpTrustTier::CuratedLocalReadOnly,
    )
    .await
    .unwrap();
    let _curated_rw = McpClient::new_with_trust_tier(
        curated_rw_transport.clone(),
        "local-rw",
        McpTrustTier::CuratedLocalMutating,
    )
    .await
    .unwrap();
    let _untrusted = McpClient::new_with_trust_tier(
        untrusted_transport.clone(),
        "community",
        McpTrustTier::UntrustedExternal,
    )
    .await
    .unwrap();

    // Revoking internet must kill UntrustedExternal, but spare CuratedLocal*.
    policy.set_internet_enabled(false);
    assert_eq!(untrusted_transport.shutdowns(), 1);
    assert_eq!(curated_ro_transport.shutdowns(), 0);
    assert_eq!(curated_rw_transport.shutdowns(), 0);

    // CuratedLocalReadOnly tool wrapper must still execute offline.
    let mock = Arc::new(MockMcpTransport::new());
    mock.set_response("initialize", json!({ "protocolVersion": "2024-11-05" }))
        .await;
    mock.set_response(
        "tools/list",
        json!({
            "tools": [{
                "name": "read_docx",
                "description": "Read a Word document",
                "inputSchema": { "type": "object" }
            }]
        }),
    )
    .await;
    mock.set_response(
        "tools/call",
        json!({
            "content": [{ "type": "text", "text": "hello offline" }],
            "isError": false
        }),
    )
    .await;

    let client = Arc::new(
        McpClient::new_with_trust_tier(mock, "office-docs", McpTrustTier::CuratedLocalReadOnly)
            .await
            .unwrap(),
    );
    let tools = client.wrap_all_tools().await.unwrap();
    assert_eq!(tools.len(), 1);
    assert!(!tools[0].is_mutating());
    assert!(tools[0].supports_offline());
    assert_eq!(tools[0].capability(&json!({})), ToolCapability::LocalOnly);
    assert_eq!(tools[0].execute(json!({})).await.unwrap(), "hello offline");

    policy.set_internet_enabled(previous);
}

#[tokio::test]
async fn curated_sandbox_spawns_and_cleans_up_cleanly() {
    let workspace =
        std::env::temp_dir().join(format!("pivon-mcp-sb-ws-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&workspace).unwrap();

    let sandbox = McpSandboxOptions {
        workspace: workspace.clone(),
        confine_tools: true,
        allow_workspace_write: false,
        extra_read_files: Vec::new(),
    };

    #[cfg(unix)]
    let (cmd, args) = ("/bin/cat", vec![]);
    #[cfg(windows)]
    let (cmd, args) = ("cmd", vec!["/C".to_string(), "more".to_string()]);

    let transport =
        StdioProcessTransport::spawn_with_sandbox(cmd, &args, Some(&workspace), Some(&sandbox))
            .await
            .expect("sandboxed stdio spawn should succeed or fall back cleanly");
    transport.shutdown();
    drop(transport);

    let _ = std::fs::remove_dir_all(&workspace);
}
