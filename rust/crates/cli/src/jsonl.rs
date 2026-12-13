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
    let answer_only = input
        .get("answer_only")
        .map(|v| v.as_bool().context("Expected a boolean answer_only"))
        .transpose()?
        .unwrap_or(false);
    let session = chat::create_session(None, None)?;
    chat::switch_session(session.id)?;
    let emit = move |event: StreamEvent| {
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
                tool_call_id, tool_name, success, outcome, ..
            } => json!({"finished":tool_name,"success":success,"outcome":outcome,"call_id":tool_call_id}),
            StreamEvent::UserMessageRecorded { .. } => json!({"recorded":true}),
            _ => return,
        };
        println!("{record}");
    };
    if answer_only {
        pivon_api::desktop::start_chat(
            chat::allocate_stream_id(),
            prompt.to_owned(),
            Vec::new(),
            Vec::new(),
            None,
            pivon_api::desktop::ChatOptions {
                answer_only: true,
                ..Default::default()
            },
            emit,
        )
        .await
    } else {
        chat::send_message_stream(prompt.to_owned(), None, emit).await
    }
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
