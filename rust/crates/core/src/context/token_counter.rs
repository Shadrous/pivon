use crate::engine::ChatMessage;
use serde_json::Value;
use std::time::Duration;
use tracing::debug;

/// Token estimation and exact tokenizer query engine.
#[derive(Debug, Clone)]
pub struct TokenCounter {
    server_host: String,
    server_port: u16,
    client: reqwest::Client,
}

impl TokenCounter {
    /// Create a new TokenCounter connected to the specified llama-server endpoint.
    pub fn new(server_host: impl Into<String>, server_port: u16) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(500))
            .build()
            .unwrap_or_default();

        Self {
            server_host: server_host.into(),
            server_port,
            client,
        }
    }

    /// Query the exact token count from the active GGUF model via llama-server /tokenize.
    /// Falls back to `estimate_text` if the server is offline or fails to respond.
    pub async fn count_text_exact(&self, text: &str) -> usize {
        if text.is_empty() {
            return 0;
        }

        let url = format!("http://{}:{}/tokenize", self.server_host, self.server_port);

        let body = serde_json::json!({
            "content": text,
            "add_special": false,
        });

        let mut request = self.client.post(&url).json(&body);
        if crate::engine::is_loopback_host(&self.server_host) {
            // /tokenize is not public once llama-server has an API key.
            request = request.bearer_auth(crate::process::managed_engine_api_key());
        }
        match request.send().await {
            Ok(resp) if resp.status().is_success() => {
                #[derive(serde::Deserialize)]
                struct TokenizeResponse {
                    tokens: Vec<u32>,
                }

                if let Ok(data) = resp.json::<TokenizeResponse>().await {
                    return data.tokens.len();
                }
                self.estimate_text(text)
            }
            Err(e) => {
                debug!(
                    "llama-server /tokenize unavailable ({}), using fallback estimator",
                    e
                );
                self.estimate_text(text)
            }
            _ => self.estimate_text(text),
        }
    }

    /// Fast, universal, multilingual token estimator.
    ///
    /// Correctly accounts for:
    /// - CJK characters (Chinese/Nanbeige/Qwen, Japanese, Korean)
    /// - Code and JSON syntax ({}, [], symbols, newlines)
    /// - Latin/English words and subword tokens
    pub fn estimate_text(&self, text: &str) -> usize {
        if text.is_empty() {
            return 0;
        }

        let mut token_count: f32 = 0.0;
        let mut latin_word_len = 0;

        for c in text.chars() {
            match c {
                // CJK Unified Ideographs & Hangul/Kana ranges
                '\u{4e00}'..='\u{9fff}'
                | '\u{3400}'..='\u{4dbf}'
                | '\u{20000}'..='\u{2a6df}'
                | '\u{3040}'..='\u{30ff}'
                | '\u{ac00}'..='\u{d7af}' => {
                    // Flush any pending latin word
                    if latin_word_len > 0 {
                        token_count += (latin_word_len as f32 / 3.8).max(1.0);
                        latin_word_len = 0;
                    }
                    // CJK characters average ~1.2 tokens across modern BPE vocabularies (Qwen/Nanbeige/Gemma)
                    token_count += 1.2;
                }
                // Whitespace and newlines
                ' ' | '\t' | '\r' => {
                    if latin_word_len > 0 {
                        token_count += (latin_word_len as f32 / 3.8).max(1.0);
                        latin_word_len = 0;
                    }
                }
                '\n' => {
                    if latin_word_len > 0 {
                        token_count += (latin_word_len as f32 / 3.8).max(1.0);
                        latin_word_len = 0;
                    }
                    token_count += 0.5;
                }
                // Punctuation and code syntax symbols
                '{' | '}' | '[' | ']' | '(' | ')' | '<' | '>' | '=' | ':' | ';' | ',' | '.'
                | '!' | '?' | '"' | '\'' | '`' | '/' | '\\' | '|' | '@' | '#' | '$' | '%' | '^'
                | '&' | '*' | '+' | '-' | '~' => {
                    if latin_word_len > 0 {
                        token_count += (latin_word_len as f32 / 3.8).max(1.0);
                        latin_word_len = 0;
                    }
                    token_count += 0.75;
                }
                // Standard Latin / alphanumeric characters
                _ => {
                    latin_word_len += 1;
                }
            }
        }

        if latin_word_len > 0 {
            token_count += (latin_word_len as f32 / 3.8).max(1.0);
        }

        (token_count.ceil() as usize).max(1)
    }

    /// Estimate tokens for a single ChatMessage including role formatting and tool call overhead.
    pub fn estimate_message(&self, message: &ChatMessage) -> usize {
        let mut tokens = 4; // Formatting overhead (<|im_start|>role\n ... <|im_end|>)

        if let Some(ref content) = message.content {
            tokens += self.estimate_text(content);
        }

        tokens += message.media.tokens;

        if let Some(ref reasoning) = message.reasoning_content {
            tokens += self.estimate_text(reasoning) + 2;
        }

        if let Some(ref name) = message.name {
            tokens += self.estimate_text(name) + 1;
        }

        if let Some(ref tool_call_id) = message.tool_call_id {
            tokens += self.estimate_text(tool_call_id) + 1;
        }

        if let Some(ref tool_calls) = message.tool_calls {
            for call in tool_calls {
                tokens += 8; // Tool call delimiter overhead
                tokens += self.estimate_text(&call.id);
                tokens += self.estimate_text(&call.function.name);
                tokens += self.estimate_text(&call.function.arguments);
            }
        }

        tokens
    }

    /// Estimate total tokens for a slice of ChatMessages.
    pub fn estimate_messages(&self, messages: &[ChatMessage]) -> usize {
        messages
            .iter()
            .map(|m| self.estimate_message(m))
            .sum::<usize>()
            + 2 // Conversation prefix/suffix
    }

    /// Estimate tokens for an OpenAI tool definitions JSON payload.
    pub fn estimate_tools(&self, tools_schema: Option<&Value>) -> usize {
        match tools_schema {
            Some(schema) => {
                let schema_str = schema.to_string();
                self.estimate_text(&schema_str) + 16
            }
            None => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{FunctionCall, ToolCall};

    #[test]
    fn test_estimate_text_english_and_code() {
        let counter = TokenCounter::new("127.0.0.1", 8080);
        let text =
            "Hello world! This is a simple test function: fn add(a: i32, b: i32) -> i32 { a + b }";
        let tokens = counter.estimate_text(text);
        assert!((20..=40).contains(&tokens), "Estimated {} tokens", tokens);
    }

    #[test]
    fn test_estimate_text_multilingual_cjk() {
        let counter = TokenCounter::new("127.0.0.1", 8080);
        // Chinese text (Nanbeige / Qwen testing)
        let text = "你好，世界！这是一个多语言测试。";
        let tokens = counter.estimate_text(text);
        assert!(
            (12..=25).contains(&tokens),
            "Estimated {} tokens for Chinese text",
            tokens
        );
    }

    #[test]
    fn test_estimate_message_with_tool_calls() {
        let counter = TokenCounter::new("127.0.0.1", 8080);
        let mut msg = ChatMessage::assistant("I will search for the file.");
        msg.tool_calls = Some(vec![ToolCall {
            id: "call_abc123".to_string(),
            call_type: "function".to_string(),
            function: FunctionCall {
                name: "read_file".to_string(),
                arguments: r#"{"path": "src/main.rs"}"#.to_string(),
            },
        }]);

        let tokens = counter.estimate_message(&msg);
        assert!((25..=55).contains(&tokens), "Estimated {} tokens", tokens);
    }
}
