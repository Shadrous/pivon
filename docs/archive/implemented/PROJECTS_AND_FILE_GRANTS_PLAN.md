# Projects Sidebar & Durable File Grants Plan

> Archived implementation plan. For the current runtime contract, see [AGENTS.md](../../../AGENTS.md).

> **Status:** Implemented & verified (unified Projects sidebar replacing the old Settings folder picker, `projects` + `file_grants` SQLite schema, `PathPolicy::with_extra_read_files`, OS sandbox literal read rules, `PIVON_ALLOWED_READ_FILES` MCP propagation, and composer file-reference chips).
> **Scope:** Multi-project workspace switching (sidebar-first, not setup-only) + persistent per-file read grants for drag-and-drop / `+` picker files across native tools and sandboxed MCPs.

---

## 1. Current State & Gaps

- **Default project folder today:** `PivonConfig::project_folder` defaults to `None`, which resolves to `<data_dir>/workspace/` via `PivonConfig::resolve_project_folder()`.
- **Not in Setup:** `setup.rs` does not ask for a project folder (good—it shouldn't be a one-time setup choice). Today project switching happens in the sidebar Projects tree; **Settings → Workspace** only keeps `confine_tools` and the default scratch workspace.
- **Confinement gap for dropped files:** `PathPolicy` (`rust/crates/tools/src/path_policy.rs`) confines tools to one `root` (plus optional `extra_read_roots`), and the composer (`attach_paths`) only accepts model-native media (`image`/`audio`/`video`). Dropping a `.pdf`, `.docx`, `.xlsx`, `.pptx`, or code/text file outside `project_folder` is rejected.

---

## 2. Lessons from OpenCode's Drag-and-Drop Handling

OpenCode's drag-and-drop history highlights a clear pitfall to avoid:
- Treating dropped files as opaque inline/base64 blobs **loses the original file path** (preventing downstream tools from inspecting/searching the file) and **bloats context** (especially fatal for ≤4B–15B SLMs).
- Users consistently prefer **path-reference tokens** (`@file` / removable chips) for non-media files so tools read only what's needed on demand.

**Pivon's rule:**
- **Model-native media** (images/audio/video supported by the active model's projector) → stay on the existing `MessageAttachment` multimodal pipeline.
- **All other files** (Office docs, text/code, CSV, SQLite, etc.) dropped onto the composer or picked via `+` → **never inlined as raw blobs**. Instead, Pivon records a **durable per-file read grant** and attaches a lightweight path reference chip (e.g. `[File: report.pdf]` → passes the path to the turn so `read_file` / `pivon-mcp-office` reads slices on demand).

---

## 3. Target Design

### A. Sidebar Projects & Per-Project Conversations
Replace the single global `project_folder` mental model with first-class **Projects** in the main window sidebar (matching standard harness UX):
- **Projects tree in sidebar:**
  - Header with filter + **Add Project Folder** (`+folder`) button.
  - Each project entry (`id`, `name`, `root_path`, `last_opened_at`) expands to show its own conversations (plus a default **General / Scratch** workspace backed by `<data_dir>/workspace/` so zero-config chat still works immediately).
  - Switching a conversation switches the active `project_folder` automatically (no trip to Settings).
- **Storage:** Add `projects` table (and `sessions.project_id` FK, nullable for legacy/General sessions) in `pivon-memory` metadata DB.
- **Settings → Workspace:** Keep `confine_tools` toggle and default scratch workspace here; project switching lives in the sidebar.

### B. Durable Per-File Read Grants ("Include File Forever")
When the user explicitly drops a file onto the composer or selects it via the `+` button:
1. **Canonicalize & validate:**
   - Resolve canonical path; refuse secret files (`.env*`, `.ssh`, private keys, keychains) and device/UNC paths immediately with a clear toast.
   - If the file is already inside the active project's `root_path`, no extra grant is needed—just attach the reference chip.
2. **Persist the grant:**
   - Store `(id, project_id, canonical_path, access = ReadOnly, granted_at)` in SQLite (`file_grants` table).
   - Grants are **exact-file read-only** (never granting sibling files or parent directories), persist across restarts ("accessible forever"), and can be viewed/revoked per project in a small popover or Settings → Workspace.
   - Writes remain strictly confined to the project folder unless explicitly granted otherwise in a future phase.
3. **Enforce across native tools & sandboxed MCPs:**
   - **`pivon_tools::PathPolicy`:** Add `extra_read_files: Vec<PathBuf>` alongside `extra_read_roots`. Re-canonicalize on every access so a granted path cannot be swapped for a symlink to a secret file after grant time.
   - **OS Sandbox (`sandbox-exec` / `bwrap`):** Emit exact single-file read-only rules (`(allow file-read* (literal "..."))` on macOS, `--ro-bind <file> <file>` on Linux) for active project grants.
   - **Curated MCPs (`pivon-mcp-office` / `mcp-kit`):** Pass granted file paths (e.g. via `--allow-file <path>` or a read-only grants manifest file) to `mcp-kit::PathPolicy`. When a new out-of-root file is granted, invalidate/restart the lightweight sandboxed MCP process (~10 ms) so its OS sandbox profile includes the new literal file read rule.

### C. Composer UX (Drag-and-Drop + `+` Picker)
- **Drop / `+` picker routing:**
  - Media accepted by the active model → existing `MessageAttachment` flow.
  - Non-media files → grant read access (if outside project root) + add a removable **file reference chip** to the draft (distinct visually from image thumbnails).
  - If an Office file (`.pdf`/`.docx`/`.xlsx`/`.pptx`) is dropped while `office-docs` MCP is **not** installed/enabled, still allow the grant or show a one-click nudge to enable **Office Documents** in Settings → Extensions.
- **Prompt delivery:** Prepend a compact, structured reference line to the outgoing user turn (e.g. `[Referenced files: /abs/path/to/Q3.xlsx]`) without mutating persisted `attachments_json` or blowing up context.

---

## 4. Implementation Order (When Ready)
1. **Core & Storage:** `projects` + `file_grants` tables in `pivon-memory`, `PathPolicy::with_extra_read_files` in `pivon-tools` & `pivon-mcps/crates/mcp-kit`, and exact-file read rules in `sandbox.rs` + `mcp-client/src/transport.rs`.
2. **API:** `pivon-api::projects` (add/list/remove projects, grant/list/revoke files) + session-to-project scoping.
3. **UI:** Sidebar Projects tree (`app/src/views/`) + composer drag-and-drop / `+` file-grant chips (`composer.rs`, `state/mod.rs`).
