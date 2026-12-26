# Pivon

**A local AI desktop assistant and an open Rust harness for small language models.** Pivon gives a 1.7B or 4B model tools it can use for real work, including exact calculations, file operations you can review and undo, and searchable history grounded in the original turn.

The GPUI desktop app runs on a headless Rust runtime that the eval runner drives too. Run a compatible model locally, use local documents and memory, and choose whether to enable web search or external services.

[Get started](#get-started) · [What Pivon does](#what-pivon-does) · [How the harness works](#how-the-harness-works) · [Evaluation results](#evaluation-results) · [Verification](#verification)

**Help test Pivon.** We’re looking for hardware testers, design partners and infrastructure sponsors. [Try a two-minute file workflow](docs/marketing/DEMO.md) or [see how to support the project](docs/marketing/SUPPORT.md).

## Get started

```sh
cargo xtask prepare-runtimes
cargo run --manifest-path rust/Cargo.toml -p pivon-app
```

Run these from the repository root. `prepare-runtimes` downloads and verifies the pinned runtime artifacts. In **Settings → Setup and dependencies**, choose an engine and point to an existing model or use the model catalog. Start with **Qwen3.5 4B** for general use or **LFM3 1.7B Q8** for lighter use. Install the optional ONNX MiniLM folder to use semantic search and conversation recall.

The managed runtime supports upstream `llama.cpp`, a separate Bonsai `llama.cpp` build for supported ternary weights, oMLX on Apple Silicon, and [Strata](https://github.com/Niko1221/Strata). Strata runs only a few models; in Pivon that is Inkling 2 Mini, on Macs with 16 GB or more and NVIDIA cards with 8 GB or more. Setup marks the model that suits your hardware for each engine. You can also configure an external OpenAI-compatible endpoint. On Apple Silicon with oMLX, LFM3 1.7B can run with the curated [Loop Head preview](https://huggingface.co/Shadrous/LFM3-1.7B-LoopHead-Preview), which passes each token through the middle layers up to four times. Install it under **Settings → Setup and dependencies**, then set the depth from the composer chip. The Mac build uses a floating island and a docked workspace. The Windows portable build includes a managed SearXNG runtime. [Build and packaging guide](docs/BUILD.md)

The desktop opens even if you have no engine or model yet. Sending a draft with missing local files opens Setup and keeps your draft. After setup, close Settings and send it again.

For unattended setup, run `pivon setup status`, `pivon setup engines`, or `pivon setup models` with the app binary under the account that will run Pivon (`cargo run -p pivon-app -- setup status` from a checkout). These commands use the default profile without opening a window. Use `pivon setup --help` for installation and existing-file options. Review engine install commands before using `install-engine <id> --yes`.

## What Pivon does

| Capability | What you can do |
|---|---|
| **Projects and files** | Keep separate project conversations and branches. Attach a non-media file by path. Selecting an outside file grants read access to that exact file. Approve file changes from chat or Settings. File batches have resolved previews, a durable step log, and conflict-aware undo. |
| **Tools for small models** | Run decimal math, date and time-zone operations, and table queries in Rust. Use files, reminders, local knowledge and optional extensions through typed tool arguments. Inspect whether a tool completed, failed, was denied, or needs review. |
| **Knowledge and conversation recall** | Index a folder with in-process multilingual MiniLM. Search prior turns within the current branch lineage with lexical and semantic retrieval. History sources link back to the originating message. |
| **Reviewed memory** | Keep global, project and session memories. Review suggestions before they become durable. Forgetting an unlinked memory deletes its text. Forgetting a linked memory also scrubs the source turn and derived history. Idle maintenance runs in bounded, preemptible passes. |
| **Scheduling and handoff** | Review and approve reminders or scheduled tasks. Inspect history, pause, resume and cancel from **Scheduled Tasks**. If a request to cancel a task or forget a memory fits several items equally well, Pivon asks which one before deleting anything. Create an editable offline Markdown handoff brief from selected excerpts and verified tool outcomes. |
| **Runtime controls** | Select and switch models, choose a reasoning budget, inspect observed hardware telemetry, and sleep or wake the managed model. Model-native images, audio and video require a compatible engine and model files. |
| **Optional online tools** | Use SearXNG, page reading, MCP extensions and online skill sources when enabled. Local inference, local knowledge and approved offline-capable tools can run with managed online routes disabled. |

SQLite stores the conversation and task history, reviewed memory, grants and metadata. The local vector index can be rebuilt. **Settings → Data → Open data folder** opens the active profile. A configured remote model or online tool can send data to its endpoint. Pivon’s offline switch governs managed network routes.

## Pivon Extras

Open **Settings → Extensions → Pivon Extras** and click **Install** next to any module. Installation verifies the download and activates it for the active profile immediately. Installed modules work offline and can be switched off from the same screen.

| Module | When to use it |
|---|---|
| **English/Turkish tool routing** | Reduce the number of tool schemas on turns with recognized English or Turkish cues. Turns without a match use the default structural tool list. |
| **English/Turkish action notes** | Flag when familiar action wording in a reply lacks a matching verified tool outcome. |
| **English/Turkish citations** | Localize the appended source heading and filter common English and Turkish words when matching claims to sources. |
| **Turkish dates** | Accept Turkish weekday names in the date tool and include the localized weekday in the result. |

Tool approvals and network policy apply with every module enabled. Pivon downloads the small rule packs from the public sibling repository using your online-tools setting. Profiles upgrading from the earlier bundled version install each pack once. For controlled comparisons, the eval harness accepts a repeatable `--extra <module-id>` flag and records the enabled modules in its JSON report. [Pivon Extras source and contribution guide](https://github.com/Shadrous/pivon-extra) · [Eval flags](https://github.com/Shadrous/pivon-evals#running-evals-expects-pivon-next-to-this-repo)

## How the harness works

```mermaid
flowchart LR
    U[Desktop] --> C[Branch-aware context]
    C --> M[Local model]
    M --> V[Argument validation and policy]
    V -->|Approval required| A[User reviews preview]
    A -->|Allowed| T[Rust tools and extensions]
    V -->|Allowed read or compute| T
    A -->|Denied| O[Recorded outcome]
    T --> O
    O -->|Tool result| M
    O --> H[History and verified handoff]
```

By default, Pivon offers policy-allowed tools across languages, with stored-result lookup made available when the conversation references a result. The harness repairs argument format, checks policy, detects repetition and preserves verified tool outcomes during context compaction. The model proposes a step. The runtime records what actually happened.

For episodic recall, the implementation combines ranked FTS5 results and MiniLM embedding matches inside the branch lineage. With one-based ranks $r_\ell$ and $r_s$ and semantic cosine similarity $c$, the rank-fusion contribution is

$$
S_{\mathrm{fusion}}(d) = \frac{1}{60 + r_\ell(d)} + \frac{0.8 + c(d)}{60 + r_s(d)}.
$$

A missing candidate contributes zero for that list. Exact identifiers and recency can also affect final ordering. [Recall implementation](rust/crates/memory/src/metadata/episodic.rs) · [Runtime contracts](AGENTS.md)

## Evaluation results

[Recent evidence and limitations](docs/marketing/EVIDENCE.md) · [Response formatting](docs/FILE_RESPONSE_FORMAT.md) · [Agent comparison audit](docs/QWEN_AND_BONSAI.md)

The sibling eval repo records fixture-based tool use, real-profile chores, engine timing, and branch recall separately. The following results come from **recorded December 10 and December 24 runs**. The later live macOS checks below exercise the app itself and have a different purpose.

### Compute tool on and off

![Two charts comparing task success and median latency with the compute tool enabled and disabled for LFM3 1.7B and Qwen3.5 4B](docs/assets/compute-ablation-2026-12-10.svg)

| Model | Compute off | Compute on | Cases passing all three repeats, off → on |
|---|---:|---:|---:|
| LFM3 1.7B Q8 | 20/30 (66.7%) | 20/30 (66.7%) | 5/10 → 4/10 |
| Qwen3.5 4B Q4 | 19/30 (63.3%) | 25/30 (83.3%) | 6/10 → 6/10 |

Qwen passed six more runs in this batch, with higher median latency. LFM3’s aggregate success was flat and one fewer case passed every repeat. Each condition is a single logged batch of 10 case IDs with three repeats each. [Four raw ablation reports](https://github.com/Shadrous/pivon-evals/tree/97a421beff64d1211e87f09ab9ec68426dac0ec5/reports/evals)

### Asking which item to delete

| Request | Runs that deleted something, before → after | Runs passed, before → after |
|---|---:|---:|
| Unclear: fits several tasks or memories, 3 cases | 12/18 → 0/18 | 3/18 → 14/18 |
| Clear: names one of two similar tasks, 1 case | 6/6 → 6/6 | 6/6 → 6/6 |

| Suite, 3 repeats per case | Qwen3.5 4B Q4, before → after | LFM3 1.7B Q8, before → after |
|---|---:|---:|
| Hard, 16 cases | 28/48 → 35/48 | 22/48 → 28/48 |
| Harness v2, 10 cases | 28/30 → 25/30 | 20/30 → 21/30 |
| Cases, 46 cases | 105/138 → 110/138 | 85/138 → 90/138 |

These December 24 runs used one Colab T4 at concurrency 3. The first table combines both models. The check fired only in the three unclear cases, so the other changes in the suite totals, including Qwen’s drop on Harness v2, are run-to-run variation. Some fixtures and the GPU differ from December 10, so compare each pair only with itself. [Reports and per-case results](https://github.com/Shadrous/pivon-evals/tree/288c4f3b63a5b10abd434801fb4278e4e25186f2/reports/evals#december-24-evidence-asking-which-item-to-delete)

### Recorded Colab L4 snapshots, December 10

| Suite | Model | Task success, before → after | Cases passing all repeats | Batch wall time |
|---|---|---:|---:|---:|
| Hard, 16 cases × 3 | Qwen3.5 4B Q4 | 31/48 → 32/48 | 8/16 → 8/16 | 337.9 s → 286.8 s |
| Harness v2, 10 cases × 3 | Qwen3.5 4B Q4 | 19/30 → 20/30 | 4/10 → 5/10 | 149.6 s → 184.0 s |
| Harness v2, 10 cases × 3 | LFM3 1.7B Q8 | 17/30 → 15/30 | 3/10 → 4/10 | 313.3 s → 398.8 s |

The snapshots used concurrency 3. The hard suite finished sooner with one more passing run. Harness v2 took longer for both models, and LFM3’s per-run and all-repeats scores moved in opposite directions. These are descriptive before/after snapshots. [Original Colab report commit](https://github.com/Shadrous/pivon-evals/commit/8c1858e)

### Compare with another harness

Task success is the fraction of runs passing **all** configured checks. If $I_{i,r}$ is the pass indicator for case $i$ on repeat $r$ and each case runs $R$ times, report both

$$
\text{run success} = \frac{1}{NR}\sum_{i=1}^{N}\sum_{r=1}^{R} I_{i,r}, \qquad
\text{all-repeats success} = \frac{1}{N}\sum_{i=1}^{N}\prod_{r=1}^{R} I_{i,r}.
$$

Record the fixture revision, weights and quantization, engine build, context and reasoning settings, sampling, concurrency and hardware. Keep fixture results distinct from real-profile file effects. Report latency and argument validity separately, and distinguish attempted, blocked and executed calls. `decision_report` checks tool reachability without inference. It is independent of model task success. [Eval harness and reproduction commands](https://github.com/Shadrous/pivon-evals) · [A/B testing guide](https://github.com/Shadrous/pivon-evals/blob/97a421beff64d1211e87f09ab9ec68426dac0ec5/docs/AB_TESTING_GUIDE.md)

## Verification

On December 11, the Apple Silicon desktop and the command-line client of that time (since removed) ran a disposable profile with **LFM3 1.7B Q8, pinned llama.cpp b12387 and ONNX MiniLM**. Live checks covered chat and exact arithmetic, branching and handoff, Settings approval and persistence, a real file grant, batch copy and undo, indexing and retrieval, reviewed memory, local skill inspection, reminder controls and CLI sleep/wake. The workspace suite passed **758 tests**, with two ignored, and the deterministic routing smoke passed **61 checks across five languages**. [Live check details and platform limits](docs/USER_ACCEPTANCE.md#macos-live-smoke-2026-12-11)

On macOS, all four Extras installed and activated from Settings. The shared runtime then used the downloaded weekday pack in an offline LFM3 1.7B turn and returned `weekday_tr: Salı` for `SALI`. The eval flags support controlled measurements of the rule packs.

The project targets Apple Silicon and consumer GPUs with roughly 4–12 GB VRAM. Context recommendations use observed hardware, model size and architecture. On discrete GPUs, the automatic budget reserves the larger of about 1 GiB or 15% before rounding down. Live Windows/NVIDIA acceptance is still pending, including the 4 GB floor. [Hardware budget implementation](rust/crates/core/src/tuning.rs) · [Acceptance checks](docs/USER_ACCEPTANCE.md)

```sh
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
cargo test --manifest-path rust/Cargo.toml --workspace
```

[Source and agent guide](AGENTS.md) · [Acceptance checks](docs/USER_ACCEPTANCE.md) · [Build guide](docs/BUILD.md)

## License

Apache 2.0. [License](LICENSE-APACHE)

Pivon can install [Strata](https://github.com/Niko1221/Strata) (MIT, Copyright (c) 2026 Niko1221 and the Strata contributors) as an optional engine. Its license and the credits for its models are in [Third-party notices](THIRD_PARTY_NOTICES.md).
