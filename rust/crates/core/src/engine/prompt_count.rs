//! Template-aware counts for tool-heavy text requests on managed llama-server.
use super::{format_host_port, is_loopback_host, send_inference_request, InferenceEngine};
use crate::context::TokenCounter;
use serde_json::{json, Value};
use std::time::Duration;

impl InferenceEngine {
    fn can_count_prompt(&self) -> bool {
        self.config.engine.kind.is_llama_server() && is_loopback_host(&self.config.server_host)
    }

    // A bounded local probe. Unsupported endpoints and malformed responses
    // leave the normal capacity guard in force.
    pub(super) async fn count_prompt(&self, body: &impl serde::Serialize) -> Option<usize> {
        if !self.can_count_prompt() {
            return None;
        }
        tokio::time::timeout(Duration::from_secs(3), async {
            let base = format!(
                "http://{}",
                format_host_port(&self.config.server_host, self.config.server_port)
            );
            let post = |path: &str| self.client.post(format!("{base}/{path}"));
            let send = |req| {
                send_inference_request(req, &self.config.server_host, self.config.engine.kind)
            };
            let template: Value = send(post("apply-template").json(body))
                .await
                .ok()?
                .error_for_status()
                .ok()?
                .json()
                .await
                .ok()?;
            let prompt = template["prompt"].as_str().filter(|s| !s.is_empty())?;
            let tokens: Value = send(post("tokenize").json(&json!({
                "content": prompt, "add_special": true, "parse_special": true
            })))
            .await
            .ok()?
            .error_for_status()
            .ok()?
            .json()
            .await
            .ok()?;
            let ids = tokens["tokens"].as_array()?;
            (!ids.is_empty() && ids.iter().all(Value::is_u64)).then_some(ids.len())
        })
        .await
        .ok()
        .flatten()
    }

    /// Measure the schema delta once per submission for sliding-window planning.
    /// Only the schema and a fixed placeholder go to the local tokenizer here.
    /// Final admission checks the actual routed request separately.
    pub async fn planning_counter(&self, tools: Option<&Value>) -> TokenCounter {
        let counter = TokenCounter::default();
        let available = self
            .config
            .context_tokens()
            .saturating_sub(self.config.completion_ceiling());
        let Some(tools) = tools else {
            return counter;
        };
        // Avoid tokenizer traffic on normal-sized tool sets.
        if !self.can_count_prompt() || counter.estimate_tools(Some(tools)) <= available / 2 {
            return counter;
        }
        let plain = json!({"messages":[{"role":"system","content":"."},{"role":"user","content":"."}],
            "chat_template_kwargs":self.config.chat_template_kwargs()});
        let mut offered = plain.clone();
        offered["tools"] = tools.clone();
        offered["tool_choice"] = json!("auto");
        let (Some(full), Some(base)) =
            tokio::join!(self.count_prompt(&offered), self.count_prompt(&plain))
        else {
            return counter;
        };
        match full.checked_sub(base) {
            Some(delta) if delta > 0 => {
                counter.with_schema_cost(tools, delta, self.config.effective_max_tokens())
            }
            _ => counter,
        }
    }
}
