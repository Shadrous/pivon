# Project folder (tool confinement) plan

Status: **implemented & verified on macOS 15 (2026-11-21)** (`PathPolicy`, macOS `sandbox-exec` / Linux `bwrap` OS sandbox, `read_file`/`write_file`/`ripgrep_search`/`shell_exec` + daemon `schedule_task` confinement, Settings → Workspace UI, and offline-sandboxed `shell_exec` policy). Windows and Linux OS-sandbox paths await host/CI verification.

## Problem

Today nothing keeps the model's tools inside one folder:

- `file_read` (`tools/src/file_ops.rs`) opens any path the model names, **without approval**, because
  reading is not a mutation. A small model can read `~/.ssh/config` or browser profiles.
- `file_write` and `shell` ask for approval, but they accept any absolute path and any `cwd`
  (`tools/src/shell.rs`). After the user approves, nothing else limits where they act.
- The "workspace" line in the environment block is the process's current directory. For the GUI
  started from Finder that is `/`, so it does not tell the model where to work.

## Goal

The user picks one project folder per profile (later per conversation). Every file tool, the shell
tool, and document ingestion work inside it, and the model is told so. Without a chosen folder, tools
stay confined to an app-managed folder (`data/workspace/`), not the whole disk (fail closed).

## Design

1. **Config:** `project_folder: Option<PathBuf>` plus `confine_tools: bool` (default true). Settings
   gets a folder picker under a new "Workspace" section. When the folder is unset, the effective
   folder is `data/workspace/`, created on first use.
2. **Path policy (tools crate, one module):** `PathPolicy { root, extra_read_roots }` with
   `resolve(path, Access::{Read, Write}) -> Result<PathBuf>`:
   - Resolve relative paths against the root, not the process cwd.
   - Canonicalize. For a write target that does not exist yet, canonicalize the nearest existing
     ancestor and re-append the rest. Reject if the result is not under the canonical root. This
     also blocks `..` and symlink escapes.
   - Compare case-insensitively on macOS and Windows. Reject UNC, device (`\\.\`), and `/dev` paths.
   - Always deny secrets even inside the root: `.env*`, `.ssh/`, `*.pem`, `id_*`, keychains.
   - Errors tell the model the allowed root, so it can retry correctly (feedback note, not a
     keyword rule).
3. **Wire-in:** `file_read`, `file_write`, RAG ingest, and skill file access go through the policy.
   The shell tool's default `cwd` becomes the root, and a `cwd` outside it is rejected.
   `Tool::mutation_for_args` still fails closed. Approval stays on top of confinement.
4. **Shell OS sandbox:** a path check cannot stop `cat ~/.ssh/id_rsa` inside a shell command, so:
   - macOS: run commands under `sandbox-exec` with a generated profile. Writes are allowed only to
     the root and a private temp folder. Reads are denied for `~/Library`, `~/.ssh`, and other secret
     stores. Network is off unless the network policy allows it.
   - Linux: Landlock (or `bwrap` when present) with the same rules.
   - Windows: no built-in equivalent. Shell stays approval-gated, and the Settings row says
     "commands are not sandboxed on Windows" until an AppContainer/restricted-token runner exists.
5. **Prompt:** the environment block's `workspace` line reports the project folder, so it stays out
   of the cached prompt prefix unless the folder changes.
6. **Safe mode** keeps blocking all mutations regardless of folder.

## Tests

Traversal (`../`), an absolute path outside the root, a symlink inside the root pointing out, a write
to a new nested path, case variants, a secret file inside the root, shell `cwd` outside the root, and
the macOS sandbox actually denying a write outside the root (subprocess test).

## Done when

A model in the GUI or CLI cannot read or write outside the chosen folder through any tool, the shell
cannot write outside it on macOS/Linux, the Settings row shows the folder and the sandbox state, and
AGENTS.md's Security section states the contract.
