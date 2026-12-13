# Wave 3 corrective review

13 December 2026 · Linux CPU runtime on Colab

The tested working trees started at Pivon `75c96f2` and pivon-evals `750c5ac`. Those commits alone do not include these corrections. No merge or native desktop release was performed.

## Results

| Check | Result |
|---|---|
| Production pivon-cli debug build, locked | Passed |
| Rust workspace tests, locked, all crates | 914 passed, 0 failed, 2 ignored |
| Workspace Clippy, all targets, warnings denied | Passed |
| Python driver suite, including production parity | 9 passed, 0 skipped, 63.284 seconds |
| Diff whitespace checks | Passed in both worktrees |

Counts exclude filtered subprocess reruns. The two ignored checks need packaged SearXNG and installed MiniLM weights. Cargo flagged future compatibility in proc-macro-error2 2.0.1. The Colab run used isolated temporary profiles. No model weights or user conversations were needed.

## What changed

- Successful nonempty file reads now supply typed completion. Empty and truncated reads stay unverified. Successful file writes, schedule creation and cancellation, and scalar calculations provide explicit receipts. Unknown text-only results remain conservative. JSONL reports tool invocation ID and outcome alongside success.
- A real production CLI talked to a deterministic loopback SSE endpoint. Both direct and driver paths read a synthetic file, produced a verified tool result and carried the conditional format reminder in the next request. The fixture checked the same user prompt, tool input to the model and final code, an error terminal and resume without duplicated attempts. Separate fake transport tests cover interruption, timeout and malformed output. This measures integration behavior only. The previous model accuracy figures have not been rerun.
- Driver resume checks include the model digest. Absolute local weight files are hashed. External endpoint identity must be supplied by the operator. A missing digest prevents resume. Preserve prior run directories for historical inspection.
- Undo touches only committed, unchanged destinations. Failed and interrupted steps with an unconfirmed destination leave it in place for inspection even when the bytes match the source. This trades some automatic recovery for protection against deleting someone else's work.
- Managed health checks verify the listener PID before sending credentials. Missing lsof on Unix is an explicit error. The foreign-listener test checks that no connection was accepted.
- Existing profiles are loaded before desktop startup and CLI setup. Invalid profiles are preserved and reported. A rejected immediate runtime update restores the prior profile bytes and runtime state. Intentional deferred application during active work retains its existing semantics.
- Handoff citations require matching nonempty source IDs. Rebuilding an index discovers new documents only in the explicitly scanned root. Other roots contribute their registered files only. Approval previews reserve the warning slot for tool-generated text. Selective verification is under Settings → Experimental.
- The earlier simulated Keep running assertion was removed. The actual unsaved-draft scenario is in USER_ACCEPTANCE.md. Daemon tests that share process-wide policy now use the scheduler test lock.

## Reproduction

Use sibling checkouts on Colab with isolated HOME and data directories, the tracked runtime lock files, lsof, the Linux GPUI build dependencies and Rust 1.100.1. Run from the product checkout.

```sh
cargo build --locked --manifest-path rust/Cargo.toml -p pivon-cli
cargo test --locked --manifest-path rust/Cargo.toml --workspace --no-fail-fast
cargo clippy --locked --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
cd ../pivon-evals
PIVON_TEST_CLI=../pivon/rust/target/debug/pivon-cli python3 -m unittest discover -s scripts/driver/tests -v
```

The final CLI binary SHA-256 was `70a618f576673a745c8d2940596cce302378fd4b197490fdaf46cc128ddcf661`. The scoped product and driver upload digests were `090f6834fbfdeb7a2b72b7c60badd3bfbc29392640e10948772a2e518aee27f3` and `7a24c39d2c670621fba134fee148f2be0fa53d403255a4a106b25ffe1452d172`.

## Remaining release checks

Exercise the native Mac island, unsaved Settings, display changes and managed engine startup on target hardware. Windows approvals, ownership and packaging also require native validation. Re-run the original matched model cases before making new accuracy claims.
