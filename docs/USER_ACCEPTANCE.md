# User acceptance and live smoke checks

Windows acceptance remains pending. Use the checklist on the intended Windows machine and GPU, and record failures before treating the candidate as production ready. The live macOS check below covers a separate configuration.

## macOS live smoke, 2026-12-11

Built the desktop and CLI from the working tree and ran each against a disposable profile on Apple Silicon. Used the installed `LFM3-1.7B-Q8_0.gguf`, `llama.cpp b12387`, a 16,384-token context, and the local MiniLM ONNX model. Kept managed online tools off.

| Path | Observed result |
|---|---|
| Island and Docked chat | Submitted `17.25 × 3` from the island. The live tool trace showed successful `compute` execution and the answer `51.75`. Docked mode displayed the same turn. |
| Branch and handoff | Branched from the computed reply. The fork retained the parent turn and its editable Handoff Brief listed `compute` as a verified step. |
| Approval and Settings | Denied a fixture write from Settings. The tool showed Denied and the file did not exist. An unsaved Thinking level change stayed visible after denial, then persisted on save. The rebuilt approval strip displayed the same resolved batch plan as chat. |
| Projects and batch undo | Registered a fixture project and picked one outside file through the composer. The grant badge appeared and `read_file` returned its exact marker. Approved a one-file copy after preview, compared both files byte-for-byte, and used `/batches undo` to remove the copy while keeping the original. |
| Knowledge | Indexed one document with MiniLM. GUI search and CLI `/rag` returned its expected passage. The CLI reported that the result was injected into working context. |
| Memory and skills | Approved an explicit project memory and confirmed it survived restart. Observed a separate conversation suggestion awaiting review and opened the Forget confirmation. Found a local skill in the Skills panel and matched its displayed SHA-256 against the source file. |
| Schedule and lifecycle | Created and approved a one-time fixture reminder, then paused, resumed and cancelled it. The cancelled state survived restart and the rebuilt GUI and CLI omitted the next-run label. The CLI offloaded and woke the model successfully. |
| CLI and automated checks | `/help`, unknown-command handling, sessions, storage views and fixture lists responded. Workspace Clippy passed with `-D warnings`. Workspace tests recorded 758 passed and two ignored. The no-model routing smoke recorded 61 passing cases across five languages. |

Live coverage was limited to this model, engine, and profile. Online SearXNG and remote MCP connections, multimodal models, oMLX and Bonsai, physical Windows and Linux setups, and long-running performance were outside this pass. The Forget dialog was inspected live, and permanent scrubbing was exercised by the workspace tests.

## Before testing

Use a disposable Windows user profile or another isolated profile with its own app data. Use small, nonprivate fixture folders and harmless files. Do not use a normal profile for wipes, cache resets, shell actions, or autostart checks. Keep the model and llama.cpp runtime as real files; a mock or status fixture is not evidence of real inference or hardware behavior.

The Windows package metadata targets x64 Windows Desktop from version `10.0.17763.0` (Windows 10 version 1809). Resource use depends on the selected model, context, driver, memory layout, and concurrent GPU workloads; no single VRAM figure is a guarantee of fit.

Record the package product version (when `-Version` is omitted, the version derived from `[workspace.package] version` in `rust/Cargo.toml` — currently `0.1.0`; MSIX identity appends `.0`) and package SHA-256, Windows version/build, display scale and resolution, GPU and driver, model filename/hash/quantization, llama-server build, context setting, offline setting, and whether VRAM telemetry is available.

## Checklist

| Check | Steps | Expected outcome |
|---|---|---|
| Portable GUI launch | Extract the current portable ZIP into its own folder and launch `pivon.exe` from that folder. Keep `bin/` and the other bundled files adjacent as packaged. | The input bar appears and the tray icon is present. Closing a window hides it to the tray; **Quit** from the tray exits cleanly. Starting the app does not write logs or databases into the extracted package; mutable profile data goes to the configured writable app location. |
| Fresh profile and setup | Start the app from a new test profile without the inference model configured. Type a draft and send it. In **Settings → Setup and dependencies**, save the llama-server path and use **Save engine and models** to select a local GGUF. Close Settings. | The draft survives the switch to Settings and can be sent after setup. Missing dependencies are identified by name and state. The `Configured`, `Installed`, `Running`, and `Ready` observations match the actual files/endpoints. `Unknown` or `Blocked offline` is not shown as ready. Local chat becomes ready only after its runtime and model checks pass. |
| Preselected model download | In a disposable profile, inspect the preselected model cards (**Qwen3.5 4B** default, **LFM3 1.7B** lighter, optional **Qwen3.5 9B** / **Ternary-Bonsai-2.5-27B**) under **Preselected model downloads**. With internet tools enabled, download one preset; watch progress and verify selection. Also check cancellation, an offline attempt, and selection of an already installed verified file. | A completed transfer matches its published size and SHA-256 before the path is selected. Cancellation and network failure show an error or cancelled state without replacing a valid model. Offline policy blocks new transfers while a verified installed file can still be selected. These checks do not prove inference quality or embedding readiness. |
| Correct a bad path | Enter an invalid runtime or model path in **Settings → Setup and dependencies**, save it, then correct it and choose **Check again**. | The invalid path produces an actionable failure; correcting it refreshes status without a reinstall. Setup probes files and local endpoints; they do not benchmark the model. |
| Local chat and reasoning | With the real configured model, ask a simple question. In **Settings → General**, select **Quick**, **Balanced**, and **Deep**; inspect **Thinking / Reasoning Mode** and its displayed reasoning. | Requests use the selected reasoning depth. The transcript has no visible `<think>`/`<thought>` tags, fabricated tool result, or cross-turn reasoning leakage. Record response usefulness separately from runtime correctness. |
| Tool approval and cancellation | In a disposable profile, read a file, request a write and shell command, and deny each approval. Cancel a pending approval and generation. Repeat with a legacy confirmation-off config. Explicitly approve a harmless fixture mutation. | Reads proceed; interactive mutations always require approval. Denied, missing and cancelled approvals cause zero effects and never report completion. An approved mutation produces the intended fixture effect. Legacy settings cannot bypass approval; input remains usable after cancellation. |
| Approval while editing Settings | Start a turn that requests approval for a harmless fixture mutation. Open **Settings**, edit a value without saving, and resolve the request from Settings when it appears. | The approval can be resolved in Settings, which retains the unsaved value. |
| Attachment rejection and retry | In a disposable profile, attach an image with a compatible model, then use a context size small enough to reject the draft. Increase the context and retry. | The rejected send returns the attachment chip with the same file. A successfully recorded turn consumes the chip once. |
| Session and branch ownership | Start a longer reply, open Docked view, switch to another stored session, try a second send, branch a prior message, then restart and inspect both sessions and an exported debug log. | Text, reasoning, tool calls, and results stay with their originating session. Busy/draft state is clear. A selected branch contains the expected history. Do not share unsanitized debug output. |
| Offline policy | In **Settings → General**, turn **Web search and online tools** off. Try web search, an online skill operation, and a configured external MCP tool. Continue a local chat and a local file read. | Managed online routes report that they are blocked or unavailable; local inference and local reads remain available. This setting is app policy, not an operating-system firewall. |
| Fresh context and hardware | Across two turns spanning a date/timezone change, inspect model request diagnostics and ask for hardware diagnostics with the daemon stopped. | One current environment block is accounted per request; no fake user history is stored. Diagnostics is read-only and returns actual or unavailable fields without starting inference, embeddings or a monitor. |
| Search and domain preferences | Launch with internet tools enabled; check SearXNG readiness, perform a search, and expand Sources beside reasoning. Open a source link. Up/down/clear a domain preference in Sources and Settings, then reopen and branch the conversation. Repeat same-tool calls and narrow layouts. Turn internet off/on and quit. | Sources begins collapsed, preserves citations and per-invocation evidence, and does not invent sources for older text-only history. Same-domain cards synchronize one replaceable persisted preference; errors are visible. Curated priors and unknown-origin legacy aggregates stay distinct. Search reports empty/partial/provider failures honestly; no score verifies truth. The owned SearXNG child stops on quit/offline. |
| Real semantic retrieval | Configure the in-process ONNX MiniLM embedder (`paraphrase-multilingual-MiniLM-L12-v2`) folder on **Setup and dependencies**. In Docked view, open **Knowledge**, index two small fixture folders, search for a paraphrase, edit or remove one fixture, and rescan. Use **Data → Clear the vector cache** and rebuild. | Results come from the real indexed files and reflect changes after re-indexing. Partial/unavailable states are visible. Wiping the TurboVec cache leaves source files and SQLite indexing metadata intact; the cache can be rebuilt. |
| Explicit memory | Ask the assistant to remember a harmless preference. In **Settings → Memory**, inspect its `Global`, `Project · …`, or `Session · …` scope and provenance. Use **Edit**, then **Forget** and type `FORGET`. Inspect the source conversation afterward. | The edited fact is the one recalled in future applicable requests. Forget is deletion: forgetting permanently scrubs the originating conversation turn and derived summaries so the memory cannot resurface. Confirmed global, active-session, and active-project memories can be injected within the configured memory cap. |
| Reviewed suggestions | In **Settings → Memory**, confirm **Suggest memories from conversations** is on (the default, opt-out) and complete a test conversation, then review the candidate. Turn it off, complete a separate test conversation, and confirm no candidate is produced. Try **Correct**, **Reject**, and confirmation. | Suggestions are on by default but remain pending until explicitly confirmed; rejected suggestions do not become durable memories. No candidate is used while the setting is off. |
| Skills | Open **Skill storage**, inspect discovered skills and requested access, then use an available local skill. Try an unavailable online source while offline and a local skill without update metadata. | Catalog metadata reflects the installed skill files. Failed/unavailable online actions are explained, and the installed local skill remains usable. No unverified catalog entry is presented as installed. |
| Scheduled tasks | In chat, request a near-future reminder or a harmless read-only task. Inspect scheduled tasks in the **Scheduled Tasks** library view; pause/resume/cancel it, then restart across a due time. | The saved schedule/timezone and latest run result are visible. A reminder or task runs at most as scheduled, cancellation is durable, and notification status reports submission/limitations truthfully. No undeclared write is silently approved. |
| Settings and global hotkey | In **Settings → Shortcuts**, change **Show or hide Pivon** and check the saved shortcut. In **Settings → General** on Windows, test **Start at sign-in** and **Start hidden in the tray** in the disposable profile. Save, test a conflicting binding, then revert. | Save errors keep the dialog open and preserve the draft. A conflicting hotkey leaves the active binding accurate and supports retry. Autostart registration and minimized behavior match the saved setting; no second app instance or stale app-owned entry remains after disable/uninstall. |
| Delete and cache boundaries | On fixture data, use **Forget** for one saved memory, **Clear the vector cache**, **Reset ranking scores**, and **Delete all conversations** separately. Type the requested confirmation word only for the intended operation. | Each operation affects only its stated data class. A conversation wipe is distinct from forgetting a saved memory; vector cache deletion does not delete source files. Storage counts refresh, or an explicit error says they are unavailable. |
| Sleep and wake | With the real server loaded, use the title-bar sleep control and the controls in **Resources and sleep**. Repeat with other GPU activity, then change the selected model and wake again. | The managed server lifecycle state and process exit are observed. Wake restores a usable inference process or reports the actual failure. No unrelated process is terminated. A shutdown-duration value is elapsed server shutdown time; it does not establish when every GPU allocation becomes reusable. |
| Resize and accessibility | Use the overlay, Docked view, and **Settings** at narrow and wide window sizes, including a 360-pixel-wide layout. Repeat at the Windows display scaling used on the target machine, including larger text. Navigate using keyboard only and inspect long messages, errors, lists, and empty/unavailable states. | Primary controls remain reachable and readable; no clipped buttons, inert controls, stuck spinners, dummy results, or misleading unavailable-as-zero telemetry. Record the exact size/scale for any layout issue. |
| Longer use and quit | Use the candidate for a normal-length session with repeated chat, tools, indexing/search, summaries, settings saves, and one scheduled task. Quit while idle and while a task or response is active. | No accumulating stuck work, unexplained resource growth, session crossover, orphaned managed inference/embedding child, or false cancellation result appears. |

## Open native checks (boxes stay unchecked until observed on the target machine)

- [ ] **Settings approval with unsaved edit:** start a turn needing approval, open Settings, edit without saving, resolve the approval from Settings — the unsaved value, session, and displayed (session, request) pair survive and only that pair is decided.
- [ ] **Concurrent sessions A/B approvals:** run two sessions needing approval; confirm the displayed pair (oldest stream first) is the one decided, a replaced/stale click is refused, and arrival opens/navigates only on the floating island, never from Settings/Docked.
- [ ] In Settings edit the system prompt without saving, open the quit dialog, choose **Keep running**, then reopen Pivon. Verify the unsaved draft and active session survive. Cancel and reopen Settings to confirm the persisted prompt is unchanged.
- [ ] In Settings → Experimental, enable selective verification, save and reopen. Verify an explicit setting survives and a fresh profile starts with it disabled.
- [ ] **Rejected drafts:** keep the app running, send a draft that fails before persistence (and repeat with an authoritative early rejection) — draft text, attachment chips and file references are restored with pins intact; after UserMessageRecorded only are they consumed.
- [ ] **Repeated hide/reopen:** hide and reopen the floating surface repeatedly, counting observer/window callbacks each cycle — no duplicate, stuck, or leaked callbacks accumulate.
- [ ] **Second-display drag + disconnect:** drag the island to a second display, then disconnect that display mid-rest/drag — it returns contained on a visible screen edge and remains operable.
- [ ] **macOS inactive-app focus:** with another app active, trigger summon/approval paths — the island rests/opens without deadlock and a window is made key only while macOS reports Pivon active.
- [ ] **Windows unconfined-shell warning:** on Windows, request a shell_exec — the approval preview shows the explicit unconfined-on-Windows (no OS sandbox) warning before approval, and offline unconfined execution stays blocked.
- [ ] **Owned-child shutdown:** quit (and toggle offline/sleep) with managed llama-server/SearXNG running — only owned children stop, no foreign listener is adopted or stopped, and no orphan remains.
- [ ] **Crash-recovery banner after interrupted batch:** interrupt a multi-file batch (crash after a step), restart — the startup banner reports completed/unexecuted steps, an external edit to a moved file is preserved, and undo reverts only unchanged steps committed as applied. An interrupted or failed destination remains untouched even when its bytes match the source.
- [ ] **Delete message label:** open a provenance/history Forget confirmation — the destructive button reads “Delete message” and forgetting still scrubs the turn, paired tool rows, summaries and indexes (never resurfacing after rebuild).

### Carried open from the archived improvement plan

Extracted from [the archived improvement plan](archive/implemented/IMPROVEMENT_PLAN.md) so its open items are not lost; boxes remain open until observed.

- [ ] **Timed human denominator:** replace estimated hand timings with measured manual runs of the same 10 chores before any faster-than-by-hand claim.
- [ ] **Shipped-path engine benchmarks (M2):** cold/warm/wake time-to-verified-completion, TTFT, requests vs tool calls, and cache reuse on the real app path for llama.cpp b12387 vs oMLX — at equal-or-better correctness.
- [ ] **Unseen chore variations:** run held-out variations (not the development fixtures) as the release-acceptance gate.
- [ ] **4 GB VRAM floor:** physical Windows/NVIDIA 4 GB verification gates any 4 GB support claim.
- [ ] **Live GUI leftovers:** attachment chips with a compatible multimodal model; MiniLM install row end-to-end from Settings; sleep/wake under macOS memory pressure.
- Deferred in that plan (do not build without the stated measured bottleneck/unblock condition): hot-swappable LoRAs, speculative decoding/new model families, held harness tricks, mode-specific sampling presets/honesty line, multimodal evals, and further platform/CUDA calibration.

### Carried open from the archived dreaming plan

Extracted from [the archived dreaming plan](archive/implemented/DREAMING_PLAN.md) section 6. Current Dreamer is deterministic-only (no LLM judge); these remain open.

- [ ] **Idle pre-compaction:** trigger background summarisation before 75% of budget during awake-idle so interactive turns do not stall on compaction.
- [ ] **Superseded-memory diff card:** show an old-to-new update card in Memory review (linkage/UI still open; no LLM reconciliation is shipped).
- [ ] **Dream observability:** surface DreamCycleCompleted counters in diagnostics/island without interrupting focus.
- [ ] **Live workday trace:** over a real workday, confirm idle dreaming never delays auto-sleep, never wakes a sleeping engine, and reaches 0% CPU/GPU once caught up.

## Performance observations

Collect timings only after the functional checks pass, on the target hardware. Keep cold launch separate from warm reloads. For each run, record model-load request and ready times, first-token latency, generation speed, active/peak GPU allocation, CPU/RAM over a stated idle interval, sleep request time, managed process exit time, observed reusable VRAM time, and wake-to-ready/first-token time. State how each value was observed and the sampling interval.

The sleep duration returned by the app measures the managed server shutdown path. GPU allocation can become reusable later, and coarse periodic GPU sampling cannot establish sub-10ms VRAM recovery. Never report an unavailable VRAM reading as zero. Compare at least 20 warm cycles and report cold starts separately with median, range, and p95 where meaningful. A gaming impact claim also needs a repeatable game benchmark comparing the assistant absent, idle, active, and asleep under recorded settings. Stop a run if actual resource use exceeds the configured budget or affects other applications.

These observations determine which hardware and performance claims are supported. Passing automated tests or building the Windows executable does not substitute for them.

## Failure report

```text
Product version / package SHA-256 / source commit:
Windows version/build, display resolution/scale:
GPU/driver, model filename/hash/quantization, llama-server build:
Context and relevant settings; offline state:
Checklist row and exact steps:
Expected result / actual result:
Always or intermittent; number of attempts:
Visible error and sanitized diagnostic excerpt:
Telemetry available or unavailable; observation method and interval:
```

Share only sanitized excerpts and screenshots from the disposable profile. Do not attach private conversations, credentials, full databases, or captured runtime dumps.
