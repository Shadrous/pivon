# Desktop behavior and polish

Keep the existing dark visual language. Finish current workflows; do not redesign the whole product. Flutter owns presentation and OS event delivery, while Rust owns business state, persistence, tool execution and policy. Test fixtures must never be a production data source.

## U01

**Real global summon.** IDs: KEY-1/2. Start: `flutter/windows/runner`, `flutter/lib/data/services/hotkey_service.dart`, window service, `main.dart` key handling and persisted config.

Use a narrow native Windows registration/event channel for RegisterHotKey/WM_HOTKEY, verifying official Windows semantics. Parse the saved supported combination, register on normal/minimized startup, restore/show the overlay and request focus when triggered, unregister on exit. Default summon is global; dock remains app-local with the configured supported binding. Rebinding is transactional: activate replacement before claiming success, or restore the old binding and report conflict. Expose saved versus active binding. Remove the unused/hardcoded second matcher and obsolete service if replaced. Do not duplicate configuration persistence in the runner.

Acceptance: parser, modifier/key validity, failed registration/rollback, channel delivery and cleanup tests; Windows build succeeds. Real focus from another app, conflicts and fullscreen behavior remain manual acceptance. P03 handles duplicate-launch/startup ownership.

## U02

**Settings describe and control the active app.** IDs: KEY-2, REV-8, DOC-1. Start: `flutter/lib/ui/features/settings/views/settings_dialog.dart`, settings repository/config model, Rust config/status DTOs.

Audit each visible setting against its Rust consumer and R09's apply semantics. Display active values, pending restart/idle changes and actual save errors. Keep edited form state on failure; prevent duplicate submissions and stale asynchronous status overwrites. Controls for unavailable capabilities must explain why and offer a real recovery action; remove controls only when their obsolete capability has a replacement or explicit unsupported state. Do not persist success locally after Rust rejects the change. Keep thinking/prompt/context, daemon, offline and hotkey states consistent across quick controls and Settings.

Acceptance: saved/active divergence, failed save/retry, external config refresh, unavailable telemetry and quick-control synchronization widget/repository tests. Run Dart analysis and bridge boundary check. No backend validation, search, storage or model logic may be added to Dart.

## U03

**Polished chat and session interaction.** IDs: DATA-6 and UI completion. Start: Flutter overlay views/widgets, chat repository, stream subscription and session selector.

Finish input/working/docked states using the existing design. Preserve drafts on busy/error, make cancel and approval actions unambiguous, show partial/cancelled/failed results, and keep reasoning collapsible without chunk/tag leakage. Session selection, rename/branch/delete and history loading must show actual persisted state. Resolve focus, keyboard navigation, long-content scrolling, selectable/copyable output and tool trace expansion. Show purposeful empty/loading/error states instead of demo conversations or inert controls. Keep animations bounded and avoid layout work per token beyond existing throttling.

Acceptance: representative widget tests at narrow/normal/wide desktop widths and enlarged text; no overflow, inaccessible primary control or stuck loading state. Exercise keyboard traversal, stream finish/error/cancel and session switch. Run Flutter tests and analyze. Avoid pixel-golden churn unless it protects a concrete visual defect.

## U04

**Polished knowledge, skills and task views.** IDs: RAG-2/3, JOB-3/4, SKILL-2/4. Start: Flutter knowledge indexing/search, skills store, scheduled task/history views and DTO repositories.

Complete progress, partial failure, unavailable setup, empty list and retry states for real operations. Users can identify failed files, rebuild-required indexes, missing embedding backend, unavailable skill source and task needs-attention without reading implementation jargon. Long lists/details remain scrollable; actions are keyboard reachable and repeated clicks do not launch duplicate operations. Link errors to the actual relevant setting or action. Preserve useful content when a refresh fails. No fake progress percentages, dummy entries, forced completed state or buttons wired only to a snackbar.

Acceptance: DTO-driven widget tests for each operation's success/partial/failure and repeat-click behavior, responsive layouts, keyboard access and empty state. Run affected Flutter suites and analysis. Underlying feature changes outside these contracts become a separate task before this card is Done.
