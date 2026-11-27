//! Automated server API contract tests for the pinned `llama.cpp` binary
//! (`HARNESS_IMPROVEMENT_PLAN.md` §4.4).
//!
//! Opt-in via environment variables so `cargo test --workspace` stays fast and
//! model-free in CI:
//! ```sh
//! PIVON_CONTRACT_LLAMA_SERVER=bin/llama-macos-arm64-b12387/llama-server \
//! PIVON_CONTRACT_MODEL=/path/to/LFM3-1.7B-Q8_0.gguf \
//! cargo test --manifest-path rust/Cargo.toml -p pivon-core --test llama_contract -- --nocapture
//! ```

use serde_json::json;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[tokio::test]
async fn pinned_llama_server_api_contracts() {
    let Ok(server) = std::env::var("PIVON_CONTRACT_LLAMA_SERVER") else {
        return;
    };
    let Ok(model) = std::env::var("PIVON_CONTRACT_MODEL") else {
        return;
    };
    let port = free_port();
    let api_key = "pivon-contract-test-key";

    let child = Command::new(&server)
        .args([
            "-m",
            &model,
            "--host",
            "127.0.0.1",
            "--port",
            &port.to_string(),
            "--jinja",
            "-c",
            "4096",
            "-fa",
            "on",
            "--spec-type",
            "ngram-simple",
            "--api-key",
            api_key,
            "--no-warmup",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn llama-server");
    let _guard = ChildGuard(child);

    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .unwrap();

    // 1. /health readiness
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Ok(resp) = client
            .get(format!("{base}/health"))
            .bearer_auth(api_key)
            .send()
            .await
        {
            if resp.status().is_success() {
                break;
            }
        }
        assert!(Instant::now() < deadline, "llama-server failed to become healthy");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    // 2. /props exposes modalities
    let props: serde_json::Value = client
        .get(format!("{base}/props"))
        .bearer_auth(api_key)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        props.get("modalities").is_some(),
        "/props missing modalities: {props}"
    );

    // 3. /apply-template renders carried reasoning_content on tool turns
    let rendered: serde_json::Value = client
        .post(format!("{base}/apply-template"))
        .bearer_auth(api_key)
        .json(&json!({
            "messages": [
                {"role": "user", "content": "Check my memory."},
                {
                    "role": "assistant",
                    "content": "",
                    "reasoning_content": "I should list saved memories first.",
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {"name": "memory", "arguments": "{\"action\":\"list\"}"}
                    }]
                },
                {"role": "tool", "tool_call_id": "call_1", "name": "memory", "content": "[]"}
            ]
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let prompt_text = rendered["prompt"].as_str().unwrap_or("");
    assert!(
        prompt_text.contains("I should list saved memories first."),
        "/apply-template dropped carried reasoning_content: {prompt_text}"
    );

    // 4. /v1/chat/completions with thinking_budget_tokens + reasoning_budget_message + tools
    let chat: serde_json::Value = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(api_key)
        .json(&json!({
            "model": "contract-test",
            "messages": [{"role": "user", "content": "Say hi in 3 words."}],
            "max_tokens": 128,
            "thinking_budget_tokens": 64,
            "reasoning_budget_message": "Finish thinking and answer now.",
            "tools": [{
                "type": "function",
                "function": {
                    "name": "ping",
                    "description": "Return pong",
                    "parameters": {"type": "object", "properties": {}, "required": []}
                }
            }],
            "tool_choice": "auto",
            "stream": false
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        chat["choices"].as_array().is_some_and(|c| !c.is_empty()),
        "/v1/chat/completions returned empty choices: {chat}"
    );
}
