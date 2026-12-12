//! Non-interactive chat transport. Every record starts a fresh conversation.
use anyhow::{Context, Result};
use pivon_api::chat::{self, StreamEvent};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

async fn send(line: &str) -> Result<String> {
    let started = std::time::Instant::now();
    let input: Value = serde_json::from_str(line)?;
    let prompt = input["prompt"]
        .as_str()
        .filter(|p| !p.trim().is_empty())
        .context("Expected a nonempty prompt string")?;
    let session = chat::create_session(None, None)?;
    chat::switch_session(session.id)?;
    chat::send_message_stream(prompt.to_owned(), None, move |event| {
        let record = match event {
            StreamEvent::ToolApprovalRequired {
                request_id,
                tool_name,
                ..
            } => {
                let _ = chat::approve_tool(request_id, false);
                json!({"denied":tool_name})
            }
            StreamEvent::ModelRequest { metrics } => json!({
                "request": metrics,
                "request_start_ms": (started.elapsed().as_millis() as u64).saturating_sub(metrics.elapsed_ms)
            }),
            StreamEvent::ToolStarted { tool_name, .. } => json!({"tool":tool_name}),
            StreamEvent::ToolFinished {
                tool_name, success, ..
            } => json!({"finished":tool_name,"success":success}),
            StreamEvent::UserMessageRecorded { .. } => json!({"recorded":true}),
            _ => return,
        };
        println!("{record}");
    })
    .await
}

pub(super) async fn run() -> Result<()> {
    for line in io::stdin().lock().lines() {
        let result = match send(&line?).await {
            Ok(answer) => json!({"done":true,"answer":answer}),
            Err(error) => json!({"done":true,"error":error.to_string()}),
        };
        println!("{result}");
        io::stdout().flush()?;
    }
    Ok(())
}
