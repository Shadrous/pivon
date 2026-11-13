//! Engine benchmark through Piertanova's own managed launch path.
//!
//! Starts one engine with the app's launch profile (same arguments, API key,
//! process ownership and cleanup), runs fixed prompts over the
//! OpenAI-compatible API, then stops it and checks the process is gone.
//! Shutdown timing and memory are reported separately, as AGENTS.md requires.
//!
//! ```text
//! cargo run --release -p piertanova-core --example engine_bench -- \
//!   --engine omlx --model /abs/models/mlx/LFM3-1.7B-MLX-8bit --runs 5
//! cargo run --release -p piertanova-core --example engine_bench -- \
//!   --engine llama_cpp --model /abs/LFM3-1.7B-Q8_0.gguf \
//!   --server /abs/bin/llama-macos-arm64/llama-server --runs 5
//! ```
//! Prints one JSON object on stdout; progress goes to stderr.

use anyhow::{bail, Context, Result};
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use piertanova_core::config::PiertanovaConfig;
use piertanova_core::engines::EngineKind;
use piertanova_core::process::{managed_engine_api_key, ProcessRegistry};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{Duration, Instant};

struct Args {
    engine: EngineKind,
    model: PathBuf,
    server: Option<PathBuf>,
    port: u16,
    runs: usize,
    max_tokens: usize,
    context: usize,
}

fn parse_args() -> Result<Args> {
    let mut engine = None;
    let mut model = None;
    let mut server = None;
    let mut port = 8095;
    let mut runs = 5;
    let mut max_tokens = 200;
    let mut context = 8192;
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        let mut value = || args.next().context(format!("{flag} needs a value"));
        match flag.as_str() {
            "--engine" => {
                engine = Some(serde_json::from_value(Value::String(value()?))?);
            }
            "--model" => model = Some(PathBuf::from(value()?)),
            "--server" => server = Some(PathBuf::from(value()?)),
            "--port" => port = value()?.parse()?,
            "--runs" => runs = value()?.parse()?,
            "--max-tokens" => max_tokens = value()?.parse()?,
            "--context" => context = value()?.parse()?,
            other => bail!("unknown argument {other}"),
        }
    }
    Ok(Args {
        engine: engine.context("--engine is required")?,
        model: model.context("--model is required")?,
        server,
        port,
        runs,
        max_tokens,
        context,
    })
}

fn tools() -> Value {
    json!([
        {"type": "function", "function": {
            "name": "search",
            "description": "Search the web for current information.",
            "parameters": {"type": "object", "properties": {
                "query": {"type": "string", "description": "Search query"},
                "effort": {"type": "string", "enum": ["quick", "deep"]}
            }, "required": ["query"]}}},
        {"type": "function", "function": {
            "name": "memory",
            "description": "Manage the user's saved memories.",
            "parameters": {"type": "object", "properties": {
                "action": {"type": "string", "enum": ["list", "remember", "update", "forget"]},
                "text": {"type": "string"}
            }, "required": ["action"]}}}
    ])
}

fn long_document() -> String {
    let paragraph = "The city council met on Tuesday to review the transport budget. \
        Members debated bus frequency, cycling lanes, road maintenance and the cost of \
        winter gritting. A proposal to extend night services passed narrowly, while a \
        plan to raise parking fees was postponed until a traffic survey is complete. ";
    paragraph.repeat(18)
}

struct Prompt {
    name: &'static str,
    messages: Value,
    tools: bool,
    /// Prefix a unique ID per request so no prompt cache can be reused;
    /// measures real prefill. Non-fresh prompts repeat exactly, like a
    /// conversation prefix does.
    fresh: bool,
}

fn prompts() -> Vec<Prompt> {
    vec![
        Prompt {
            name: "short",
            messages: json!([
                {"role": "system", "content": "You are a concise assistant."},
                {"role": "user", "content": "Explain in three sentences how a hash map works."}
            ]),
            tools: false,
            fresh: false,
        },
        Prompt {
            name: "long_context",
            messages: json!([
                {"role": "system", "content": "You are a concise assistant."},
                {"role": "user", "content": format!(
                    "Summarize the decisions in this text in two sentences.\n\n{}",
                    long_document()
                )}
            ]),
            tools: false,
            fresh: false,
        },
        Prompt {
            name: "tool_call",
            messages: json!([
                {"role": "system", "content": "You are Piertanova. Call a tool when the question needs current information."},
                {"role": "user", "content": "Who won the most recent Formula 1 race?"}
            ]),
            tools: true,
            fresh: false,
        },
        Prompt {
            name: "long_context_fresh",
            messages: json!([
                {"role": "system", "content": "You are a concise assistant."},
                {"role": "user", "content": format!(
                    "Summarize the decisions in this text in two sentences.\n\n{}",
                    long_document()
                )}
            ]),
            tools: false,
            fresh: true,
        },
    ]
}

#[derive(Debug, Default, Clone)]
struct Sample {
    ttft_ms: f64,
    total_ms: f64,
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    content_chunks: usize,
    reasoning_chunks: usize,
    tool_call: Option<(String, bool)>,
}

/// Request settings shared by every prompt; mirrors what the app sends.
struct RequestContext<'a> {
    client: &'a reqwest::Client,
    url: &'a str,
    model_id: &'a str,
    max_tokens: usize,
    chat_template_kwargs: Value,
}

async fn run_prompt(ctx: &RequestContext<'_>, prompt: &Prompt) -> Result<Sample> {
    let (client, url) = (ctx.client, ctx.url);
    let mut body = json!({
        "model": ctx.model_id,
        "messages": if prompt.fresh {
            let mut messages = prompt.messages.clone();
            let system = messages[0]["content"].as_str().unwrap_or_default().to_string();
            messages[0]["content"] = Value::String(format!(
                "Request {}. {system}",
                uuid::Uuid::new_v4().simple()
            ));
            messages
        } else {
            prompt.messages.clone()
        },
        "temperature": 0.0,
        "max_tokens": ctx.max_tokens,
        "stream": true,
        "stream_options": {"include_usage": true},
        // Thinking is disabled by default in the app; send the same kwargs.
        "chat_template_kwargs": ctx.chat_template_kwargs,
    });
    if prompt.tools {
        body["tools"] = tools();
    }
    let started = Instant::now();
    let response = client
        .post(url)
        .bearer_auth(managed_engine_api_key())
        .json(&body)
        .send()
        .await?;
    if !response.status().is_success() {
        bail!("HTTP {}: {}", response.status(), response.text().await?);
    }
    let mut events = response.bytes_stream().eventsource();
    let mut sample = Sample::default();
    let mut first: Option<Instant> = None;
    let mut tool_name = String::new();
    let mut tool_args = String::new();
    while let Some(event) = events.next().await {
        let event = event?;
        if event.data == "[DONE]" {
            break;
        }
        let Ok(chunk) = serde_json::from_str::<Value>(&event.data) else {
            continue;
        };
        if let Some(usage) = chunk.get("usage").filter(|usage| !usage.is_null()) {
            sample.prompt_tokens = usage["prompt_tokens"].as_u64();
            sample.completion_tokens = usage["completion_tokens"].as_u64();
        }
        let Some(delta) = chunk["choices"].get(0).map(|choice| &choice["delta"]) else {
            continue;
        };
        let has_content = delta["content"]
            .as_str()
            .is_some_and(|text| !text.is_empty());
        let has_reasoning = ["reasoning_content", "reasoning"]
            .iter()
            .any(|key| delta[*key].as_str().is_some_and(|text| !text.is_empty()));
        let calls = delta["tool_calls"].as_array();
        if has_content || has_reasoning || calls.is_some_and(|calls| !calls.is_empty()) {
            first.get_or_insert_with(Instant::now);
        }
        if has_content {
            sample.content_chunks += 1;
        }
        if has_reasoning {
            sample.reasoning_chunks += 1;
        }
        for call in calls.into_iter().flatten() {
            tool_name.push_str(call["function"]["name"].as_str().unwrap_or_default());
            tool_args.push_str(call["function"]["arguments"].as_str().unwrap_or_default());
        }
    }
    let finished = Instant::now();
    let first = first.unwrap_or(finished);
    sample.ttft_ms = (first - started).as_secs_f64() * 1000.0;
    sample.total_ms = (finished - started).as_secs_f64() * 1000.0;
    if !tool_name.is_empty() {
        let valid = serde_json::from_str::<Value>(&tool_args).is_ok_and(|args| args.is_object());
        sample.tool_call = Some((tool_name, valid));
    }
    Ok(sample)
}

fn footprint_mb(pid: u32) -> (Option<f64>, Option<f64>) {
    let Ok(output) = std::process::Command::new("footprint")
        .args(["-p", &pid.to_string()])
        .output()
    else {
        return (None, None);
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let read = |key: &str| {
        text.lines()
            .find(|line| line.trim_start().starts_with(key))
            .and_then(|line| line.split(':').nth(1))
            .and_then(|value| {
                let mut parts = value.split_whitespace();
                let number: f64 = parts.next()?.parse().ok()?;
                Some(match parts.next()? {
                    "KB" => number / 1024.0,
                    "MB" => number,
                    "GB" => number * 1024.0,
                    _ => return None,
                })
            })
    };
    (read("phys_footprint:"), read("phys_footprint_peak:"))
}

fn median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.total_cmp(b));
    Some(values[values.len() / 2])
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args()?;
    let data_dir = std::env::temp_dir().join(format!(
        "piertanova-engine-bench-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let model_path = args.model.canonicalize().context("model path")?;
    let mut config = PiertanovaConfig::default();
    config.engine.kind = args.engine;
    config.model_path = model_path.parent().context("model parent")?.to_path_buf();
    config.model_file = model_path
        .file_name()
        .context("model name")?
        .to_string_lossy()
        .into_owned();
    if let Some(server) = &args.server {
        config.server_path = server.canonicalize().context("server path")?;
    }
    config.server_port = args.port;
    config.context_length = args.context;
    config.gpu_layers = 99;
    config.data_dir = data_dir.clone();
    // Bench measures the engine, not the app's VRAM admission heuristics.
    config.allow_experimental_override = true;

    let registry = ProcessRegistry::global();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .build()?;
    let url = format!("http://127.0.0.1:{}/v1/chat/completions", args.port);
    let prompts = prompts();

    eprintln!("starting {} with {}", args.engine, config.model_file);
    let launch = Instant::now();
    registry
        .ensure_server_ready(&config, &client)
        .await
        .context("engine failed to start")?;
    let ready_ms = launch.elapsed().as_secs_f64() * 1000.0;
    let ctx = RequestContext {
        client: &client,
        url: &url,
        model_id: &config.model_file,
        max_tokens: args.max_tokens,
        chat_template_kwargs: config.chat_template_kwargs(),
    };
    let cold = run_prompt(&ctx, &prompts[0]).await?;
    let cold_first_token_ms =
        launch.elapsed().as_secs_f64() * 1000.0 - cold.total_ms + cold.ttft_ms;
    let pid = registry
        .get_server_process()
        .lock()
        .await
        .as_ref()
        .and_then(|process| process.pid());

    let mut results = serde_json::Map::new();
    for prompt in &prompts {
        let mut ttft = Vec::new();
        let mut decode = Vec::new();
        let mut prefill = Vec::new();
        let mut last = Sample::default();
        // One warm-up run per prompt, then measured runs.
        run_prompt(&ctx, prompt).await?;
        for run in 0..args.runs {
            let sample = run_prompt(&ctx, prompt).await?;
            eprintln!(
                "{} run {}: ttft {:.0} ms, total {:.0} ms, tokens {:?}",
                prompt.name,
                run + 1,
                sample.ttft_ms,
                sample.total_ms,
                sample.completion_tokens
            );
            ttft.push(sample.ttft_ms);
            let decode_ms = (sample.total_ms - sample.ttft_ms).max(1.0);
            if let Some(tokens) = sample.completion_tokens.filter(|tokens| *tokens > 1) {
                decode.push((tokens - 1) as f64 / (decode_ms / 1000.0));
            }
            if let Some(tokens) = sample.prompt_tokens {
                prefill.push(tokens as f64 / (sample.ttft_ms / 1000.0).max(0.001));
            }
            last = sample;
        }
        results.insert(
            prompt.name.to_string(),
            json!({
                "median_ttft_ms": median(&mut ttft),
                "median_decode_tok_s": median(&mut decode),
                "median_prefill_tok_s_upper_bound": median(&mut prefill),
                "prompt_tokens": last.prompt_tokens,
                "completion_tokens": last.completion_tokens,
                "content_chunks": last.content_chunks,
                "reasoning_chunks": last.reasoning_chunks,
                "tool_call": last.tool_call.as_ref().map(|(name, valid)| json!({
                    "name": name, "arguments_valid_json": valid
                })),
            }),
        );
    }

    let (footprint, peak) = pid.map(footprint_mb).unwrap_or((None, None));
    // Resident size includes memory-mapped weights (llama.cpp maps GGUF
    // weights into Metal buffers, which phys_footprint leaves out).
    let rss_mb = pid.and_then(|pid| {
        let output = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &pid.to_string()])
            .output()
            .ok()?;
        let kb: f64 = String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .ok()?;
        Some(kb / 1024.0)
    });
    let stop_ms = registry.unload_server().await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let process_gone = pid.is_none_or(|pid| unsafe { libc::kill(pid as i32, 0) } != 0);
    let port_free = std::net::TcpListener::bind(("127.0.0.1", args.port)).is_ok();
    let _ = std::fs::remove_dir_all(&data_dir);

    let report = json!({
        "engine": args.engine,
        "model": config.model_file,
        "runs": args.runs,
        "max_tokens": args.max_tokens,
        "context": args.context,
        "startup_ready_ms": ready_ms,
        "cold_first_token_ms": cold_first_token_ms,
        "prompts": results,
        "server_phys_footprint_mb": footprint,
        "server_phys_footprint_peak_mb": peak,
        "server_rss_mb": rss_mb,
        "shutdown": {
            "stop_ms": stop_ms,
            "process_gone_after_300ms": process_gone,
            "port_free_after_300ms": port_free,
        },
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
