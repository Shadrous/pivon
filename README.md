# Piertanova

A lightweight, privacy-first AI assistant that runs entirely on your machine, learns from your interactions, and provides instant help via a beautiful hotkey-activated overlay.

## Features

- **100% Local** — All data stays on your machine. No cloud, no telemetry, no tracking.
- **Lightweight** — Runs a 3B parameter model in ~3.5 GB VRAM. Designed for entry-level hardware.
- **Hot-Swappable Models** — Use any GGUF model. Default: `gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf` (2.62 GB QAT).
- **Conversation-First Learning** — Learns from your interactions, not surveillance.
- **Smart Search** — Parallel search with learned preferences and source trust scoring.
- **Beautiful GUI** — Flutter desktop overlay with Spotlight-style hotkey activation.
- **MCP Compatible** — Connect to thousands of existing MCP tool servers.
- **Resource Aware** — Automatically unloads when your system needs GPU/RAM (sub-10ms VRAM recovery).

## Architecture

- **Backend**: Rust (Cargo workspace) — inference, RAG, tools, daemon
- **Frontend**: Flutter (desktop) — overlay GUI with acrylic effects
- **Bridge**: `flutter_rust_bridge` v2 — type-safe Dart ↔ Rust FFI
- **Inference**: Managed `llama-server` (CUDA 13.3) — OpenAI-compatible SSE streaming with process supervisor
- **RAG**: TurboVec (vector index) + LanceDB (metadata) + nomic-embed-text-v2 (embeddings)
- **Storage**: SQLite (conversations, settings) + JSONL (activity logs)

## Hardware Requirements

| Component | Minimum | Recommended |
|-----------|---------|-------------|
| GPU       | 4 GB VRAM | 6+ GB VRAM |
| RAM       | 8 GB     | 16+ GB      |
| CPU       | 4 cores  | 8+ cores    |
| Disk      | 5 GB     | 10+ GB      |

## Quick Start

```bash
# Clone the repository
git clone https://github.com/yourusername/piertanova.git
cd piertanova

# Build the Rust backend
cd rust
cargo build

# Run the terminal chat (M1)
cargo run -p piertanova-core --bin piertanova-cli

# (Later) Run the Flutter frontend
cd ../flutter
flutter run -d windows
```

## Project Structure

```
piertanova/
├── rust/           # Rust backend (Cargo workspace)
│   └── crates/     # core, memory, daemon, mcp-client, tools, api
├── flutter/        # Flutter desktop frontend
├── data/           # User data (gitignored)
└── docs/           # Documentation
```

## License

Licensed under Apache 2.0. See [LICENSE-APACHE](LICENSE-APACHE) for details.
