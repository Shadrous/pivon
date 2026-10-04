# Release completion and handoff

Follow the index parallel batches: P03/P04 run in B2 desktop lanes alongside memory work. In B3, P01 and P02 tooling may run concurrently against an agreed artifact contract; final P02 bundle validation consumes accepted P01 artifacts, then P05 → P06 → P07 use the integrated result. These tasks prepare a release candidate; independent confirmation and user acceptance follow. Do not publish, sign with real credentials, install autostart or run real model benchmarks just to finish this plan.

## P01

**Reproducible bridge and architecture gate.** IDs: TEST-3, PKG-4, KEEP-1. Start: `flutter_rust_bridge.yaml`, Cargo/Dart manifests and locks, `scripts/test_flutter.ps1`, `scripts/check_bridge_boundary.ps1`.

Compare actual codegen/runtime versions and resolve the existing FRB mismatch with compatible pins using official documentation. Regenerate through the supported tool; never manually edit or commit ignored generated glue. Expand the boundary check across handwritten production Dart, excluding generated/test/vendor files. Detect duplicated inference/tools/network policy/storage/scheduler ownership while explicitly allowing presentation and narrow OS integration. Review matches rather than adding blanket exemptions. Inspect release feature/dependency selection so test helpers and `PIERTANOVA_TEST_DATA_DIR` or similar test bypasses cannot influence normal shipped builds. A `doc(hidden)` annotation is not a build gate.

Acceptance: generator warning gone, native bridge tests/build/analyze pass, representative forbidden boundary fixture fails the checker and allowed OS interaction passes. Verify release feature graph and relevant cfg paths. Full workspace gates.

## P02

**Truthful safe release bundle.** IDs: PKG-1/4. Start: `scripts/build_release.ps1`, `package_msix.ps1`, config template and Windows packaging metadata.

Validate resolved output/cleanup containment before any recursive operation, including absolute/traversing version/output inputs. Require the GUI/CLI/API DLL, selected runtime libraries and sanitized default configuration; skip-build modes validate existing artifacts too. Build from an allowlisted distribution template, excluding developer prompts, absolute user paths, credentials, runtime dumps and local MCP commands. Generate checksums only for actual packaged files. Missing models are explicit first-run prerequisites, not an apparently complete ready-to-chat bundle. Propagate build/copy/signing errors. Require actual publisher identity for distribution; distinguish unsigned/development signing without fabricated public trust.

Acceptance: fixture bundles test missing files, path attacks, skip-build validation, sanitization, hash verification and signing failure. Build the release artifacts when available; report real prerequisites. No real signing/installation required. Never remove protected runtime data to clean a package.

## P03

**Portable startup and single instance.** IDs: PKG-2/3. Start: `scripts/install_service.ps1`, uninstall script, `daemon/src/windows.rs`, CLI/GUI entrypoints and Windows runner.

Resolve executable from the portable root before any documented development fallback. Choose exactly one startup mechanism, default Run registration, and make install/uninstall idempotent and restricted to app-owned entries. Treat an optional logon task accurately, not as a Windows Service. Verify the chosen executable supports `--minimized`. Implement one instance per user/profile; a second GUI launch forwards summon or returns an explicit existing-instance result. Do not kill another process based on executable name. Configuration/data must resolve to writable locations even when an MSIX package directory is read-only or CWD differs.

Acceptance: fixture path selection, command quoting, idempotent injected registry/task operations, minimized argument routing, two-instance coordination and writable-root resolution. Windows build plus affected tests. The worker never changes real startup entries for default verification.

## P04

**Complete first-run setup.** IDs: PKG-1/3, RAG-2. Start: Rust dependency/status API, Flutter startup/settings and setup documentation.

Show separate readiness and actionable setup for inference runtime/model, CPU embedding model, optional SearXNG and optional MCP programs. Validate files/configuration with non-starting probes first; health checks do not prove unknown services are correct. Local chat can work while optional search/RAG is unavailable. Provide working path selection/retry and verified official setup links; no silent download or placeholder progress. Distinguish installed/configured/running/ready, respect offline mode, and allow correction after failed startup. CLI provides equivalent actionable errors. Explain resource budget and supported configurations without claiming measured performance.

Acceptance: clean configuration and each missing/misconfigured optional dependency produce coherent states; fixing a path refreshes status; optional failure does not break local-only functionality. Run API and startup widget tests, Windows build. Final real clean-install checks belong to the user.

## P05

**Production substitute and residue audit.** IDs: all original inventory, especially KEEP-1/2 and DOC-1. Start: handwritten production Rust/Dart, scripts/configs, actual release file list; exclude protected data and generated content from text search.

Search `mock|placeholder|todo|fixme|synthetic|fallback|verified|100%|sub.10|<1s|yourusername` and old fixed telemetry/success patterns. Trace every match to a current consumer and classify it: actual production behavior, truthful estimate/real fallback, isolated test fixture, historical evidence or defect. Remove production fake responses, pseudo-vectors, forced-success paths, dummy catalogs/results/progress, unimplemented controls, test environment bypasses and superseded bridge logic. Preserve useful isolated regression tests and real fallbacks. Absence of these words is not proof; inspect shipped dependency graph, default config and package contents. Turn newly found implementation defects into bounded ledger cards before proceeding.

Acceptance: every original ID has a disposition in INVENTORY.md with task/test references; no confirmed production substitute remains. Retained test helpers cannot be enabled by ordinary release config/environment. Full workspace/boundary/release inspection. Do not delete the protected runtime dump; ensure it is excluded from distribution.

## P06

**Current product documentation and user checklist.** IDs: DOC-1/2, GPU-5, PKG-4. Start: README, AGENTS current status, CLI banner/help, prompt/settings copy, packaging metadata, `docs/USER_ACCEPTANCE.md`.

Describe current Rust ownership, SQLite/TurboVec storage, local inference/storage with optional online operations, reviewed durable memory and supported setup. Verify actual remote before replacing clone placeholders. Remove active claims of universally measured zero VRAM/CPU or sub-10ms recovery/<1s wake; retain dated historical measurements only with their environment and limitations. Update obsolete model/version labels and test totals from actual evidence. Finalize the user checklist with exact current UI labels, prerequisites, expected outcomes and failure-report fields. Document upgrade/backup/restore and known supported Windows/display limits honestly. No promised feature may be replaced by documentation-only removal to pass this task.

Acceptance: links/commands and UI labels match implemented routes, original inventory is fully reconciled, no active placeholder metadata or contradictory next-task instruction. Review docs diff; use tests only for code changes. Protected runtime dump remains outside cleanup authorization.

## P07

**Final automated release-candidate gate.** IDs: all. Start: active task ledger, regression suites and release artifact manifest.

Require every preceding card Done with exact evidence; a failing/unrun required automated gate keeps implementation incomplete. Run the full commands in the index once on the final tree. Include the six confirmation regressions, migrations/restore, independent writers, cached offline dispatch, cancellation/session isolation, memory across reopen, scheduled permissions/results and packaging structure. Verify ordinary release configuration has no production test behavior and native bridge calls load the actual Rust DLL. Use only test-owned roots/injected external services; do not install OS startup or load hardware models. Review remaining warnings and classify/fix actionable ones instead of silently waiving them.

Acceptance: successful final tests/lints/build/artifact checks with exact commit, environment and counts recorded in the index. Report **Implementation complete; independent confirmation and user acceptance pending.** Ask for the user's requested independent confirmation as the next stage, with the prepared checklist available afterward. Do not claim production-ready, benchmark targets achieved or every promise proven from this gate alone.

Include ordinary parallel `cargo test --manifest-path rust/Cargo.toml --workspace` and `cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings`. Resolve the existing test-code lint debt recorded in FINDINGS.md as part of this card; serialized tests and production-only clippy are insufficient substitutes. Retain the R06–R09 transition regressions and verify they execute, including their private subprocess children.
