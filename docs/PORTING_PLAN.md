# Cross-platform porting plan: macOS and Linux (Flatpak)

Status: **P1 done** (start-marker fix, CI matrix; all tests pass on Windows, Linux and macOS; non-Windows clippy cleanup is P2). Packaging cards deferred; see Priority note below. Written 2026-11-13 from a read-only survey of `master` at `a540c2e`. Development now continues on `master` from a macOS (Apple Silicon M1, 16 GB) machine. Windows stays a supported target; nothing here removes or degrades it.

## Goal

One codebase, three platform builds:

| Target | Package | Inference runtime | Search runtime |
|---|---|---|---|
| Windows x64 (existing) | portable bundle + MSIX | `llama-server.exe`, CUDA build | `Shadrous/searxng-windows` at the pinned commit |
| macOS arm64 (new, first) | `.app` in a `.dmg` | `llama-server`, Metal build | upstream `searxng/searxng`, pinned |
| Linux x86_64/aarch64 (new) | Flatpak | `llama-server`, Vulkan build (CPU fallback) | upstream `searxng/searxng`, pinned |

The Rust core, the Flutter UI, the bridge, settings, storage formats and backup format stay shared. Only the platform layer, the bundled runtimes, the native window shell and packaging differ.

## Survey findings (what is Windows-only today)

Numbers are from `master` at `a540c2e`; re-measure before starting.

### Rust (`rust/crates/*`)

- **102 `cfg(windows)` gates in 18 files.** Heaviest: `tools/src/shell.rs` (41), `core/src/process.rs` (22), `core/src/windows.rs` (10), `core/src/searxng.rs` (4), `memory/src/metadata/explicit_memory.rs` (3), `daemon/src/scheduler.rs` (3), `memory/src/vector_store.rs` (2), `memory/src/metadata/restore.rs` (2).
- **Only 13 `cfg(unix)`/`cfg(target_os = "macos")` gates.** Some Unix branches already exist (`process.rs`, `native_diagnostics.rs`, `memory/src/metadata.rs`, `api/src/bridge.rs` opens URLs with `open`/`xdg-open`). Several `cfg(not(any(windows, unix)))` fallbacks exist; check each is a real implementation, not a stub, before relying on it.
- **60 `.exe` string literals, about 15 outside test code.** Production ones: `core/src/windows.rs`, `core/src/process.rs`, `core/src/searxng.rs`, `core/src/config.rs`, `api/src/bridge.rs` (`rundll32.exe`). The rest are test fixtures that should use a platform-neutral helper.
- **Windows-only crates:** `winreg` (`core`, used by `config.rs` and `windows.rs` for autostart and machine settings) and `windows-sys` (`memory`, `Win32_Storage_FileSystem`).
- **Process ownership** (`process.rs`, `shell.rs`): Windows job objects, `CREATE_NO_WINDOW`, PID-to-path/command-line identity checks, listening-PID parsing, Windows command-line splitting. AGENTS.md's ownership rules (one owner per managed child, never adopt or stop a foreign listener, observed cleanup) apply unchanged on every platform.
- **GPU telemetry:** NVML (`nvml_wrapper`) in `core/src/hardware.rs`, `daemon/src/resource.rs` (behind the `nvml` feature), `core/src/config.rs`, `core/src/context/budget.rs`, `core/src/native_diagnostics.rs`, `core/src/main.rs`.
- **Autostart:** `core/src/windows.rs` writes the `HKCU\...\Run` registry key.

### Flutter (`flutter/`)

- Only a `windows/` platform folder exists (Win32 runner, `instance_coordinator`, `build_rust_bridge.cmake`).
- `lib/data/services/window_service.dart` uses the `pivon/window_control` method channel. The Win32 runner implements: `show`, `hide`, `minimize`, `maximize`, `isMaximized`, `startDrag`, `forceClose`, `forceExit`, `requestQuit`, `latchWindow` (docked/left/right/center), `registerGlobalHotkey`/`unregisterGlobalHotkey` (`globalSummon`), tray `Show`/`Quit`, single-instance `SUPERSEDED`.
- Dart dependencies (`flutter_markdown`, `path`, `flutter_rust_bridge` 2.13.0, `file_selector`) are all cross-platform.

### Scripts and packaging (`scripts/`, `windows/packaging/`)

- All build, packaging and diagnostic scripts are PowerShell: `build_release.ps1`, `package_msix.ps1`, `prepare_searxng_runtime.ps1`, `test_flutter.ps1`, `install_service.ps1`, `startup_contract.ps1` and others.
- `scripts/searxng_runtime.lock.json` pins one SearXNG commit and CPython 3.14.4 for the Windows relocatable runtime.

## macOS baseline (measured 2026-11-13, M1, macOS 15.8.3, Rust 1.100)

**Build:** `cargo check --workspace --all-targets --locked` passes on macOS once the bridge is generated (`flutter_rust_bridge_codegen generate` from the repo root; `rust/crates/api/src/frb_generated.rs` is gitignored). Warnings only: unused imports in `tools/src/shell.rs`, dead Windows-only helpers in `core/src/windows.rs` and `daemon/src/windows.rs`, unused dependencies `async-stream` (core), `rmcp` (mcp-client), `dirs` (memory).

**Tests** (`cargo test -p <crate> --locked --no-fail-fast`, run per crate):

| Crate | Result |
|---|---|
| api | 84 passed |
| core (lib) | 143 passed, **13 failed**, 1 ignored |
| core (CLI) | 10 passed |
| memory | 132 passed, **8 failed** |
| tools | 66 passed |
| mcp-client | 10 passed |
| daemon | **9 failed, 4 hang indefinitely** (`runtime_admission_covers_scheduler_writes_until_terminal_result`, `scheduled_exit_seven_is_durable_failure_after_reopen`, `scheduler_stop_cancels_an_admitted_system_command_with_observed_cleanup`, `test_task_scheduler_system_command_and_recurrence`); run was stopped |

**Root cause of nearly all failures:** `memory/src/metadata.rs` `process_start_marker` under `#[cfg(unix)]` reads `/proc/<pid>/stat`. `/proc` exists on Linux only, so on macOS every claim/ownership check returns "unable to establish the current process identity". This covers the 8 memory failures, the 12 `core::context::summarizer` claim failures and the daemon scheduler failures. The remaining core failure, `windows::tests::foreign_run_value_survives_enable_and_disable`, is a Windows-registry test that should be `cfg(windows)`. Fix the start marker first (macOS: `proc_pidinfo(PROC_PIDTBSDINFO)` start time, or `sysctl KERN_PROC_PID` `p_starttime`), then re-run. Treat the hanging daemon tests separately if they still hang: they spawn system commands and wait on observed cleanup, which depends on the Unix process-group work in P2.

### Re-measure after the start-marker fix (2026-11-13, same machine)

Fix: `memory/src/metadata.rs` `process_start_marker` is now split by OS. Linux/Android keep the `/proc/<pid>/stat` read; macOS uses `proc_pidinfo(PROC_PIDTBSDINFO)` (`libc`, macOS-only dependency) and returns start time in microseconds since the epoch. `ESRCH` and PIDs outside `pid_t` range report Absent; other errors stay Unknown so live claims are preserved. Windows code is unchanged. New test `process_start_marker_identifies_live_and_exited_processes` covers self, a reaped child and the owner-state mapping. `core/src/windows.rs` `foreign_run_value_survives_enable_and_disable` is now `cfg(windows)` (it relies on Windows `C:\` path parsing; logic under test is Windows-only).

| Crate | Before | After |
|---|---|---|
| api | 84 passed | 84 passed |
| core (lib) | 143 passed, 13 failed, 1 ignored | 155 passed, 0 failed, 1 ignored |
| core (CLI) | 10 passed | 10 passed |
| memory | 132 passed, 8 failed | 140 passed, **1 flaky** (see below) |
| tools | 66 passed | 66 passed |
| mcp-client | 10 passed | 10 passed |
| daemon | 9 failed, 4 hang | 24 + 1 passed, no hangs, no leftover test binaries |

Remaining open items, not caused by the start marker:

- **Flaky:** `memory::retriever::tests::r06_private_subprocess_harness_preserves_shared_root_updates` fails about 2 in 3 runs on macOS with `database is locked` from `MetadataStore::init_schema` when two processes create the same new database at once (likely the `PRAGMA journal_mode = WAL` switch, which can return busy without invoking the busy handler). The code path is shared with Windows; fix with Windows evidence.
- **Clippy `-D warnings` fails on macOS** before reaching the changed code: `unused_mut` in `memory/src/metadata/explicit_memory.rs`, `metadata/restore.rs`, `retriever.rs` (mutated only in `cfg(windows)` branches), plus the warnings listed above. Belongs to the P2 platform-module cleanup.
- The daemon "observed cleanup" tests now pass on macOS, but this is not evidence of Unix process-group ownership; that remains P2.
- Not yet verified on Windows: the only Windows-visible changes are the `cfg(windows)` test gate (still runs on Windows) and the new test, which also runs there.

**Always run tests with a timeout on macOS** until P2 lands (e.g. `perl -e 'alarm 300; exec @ARGV' cargo test ...`, and kill leftover `pivon_daemon-*` test binaries afterwards); a full `cargo test --workspace` run hung for hours on the daemon tests.

**Tooling note:** Flutter crashes with `FormatException: Unexpected extension byte` when the shell locale is `C` (no `LANG`). Use a UTF-8 locale, e.g. `export LANG=en_US.UTF-8`. `flutter pub get` and the codegen also rewrite `flutter/pubspec.lock` and add analyzer excludes to `flutter/analysis_options.yaml`; review those diffs before committing.

## Design decisions

1. **A `platform` module per crate that needs one**, with `windows.rs` and `unix.rs` (plus `macos.rs`/`linux.rs` only where they differ). Call sites use a platform-neutral API. No `cfg` gates scattered through business logic.
2. **Executable names come from one helper** (`exe_name("llama-server")` returns `llama-server.exe` on Windows and `llama-server` elsewhere). Tests use the same helper.
3. **Process ownership on Unix:** spawn managed children in their own process group (`setsid`/`process_group(0)`), stop them with SIGTERM to the group, then SIGKILL after a bounded wait, and reap. Identify adopted PIDs by executable path and arguments using `/proc` on Linux and `proc_pidpath`/`sysctl KERN_PROCARGS2` on macOS. Never treat `cfg(unix)` as "has `/proc`": existing `/proc` reads must move to a `linux` branch with a separate macOS implementation (see the baseline section). Find listeners with `lsof`/`/proc/net/tcp`, or better, avoid adoption by using owned children only. Keep the "never stop a foreign listener" rule.
4. **Shell tool:** `zsh -lc` on macOS and `bash -lc` on Linux in place of PowerShell. Cancellation kills the process group. The tool description shown to the model names the actual shell.
5. **Memory telemetry, not VRAM, on macOS.** Apple Silicon has unified memory. Report the system memory pressure and the `llama-server` process footprint (`task_info`/`proc_pid_rusage`), and rename the user-facing budget to "inference memory budget" on macOS. Linux: NVML when an NVIDIA GPU exists, otherwise report unavailable (AMD/Intel sysfs readings can come later). AGENTS.md's rule holds: missing readings are unavailable, never zero.
6. **Autostart:** macOS LaunchAgent plist in `~/Library/LaunchAgents` (or `SMAppService` from the app). Linux XDG autostart `.desktop` file; inside Flatpak use the Background portal.
7. **Machine settings read from the registry** (`config.rs`): replace with per-platform equivalents or drop when they were only Windows hints.
8. **SearXNG per platform:** extend `searxng_runtime.lock.json` to one entry per platform (`source.repository`, `source.commit`, Python version, inventory hash). Windows keeps `searxng-windows`; macOS and Linux pin upstream `searxng/searxng`. Bundle a relocatable CPython on macOS (python-build-standalone). Flatpak uses the runtime's Python or a bundled one.
9. **llama.cpp per platform:** pin one llama.cpp build number for all platforms, recorded in a lock file next to the SearXNG lock. macOS uses the official `macos-arm64` release asset (Metal). Linux uses the Vulkan asset, falling back to CPU. Default GPU layers and context remain configurable; re-derive the defaults for 16 GB unified memory on macOS rather than reusing the 6 GB VRAM target.
10. **Window shell:** implement the same `pivon/window_control` channel natively per platform, keeping the Dart side unchanged. macOS: Swift `MainFlutterWindow` + `NSStatusItem` tray + global hotkey via Carbon `RegisterEventHotKey` (needs no Accessibility permission for a plain hotkey; event taps would). Linux: GTK runner + `libayatana-appindicator` tray. On Wayland, use the GlobalShortcuts portal (`org.freedesktop.portal.GlobalShortcuts`); where unavailable, report the hotkey as unsupported and keep tray/launcher summon working.
11. **Build tooling:** add a Rust `xtask` crate (`cargo xtask build|test|package|prepare-runtimes`) as the cross-platform entry point. Keep the PowerShell scripts for Windows-only packaging (MSIX, service install) and call them from `xtask` on Windows.

## UI replacement: GPUI

Decided 2026-11-13, **landed 2026-11-14** on `port` (uncommitted at the time of writing).

- Flutter, the flutter_rust_bridge layer, `api/src/bridge.rs`, the generated bindings and the bridge scripts (`test_flutter.ps1`, `check_bridge_boundary.ps1`, `test_startup_native.ps1`) are deleted. The UI is the GPUI 0.2 crate `rust/crates/app` (binary `pivon`), styled with the Latch design system (tokens in `app/src/theme.rs`).
- The app calls `pivon-api` directly. Logic the Dart code owned moved into Rust: `api/src/desktop.rs` (config merge, context choices and VRAM estimate, official setup links, app folders, typed embedding status, catalog skill install, scheduled-task state/labels) and `api/src/engine_setup.rs` (`needs_install`, `apply` for compatibility resolutions).
- Window shell (supersedes decision 10's method channel): one GPUI window per mode (input bar, working panel, dock, settings) because GPUI 0.2 cannot move/resize between modes; a hidden 1x1 anchor window keeps the app alive when all visible windows close; close hides to tray. Summon hotkey via `global-hotkey`, tray via `tray-icon` (Windows/macOS; none on Linux yet), single instance via a lock file in the config dir with a `summon.request` hand-off.
- Verification so far: macOS build, unit tests and a headless smoke run against an isolated profile. **Not yet verified:** visual review, Windows build/run (window kinds, tray, hotkey, embedded icon via `app/build.rs` + `winresource`), Linux, and the release scripts (now packaging only `pivon.exe` + `pivon-cli.exe`).
- **P5** and **P7** below are superseded: macOS already runs the GPUI app; Linux needs a tray (e.g. libayatana) and Wayland GlobalShortcuts. Packaging cards (P6, P8, P9) stay deferred.

## Work cards (in dependency order)

> **Priority (2026-11-13):** the app is a base system, not a release candidate. Development focus is SLM capability and output-quality work on the `port` branch. Port only what is needed to develop and test on macOS (P2, P3, P4, P5 as needed). **Packaging and release cards (P6, P8, P9) are deferred** until the product has features worth shipping. CI is a batch check (PRs to `master` or manual dispatch; Windows required, Linux informational), not a per-commit gate; macOS is tested locally.

Each card ends with its checks passing on macOS **and** the existing Windows checks still passing (run on a Windows machine or CI). Do not mark a card done on macOS evidence alone if it touched Windows code.

### P1: Baseline on macOS
- macOS baseline is recorded above. ✅ macOS `process_start_marker` fixed and re-measured (2026-11-13). ⏳ Flaky WAL init race and macOS clippy cleanup recorded above.
- Add a CI matrix (GitHub Actions: `windows-latest`, `macos-15`, `ubuntu-24.04`) running fmt, clippy `-D warnings` and tests. Windows must stay green from here on.
  - ⏳ Workflow written at `.github/workflows/ci.yml` (2026-11-13), not yet run on GitHub. Each runner (originally also installing Flutter and generating the bridge; removed 2026-11-14 with the GPUI replacement) runs fmt, clippy and `cargo test --workspace --no-fail-fast` with a 40-minute test bound. Windows is required; macOS and Linux use `continue-on-error`, and later steps still run after a clippy failure so test results are always reported. Expected first-run failures: macOS/Linux clippy (`unused_mut` above), macOS flaky r06 test. Linux has not been run anywhere yet.
  - First run on `port` (run 43446842153, 2026-11-13): fmt passed on all three. Tests: Windows 527 passed / 1 ignored, macOS 15 514 passed / 1 ignored (the flaky r06 test passed this time). Clippy failed everywhere; on Windows only `unneeded_wildcard_pattern` in `api/src/chat.rs` (new in Rust 1.100, now fixed). Linux: the hosted runner lost communication 46 minutes into `cargo test` and no log survived, so tests now run as one bounded step per crate.
- Done when: the failure list is recorded in this file and CI runs on Windows and Linux (Linux failures allowed at this stage). macOS is covered by local runs.
  - Run 43455796581: Windows fully green (fmt, clippy, all crate tests). Linux runner lost during daemon tests; suspected `/bin/kill` negative-PID handling, replaced by `kill(2)` in `ca7cbd1`.
  - Run 43465272355: confirmed. All crate tests pass on Windows, Linux and macOS 15; Windows clippy passes; Linux/macOS clippy fails only on the Windows-only leftovers (P2).

### P2: Platform layer for the Rust core
- Create the `platform` modules (decision 1). Move `process.rs`, `shell.rs`, `windows.rs` (autostart), `searxng.rs`, `config.rs` registry reads, and the `memory` file-system calls behind them.
- Add `exe_name` (decision 2) and convert production and test literals.
- Implement Unix process ownership (decision 3) and the Unix shell tool (decision 4).
- Done when: the workspace builds and all tests pass on macOS and Linux with no Windows test regressions; `rg 'cfg\(.*windows' rust` matches only inside `platform/` modules and Windows-specific tests.

### P3: Telemetry and resource budget
- Implement decision 5. Keep `nvml` as an optional feature, enabled by default only on Windows/Linux.
- Done when: setup and settings show correct memory readings on macOS, "unavailable" where appropriate, and no zero placeholders.

### P4: macOS runtimes
- Per-platform lock files (decisions 8, 9). Add `cargo xtask prepare-runtimes` that downloads and verifies (SHA-256) the pinned llama.cpp asset and builds the relocatable SearXNG runtime for the current platform.
- Fix the README build section to be per platform. Note: on Windows, the pinned commit `2664e50` lives only in `Shadrous/searxng-windows`.
- Done when: the CLI (`cargo run --manifest-path rust/Cargo.toml -p pivon-cli`) chats against a Metal `llama-server` and searches through the bundled SearXNG on macOS, with the managed children started and stopped cleanly.
- Progress (2026-11-21): **done on macOS arm64**. Added `scripts/llama_runtime.lock.json` (pinned `b12387` across `windows-x64`, `macos-arm64`, `linux-x64`, `linux-arm64`), extended `scripts/searxng_runtime.lock.json` with per-platform entries (`Shadrous/searxng-windows` `2664e50` on Windows; upstream `searxng/searxng` `c6ee3e9` + `python-build-standalone` CPython 3.14.10 + `scripts/searxng_runtime_requirements_unix.txt` on macOS/Linux), added `cargo xtask prepare-runtimes` (`rust/crates/xtask`), updated `core/src/searxng.rs` for Unix relocatable Python (`python/bin/python3` + `PYTHONPATH` + `PYTHONNOUSERSITE=1` + `process_group(0)`), and updated `README.md` with per-platform build instructions. Verified on macOS 15 (M1, 16 GB): `cargo xtask prepare-runtimes` verified `bin/llama-macos-arm64-b12387` and staged `rust/target/debug/bin/searxng`; `pivon-cli` chatted against Metal `llama-server` (`LFM3-1.7B-Q8_0.gguf`), started bundled SearXNG (`Ready`), executed live web searches, and stopped both managed children cleanly (no leftover listeners on 8080/8888). Windows and Linux runtime paths stay untested on their target OSes until CI/host runs.


### P5: Flutter macOS target (superseded by GPUI, see above)
- `flutter create --platforms=macos .` inside `flutter/`; wire the Rust library build (equivalent of `build_rust_bridge.cmake`) through a Cargokit/Xcode build phase.
- Implement the `window_control` channel, tray and hotkey natively (decision 10). Single-instance via `NSRunningApplication`/a lock file.
- Needs full Xcode (the 26.x release from developer.apple.com runs on macOS 15).
- Done when: the GUI runs on macOS with the same setup flow, overlay, tray, hotkey and clean quit as Windows.

### P6: macOS packaging (deferred)
- `cargo xtask package --target macos`: `.app` with `llama-server` and the SearXNG runtime under `Contents/Resources`, hardened runtime, `.dmg`. Code signing and notarization need an Apple Developer ID. Until then, ship ad-hoc signed builds for local use.
- Done when: a fresh user account can open the `.dmg`, run setup and chat.

### P7: Linux build (superseded by GPUI, see above)
- `flutter create --platforms=linux .`; GTK implementation of `window_control`, tray and the GlobalShortcuts portal (decision 10).
- Linux runtimes via `prepare-runtimes` (Vulkan llama.cpp, upstream SearXNG).
- Done when: the GUI runs on a mainstream distro under X11 and Wayland outside Flatpak.

### P8: Flatpak (deferred)
- `packaging/flatpak/` manifest on the `org.freedesktop.Platform` (or GNOME) runtime. Permissions: network (gated in-app by the existing offline policy), `--device=dri` for Vulkan, model folders through the file-chooser portal or a documented `--filesystem` path, background/autostart and global-shortcut portals.
- Bundled `llama-server` and SearXNG run as owned children inside the sandbox; no host-spawn.
- Done when: `flatpak-builder` produces an installable bundle that passes the P7 checks.

### P9: Windows parity confirmation (deferred)
- Run the full existing Windows release flow (`build_release.ps1`, MSIX) after the refactor; compare bundle contents and the startup contract with the last Windows release.
- Done when: the Windows bundle is functionally identical to before, apart from intended changes.

## Rules for agents doing this work

- AGENTS.md rules still apply in full: privacy-first defaults, managed-child ownership, offline policy shared across CLI/GUI/HTTP/MCP, honest telemetry, separate measurement of shutdown timing and memory release.
- Never claim a platform works from compilation alone. Record what was run, on which OS, with which result.
- Keep Windows behaviour stable: any change to a Windows code path needs Windows test evidence.
- Do not download model weights in automated steps; setup handles that with user consent.
