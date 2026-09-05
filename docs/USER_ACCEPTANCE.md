# User acceptance after independent confirmation

Status: **not run**. Implementation workers finish automated checks first. Complete the independent confirmation pass after P07, then perform these hands-on checks. P06 must replace generic control names below with the final exact UI labels and document actual supported setup. No user action is required during each implementation card.

Use a disposable profile and small nonprivate fixture files for destructive, crash and restore checks. Keep your actual data separate. Record app commit/package hash, Windows/GPU/driver, model/runtime version and model hash, relevant settings, pass/fail and the visible result. A missing dependency is a setup result, not a successful feature check.

| Check | Steps | Expected outcome |
|---|---|---|
| Clean first run | Unpack/install the candidate in a fresh location, start from a different working directory, initially leave optional dependencies absent. Configure inference through the app. | Actionable setup; no absolute developer paths; local chat works independently of optional search/RAG. |
| Chat and reasoning | Ask a simple question, use thinking levels, inspect reasoning, run a local file-search task, deny a write, cancel during approval and during generation. | Useful responses; no leaked tags or fabricated tool success; denial/cancel is honored; input recovers. |
| Session ownership | Start a long response, switch history, try another send, branch a prior message, restart and inspect both sessions/debug exports. | Busy/draft behavior is clear; no cross-session text, reasoning or tool results. |
| Offline | Connect optional MCP/search while online, turn internet off, retry tools and a scheduled external action; keep local chat/file reads available. | Forbidden app routes report blocked; optional services do not silently bypass the setting. This is not a claim that the app is an OS firewall. |
| Real semantic retrieval | Configure the real CPU embedding model; index two small folders, retrieve paraphrases, change/delete a fixture, rescan, restart, wipe/rebuild the cache. | Relevant real results, both folders preserved, truthful partial/rebuild states; source files survive cache deletion. |
| Memory | Explicitly remember a preference, start a new session/restart, update then forget it. Try separate project/session scopes. Enable candidate extraction and accept/reject suggestions. | Correct scoped reuse, visible provenance, review required for candidates, no stale forgotten preference after another turn/restart. |
| Skills | Install a known small skill with resources, inspect provenance, update it; try an unavailable source and a local entry without update metadata. | Complete content, truthful source/risk, failed update preserves old install, unavailable actions explained. |
| Tasks and reminders | Schedule a near-future permitted reminder/read-only task, inspect next occurrence/timezone, pause/resume/cancel, restart across a due time. | One expected run, durable result, visible notification or honest submission limitation, no automatic approval of undeclared writes. |
| Global hotkey | Summon while a browser/editor has focus and while minimized; change binding; try a conflict; quit/restart and launch a second copy. | Active binding shown accurately, focus restored, rollback on conflict, one app instance, no stale registration after quit. |
| Visual polish | Resize narrow/wide, use larger Windows text scaling, keyboard-only navigation, long messages/errors/lists, empty and unavailable states. | No clipped primary controls, stuck spinners, unreadable errors, dummy data or inert buttons. |
| Backup and upgrade | In the disposable profile, export/backup, install an updated candidate, restore through the documented supported route; try malformed input. | Data and scope preserved; invalid restore cannot partially replace the working profile. |
| Startup and quit | Opt into autostart, sign out/in, verify minimized behavior, turn autostart off, quit while idle and during work. | Exactly one startup mechanism, no orphan app-owned inference/embedding processes, truthful cancellation. |
| Sleep and wake | With the supported model and context, repeat sleep/wake, try external GPU pressure, wake failure and model change. | Correct process/state ownership, graceful unavailable telemetry, inference resumes; no unrelated process is terminated. |
| Longer use | Run repeated chat/tool/RAG turns, summaries and a task over a normal session. | No accumulating stuck work, unexplained growth, broken focus or intermittent session corruption. |

## Performance promises require separate measurements

P06 must provide the final supported diagnostic procedure before asking you to collect timings. Distinguish cold launch, warm reload, health-ready, first token, pressure detection, process exit and observed reusable VRAM. A coarse NVML polling interval cannot prove sub-10ms VRAM recovery. Record peak allocation against the 3.5 GB budget, CPU/RAM over a stated idle interval, and whether per-process GPU attribution is available. Never report unavailable as zero.

If you want to publish performance claims, use repeated measurements (for example 20 warm cycles and a separately counted cold set), median/range/p95 where meaningful, with hardware/settings recorded. A repeatable game benchmark can compare assistant absent/idle/active/asleep; otherwise gaming impact stays unverified. Stop a run if the resource budget is exceeded. These observations determine supported claims; they are not a prerequisite for workers to finish unrelated implementation tasks.

## Failure report

```text
Package/commit and model/settings:
Checklist row and exact steps:
Expected / actual result:
Reproducible always or intermittently:
Visible error or sanitized diagnostic excerpt:
```

Do not share full private conversations, credentials or captured runtime dumps. The implementation can be complete while release acceptance is still pending; record failures as concrete repair tasks before calling the product production-ready.
