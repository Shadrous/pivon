# Durable scheduling

Paths are under `rust/crates/`. Depends on repairs and context ownership. Each card covers one contract; use private stores, injected clock and OS seams.

## S01

Retain the reviewer's B1-1 correction: daily schedules use the same DST evaluator as equivalent cron, covered by a permanent failing-before/passing-after regression.

**Real schedule parsing.** IDs: JOB-1. Start: `tools/src/schedule.rs::compute_next_run_at`, config/task DTO validation.

Use a maintained parser for the promised five-field cron syntax; verify its official semantics before adding/reusing a dependency. If its internal format has seconds, adapt explicitly instead of silently changing user syntax. Reject invalid expressions, nonpositive intervals, overflow and invalid/past one-shot input before persistence. Persist the schedule timezone, defaulting to the user's local zone at creation; evaluate consistently after system timezone changes. DST decision: nonexistent local occurrences are skipped and repeated wall-clock occurrences run once. After downtime run at most one catch-up, then advance to a future occurrence. No unsupported-to-one-hour fallback.

Acceptance: `*/5`, weekday/month restrictions, invalid fields, DST spring/fall, timezone change, zero interval, overflow and missed-run cases with an injected clock. Show next occurrence from the Rust result. Run tools and affected scheduler/API tests. No real OS schedules are created.

## S02

Correction scope: FINDINGS B1-2. Fence stale occurrence/revision and pause/delete transitions at effect admission, preserve cancelled run history, define bounded retention and migrate old task policies truthfully. Tests must reach scheduler barriers and reopen SQLite; a successful claim helper alone is insufficient. Agree cancellation/status/transcript contracts with S03 before integration.

Carry-forward acceptance from C04/C05: initializing a second scheduler must not reclaim a live run; persisted owner/attempt identity must distinguish processes. Reclaim only with evidence of owner death. Record uncertain external effects as needs-review, and test actual child/effect termination rather than executor-future drop. Use repeated task types with distinct run IDs in status/result mapping.

**Durable run claims and results.** IDs: JOB-3, DATA-2. Start: `daemon/src/scheduler.rs::evaluate_due_tasks`, `memory/src/metadata.rs` task schema.

Add durable run identity, scheduled occurrence, claimed/started/finished times, status, result/transcript reference and error independently of recurrence fields. Claim each occurrence atomically so two scheduler owners cannot execute it twice. Migrate existing tasks without dropping them. An interrupted non-idempotent command becomes needs-review on restart, never automatically replayed as though nothing happened. Define run_count as started attempts and apply max_runs consistently; distinguish claim failure from a started failed attempt. Bound large results and retention explicitly without silently losing the latest outcome.

Acceptance: independent schedulers competing for one occurrence, restart before/after claim, uncertain command, recurrence/max_runs and result reopen. Use a counting executor and temporary DB. Run memory/daemon/tools suites. Schema changes require migration and failure/rollback coverage.

## S03

B1D-1/2 completed (2026-09-23): independent-owner cancellation uses durable run-scoped intent, the owning scheduler observes active-child cleanup, and terminal result/replacement fencing survives reopen. The three daemon fixtures mutating the process-global lifecycle registry share a narrow async guard. The private two-owner child regression failed before/passed after; ordinary parallel daemon and workspace tests pass. The accepted real-engine policy, typed shell exit, same-owner cancellation and durable transcript/result work remain in place. See the sole plan ledger for current evidence.

Current correction: FINDINGS B1C-1/2/3. Retain the common shell containment, task transcripts and configured MCP. Enforce task policy on every real engine tool dispatch, preserve typed nonzero command outcomes and route Cancel to the active run with observed cleanup. Acceptance uses the actual engine/scheduler/API paths with injected external I/O; remove the alternate `run_test_agent_transport` orchestration. Required failures: read-only external tool under bounded-local policy; exit code 7; cancellation after a private child has started. Persist/reopen outcomes. Coordinate shared engine/tool result interfaces with the coordinator.

Correction scope: FINDINGS B1-3. Preserve approved command bytes; route scheduled commands through owned bounded cancellation; use task-owned persisted sessions/configured tools and durable needs-attention/uncertainty. Restore only the prior valid lifecycle state and expose cleanup errors. Inject only external boundaries so tests actually execute this production path.

Carry-forward acceptance: scheduled inference and summary requests must use the same policy-aware transport as foreground chat, including redirects and revocation during headers/body waits. A new call site must not rebuild only part of that contract. Request validity includes retained current instructions and complete tool groups, not just a token total below the limit.

**Bounded scheduled permissions and runtime ownership.** IDs: JOB-2/3, NET-1/2. Start: `daemon/src/scheduler.rs::execute_agent_prompt`, system-command route, common factory, task creation API/UI.

Remove the unconditional true approval callback. Persist the exact permission policy with each task. Default agent tasks can use bounded approved local reads; undeclared mutation/external execution becomes needs-approval/attention, not an unattended blocking prompt or automatic permission. Explicitly scheduling a system command authorizes that stored command and schedule only; generated commands need separate permission. Apply current offline policy even to exact commands. Use common configured tools/MCP and a task-owned session; persist useful results. Restore prior lifecycle state only if still valid and no other leases require the model. Surface wake, persistence and cleanup failures.

Acceptance: denied mutation, policy revocation, approved exact command, generated shell rejection, configured MCP, isolated task transcript and overlapping foreground lease. No real mutating OS command runs in tests. Run workspace/bridge checks.

## S04

Current correction: FINDINGS B1C-4. Preserve notifier lifetime ownership and working widgets. A child failing after initial try_wait must produce a failed durable submission result; add bounded async acknowledgement and explicit script failure semantics. Start Windows notifier work alongside S03 under exclusive windows.rs ownership; coordinator integrates scheduler caller changes after S03 releases scheduler.rs. Then verify the existing Cancel control reaches S03 active-run cancellation and displays requested/terminal/uncertain states truthfully. No real desktop notification in automated tests.

Correction scope: FINDINGS B1-4. Observe notifier submission failure after process startup, fix saved-zone versus displayed-clock mismatch, and provide pending/error/retry state for real controls. Test the real notifier wrapper with an injected child boundary and actual widget actions, not a forced return at the top of the function.

**Honest reminder delivery and task controls.** IDs: JOB-4 and task UI. Start: `daemon/src/windows.rs::show_tray_notification`, scheduler notification result, API task DTOs, Flutter task views.

Use a Windows notifier with an owned lifetime long enough for delivery and a fallible submission result. Avoid command interpolation into PowerShell. Report submitted/failed unless actual display acknowledgment exists; spawning a process is not proof the user saw a reminder. Show durable task/run status, next occurrence/timezone, result/error and needs-attention reason. Wire pause/resume/cancel and permitted approval changes to Rust, with operation progress/failure and repeat-click protection. Controls must affect real persisted tasks.

Acceptance: injected notifier failure/success/lifetime disposal; widget tests verify actions and status from DTOs, not canned demo entries. Reopening task history preserves results. Run daemon/API and task widget tests. Real notification visibility is reserved for the user's final acceptance pass.
