use crate::config::PiertanovaConfig;
use anyhow::Result;
use futures_core::Stream;

// Note: Requires mistralrs in real implementation. Stubs for compiling.

#[derive(Debug, Clone)]
pub enum MessageRole {
    System,
    User,
    Assistant,
}

#[derive(Debug, Clone)]
pub struct ChatMessage {
    pub role: MessageRole,
    pub content: String,
}

pub struct InferenceEngine {
    // _model: Arc<MistralRs>,
}

impl InferenceEngine {
    pub async fn load(config: &PiertanovaConfig) -> Result<Self> {
        todo!("Load GGUF model via mistralrs: {:?}", config)
    }

    pub async fn chat(&self, _messages: Vec<ChatMessage>) -> Result<String> {
        todo!("Implement single chat completion")
    }

    pub async fn chat_stream(&self, _messages: Vec<ChatMessage>) -> Result<impl Stream<Item = String>> {
        todo!("Implement streaming chat completion");
        #[allow(unreachable_code)]
        Ok(async_stream::stream! {
            yield String::new();
        })
    }

    pub fn unload(&mut self) {
        todo!("Unload model")
    }

    pub fn is_loaded(&self) -> bool {
        todo!("Check if model is loaded")
    }
}
