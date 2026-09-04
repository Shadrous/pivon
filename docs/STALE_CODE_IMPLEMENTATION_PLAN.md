# Stale/Static Code Remediation Plan

## Historical implementation status — superseded for new work

This document records an earlier remediation slice on branch `codex/stale-code-remediation`. Its completion statements are historical, not a current acceptance result. The 2026-09-05 audit found additional production fallbacks, disconnected controls, lifecycle/storage risks, and two suite-level Rust failures that passed in isolation. Use [Current-status implementation plan](CURRENT_STATUS_IMPLEMENTATION_PLAN.md) as the authoritative execution checklist for new work. Do not repeat completed historical steps without confirming a remaining defect.

The tracked runtime debug dump at `rust/crates/api/data/logs/last_inference_dump.json` remains protected because it contains captured user prompts, local paths, and tool schemas; deletion remains a separate explicit data-cleanup decision.

## Objective

Remove stale, fabricated, test-only, and disconnected production paths while preserving the capabilities documented in `AGENTS.md`: local inference, Rust-owned context and tools, live VRAM/sleep telemetry, SearXNG-first search, skills, trust scoring, scheduling, exports, generated Flutter/Rust bindings, and the existing privacy/data-safety boundaries.

This plan is implementation-oriented. It does not authorize deleting user data, changing model/runtime assets, or changing public behavior without a replacement and regression test.

## Design decisions

1. **Rust remains the source of truth.** Flutter displays Rust-owned configuration, sessions, context statistics, hardware state, search results, skills, scheduling state, and diagnostics. Flutter will not become a second context manager or telemetry provider.
2. **Unavailable is not a measurement.** Hardware and runtime telemetry must report an explicit unavailable/loading/error state instead of target-rig numbers, zeros that imply a measurement, or `is_model_loaded=true` defaults.
3. **Claim 13 uses Rust-owned history.** The Flutter `history` argument is compatibility residue because callers do not provide custom context and the bridge ignores it. Remove it from the Flutter repository/service APIs rather than exposing client-owned history. Debug export will continue to support live, unpersisted data by sourcing an optional snapshot from a Rust-owned diagnostics/active-stream registry; Flutter will pass only the session identifier.
4. **Controls must have an effect.** A setting is either persisted and consumed by the owning Rust subsystem, or removed from the UI. No UI-only sliders, thresholds, or retry delays remain.
5. **Tests must be deterministic and isolated.** Production libraries will not expose mock state, and API tests will use in-memory stores/fakes rather than the configured user database or a live model server.

## Work phases

### Phase 0 — Baseline and contracts

- Create a branch for the remediation and record the current clean-worktree state.
- Convert the audit findings into a tracked checklist, retaining severity and source locations.
- Define DTO states for `loading`, `available`, and `unavailable` telemetry before removing fabricated defaults.
- Update `AGENTS.md` only when an implementation phase changes an architectural contract or milestone status; do not mark M10/M12/Post-M14 complete until the corresponding acceptance checks pass.

### Phase 1 — Live telemetry and status truth (P0)

Scope:

- `rust/crates/api/src/system.rs`
- `rust/crates/daemon/src/resource.rs`
- `flutter/lib/data/models/config_model.dart`
- `flutter/lib/data/models/hardware_model.dart`
- `flutter/lib/main.dart`
- `flutter/lib/ui/features/settings/views/settings_dialog.dart`

Actions:

- Replace `VramSnapshot::default_target_rig()` and the no-NVML 6144/2680 MB fallback with a typed unavailable result/status. Preserve real NVML polling, per-process subtraction, debounce, and sleep/wake behavior.
- Move `ResourceMonitor` mock fields, setters, and branches behind test-only compilation or a test injection abstraction.
- Replace Flutter telemetry defaults that describe a 6 GB/2680 MB system with loading/unavailable values. Do not use `is_model_loaded=true`, fabricated allocation, or fixed context statistics as initial state.
- Populate `context_tokens_used` and `is_summarizing` from the actual Rust context manager/system state.
- Make the settings VRAM view refresh through a cancellable periodic stream/timer while visible, retain manual refresh, and dispose the subscription correctly.
- Keep the hardware profile, safe context validation, live process accounting, sleep/wake controls, and storage telemetry functional.

Acceptance:

- NVML failure is visible as unavailable/error, never as a successful fabricated snapshot.
- A settings dialog left open reflects subsequent real polling results.
- Summarization and context usage shown in Flutter match Rust state.
- Sleep/wake and hardware-limit tests continue to pass.

### Phase 2 — Configuration and control wiring (P0)

Scope:

- `rust/crates/api/src/bridge.rs`
- `rust/crates/core/src/config.rs`
- `rust/crates/daemon/src/scheduler.rs`
- `rust/crates/api/src/system.rs`
- Flutter settings/repository/service models.

Actions:

- Consolidate defaults and ownership so Rust configuration is the canonical persisted configuration. Remove contradictory Dart-only defaults, or use them only as an explicit loading placeholder.
- Pass the persisted daemon configuration into `TaskScheduler::new` and apply `vramRetryDelayMinutes` to due-task retry behavior.
- Resolve `heavyLoadVramThresholdMb`: wire it through Rust resource-monitor/scheduler configuration, or remove the control if the subsystem does not support it.
- Resolve the trust-weight slider: persist and pass it to the actual `SearchGraphPipeline::execute` path, or remove it. Recommended implementation is to wire it through Rust config and search calls because trust-weighted ranking is an AGENTS.md capability.
- Add save/reload tests for every retained control.

Acceptance:

- Changing a retained setting changes the owning runtime behavior after save/reload.
- No Dart setting is silently dropped while constructing `BridgeConfig`.
- Scheduler tests prove the configured retry delay rather than `PiertanovaConfig::default()`.

### Phase 3 — Bridge/API convergence and claim 13 (P0)

Actions:

- Remove `history` from `ChatRepository.sendMessageStream` and `RustBridgeService.sendMessageStream`; update all callers and tests. The Rust context manager already assembles the authoritative session history.
- Remove ignored `messages`, `activeThought`, `messageCount`, and `estimatedTokens` compatibility parameters from Flutter APIs unless a concrete caller is identified. Context stats must come from the Rust DTO endpoint.
- Keep `export_debug_log_to_desktop`’s in-memory capability internal to Rust. Add a Rust-owned active-stream diagnostic snapshot containing unpersisted messages/thoughts/tool traces, with bounded lifetime and cleanup on completion/cancellation.
- Change the FRB endpoint to resolve the Rust snapshot and call the exporter with it; Flutter supplies only `sessionId`.
- If no active snapshot exists, export the persisted session faithfully and label the export scope; never claim that omitted data was included.
- Regenerate FRB bindings; do not edit generated files manually.

Acceptance:

- No Flutter `history` argument reaches production APIs.
- A debug export during an active stream includes Rust-owned unpersisted diagnostics when available; a completed session export remains correct.
- Bridge tests cover active-stream, completed-session, missing-session, cancellation, and failure cases.

### Phase 4 — Retire stale/fabricated production paths (P1)

- Remove the active DuckDuckGo HTML scraper fallback from `WebSearchTool`, remove the unused `DuckDuckGoHtmlProvider` and re-exports, and retain SearXNG primary plus DuckDuckGo API/Wikipedia secondary behavior.
- Replace the static online skills catalog and stale star counts with live repository metadata, or clearly restrict static entries to an explicit offline catalog with no fabricated freshness claims. Preserve skill discovery, manifest inspection, risk gating, and installation.
- Fix skill assessment so a SKILL.md-only result is not automatically `verified=true`, low-risk, and permission-free. Use unknown/unverified metadata until a manifest is actually parsed.
- Remove production completion text such as `Done.` and the special “Generation concluded successfully.” substitution. Represent empty/cancelled/failed completion as the corresponding state without fabricating assistant content.
- Move `MockMcpTransport` and `LlamaServerProcess::mock` out of normal library builds where possible, while retaining all test coverage.
- Replace the tracked runtime debug dump with an explicitly generated local artifact and add an ignore rule covering nested runtime logs. Deletion of the tracked dump requires a separate user-approved cleanup step because it contains captured prompts, paths, and tool schemas.
- Replace placeholder Windows company/copyright metadata with the actual product identity.

Acceptance:

- Search never performs HTML scraping after the supported providers fail.
- Skill security metadata is evidence-based.
- Empty model output cannot become a successful user-visible answer.
- Test-only helpers are unavailable from production builds.

### Phase 5 — Test isolation and regression coverage (P0/P1)

- Change API lifecycle/stream tests to use `MetadataStore::open_in_memory()` and injected fake engines/transports; preserve real integration coverage in a separately gated test.
- Add Rust tests for unavailable NVML, telemetry state transitions, scheduler configuration, trust-weight propagation, debug snapshots, and empty/cancelled streams.
- Add Flutter widget/service tests for loading/unavailable telemetry, periodic refresh/disposal, retained settings, and the simplified bridge signatures.
- Add a repository stale-path check for known removed identifiers and ignored runtime artifacts.
- Run formatting, Rust workspace tests, clippy with `-D warnings`, Dart analysis, Flutter tests, FRB generation/build validation, and the bridge-boundary script.

## Completion gate

The remediation is complete only when all retained AGENTS.md capabilities have an executable owner and regression test, all removed paths have no references, runtime telemetry is truthful under unavailable hardware, generated bindings are current, user data is untouched, and the worktree contains no accidental generated/runtime artifacts. The final change should update `AGENTS.md` metrics/contracts to match measured results and should be committed only after explicit authorization for the implementation commit.

## Recommended execution order

Implement and verify Phase 1, then Phase 2, then Phase 3, followed by Phase 4 and the final isolation sweep. This order prevents stale UI/API cleanup from hiding telemetry or configuration regressions and keeps claim 13 aligned with the Rust-owned architecture.
