# What coding/agent CLIs persist and learn across sessions (as of 2026-11-20)

Scope: OpenAI Codex CLI, Claude Code (public docs), OpenHands, Goose, Cline, Roo Code, Kilo Code, Aider, Continue, SWE-agent / mini-swe-agent, OpenCode. Researched from official docs and maintainer posts, with about 20 searches and fetches. Things that could not be checked are listed under Gaps rather than stated from memory.

## Which harnesses write memories or rules automatically, and which only on user request?

### Takeaway
Only two of these products write memory with no user request: Claude Code (auto memory, on by default) and Codex (background memories made from idle past chats, off by default). Everyone else either stores things only when asked (Goose's Memory extension, Continue's `create_rule_block`, Cline's `/newrule`, OpenHands and Roo skills/modes) or relies on a community prompt pattern (Cline's Memory Bank, Kilo's Memory Bank, now deprecated in favour of AGENTS.md). Aider and mini-swe-agent have no learned memory.

### Cited Findings

**OpenAI Codex CLI: memories**
- Signal: past chats, processed in the background. Codex "skips active or short-lived sessions and waits until a chat has been idle long enough". Memories are local files under `$CODEX_HOME/memories_v2/` (the older store is `memories/`). — [Codex memories docs](https://learn.chatgpt.com/docs/customization/memories?surface=app)
- Off by default: enable with `[features] memories = true` or Settings > Personalization. — [Codex memories docs](https://learn.chatgpt.com/docs/customization/memories?surface=app)
- Bounds and controls:
  - `memories.generate_memories` decides whether new chats can become inputs.
  - `memories.use_memories` decides whether memories are injected.
  - `memories.disable_on_external_context` keeps chats that used MCP, web search or tool search out of generation.
  - `memories.min_rate_limit_remaining_percent` skips generation when quota is low.
  - Generation is two-stage, with separate `extract_model` and `consolidation_model`.
  - `/memories` sets, per chat, whether the chat may read or contribute.
  - "Delete Codex memories" resets the store.
  - Secrets are redacted from generated fields.
  — [Codex memories docs](https://learn.chatgpt.com/docs/customization/memories?surface=app)
- The page does not say whether the feature is experimental, and does not give the idle duration or the quota threshold. — [Codex memories docs](https://learn.chatgpt.com/docs/customization/memories?surface=app)

**Claude Code: auto memory**
- On by default in local sessions. Claude writes notes "based on your corrections and preferences". Each note has a frontmatter `type`:
  - `user`: role and preferences
  - `feedback`: corrections, and approaches the user confirmed
  - `project`: decisions and deadlines that can't be derived from the code
  - `reference`: external pointers
  — [Claude Code memory docs](https://code.claude.com/docs/en/memory)
- Exclusions: Claude "skips anything it can derive from the codebase, such as architecture, file paths, or debugging fixes", skips what CLAUDE.md already says, and "doesn't save something every session". — [Claude Code memory docs](https://code.claude.com/docs/en/memory)
- Storage and size:
  - The store is `~/.claude/projects/<project>/memory/`: a `MEMORY.md` index (one line per memory) plus one topic file per memory. It is machine-local.
  - Only the first 200 lines or 25 KB of `MEMORY.md` load at session start. Topic files are read on demand.
  - Near the limit, the harness reminds the model to merge or drop stale entries. Over it, the write still succeeds but returns an error telling the model to rewrite the index.
  - A `modified` timestamp is stamped into the frontmatter so staleness is visible.
  — [Claude Code memory docs](https://code.claude.com/docs/en/memory)
- Review UX:
  - The UI shows "Saved N memories" / "Recalled N memories".
  - `/memory` browses the files and toggles the feature (`autoMemoryEnabled`, or env `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1`).
  - The files are plain markdown the user can edit or delete.
  - Memory files are exempt from the transcript retention sweep.
  - No approve-before-save step is documented.
  — [Claude Code memory docs](https://code.claude.com/docs/en/memory)
- CLAUDE.md is written by the user, or by Claude only on request ("add this to CLAUDE.md"). "Remember X" goes to auto memory. Both are context, not enforced configuration; hard guarantees need hooks. — [Claude Code memory docs](https://code.claude.com/docs/en/memory)
- Subagents can keep their own auto memory directory. — [Claude Code memory docs](https://code.claude.com/docs/en/memory)

**Goose (Block): Memory extension**
- Built-in MCP extension with tools `remember_memory`, `retrieve_memories`, `remove_memory_category` and `remove_specific_memory`.
- Memories are categorised and tagged, stored in `.goose/memory/` (project) or `~/.config/goose/memory/` (global, chosen by the `is_global` flag), and all of them load into every prompt.
- Saving is triggered by the user asking it to remember, not by autonomous reflection.
- Sources disagree on the exact paths.
— [Goose Memory extension docs](https://goose-docs.ai/docs/mcp/memory-mcp); search summary also cites [Dev.to](https://dev.to/blockopensource/whats-in-my-goosehints-file-and-why-it-probably-shouldnt-be-3j8p)

**Cline: Memory Bank, `/newrule` and the self-improving rule**
- Memory Bank is "a community-created custom instruction set", not a product feature. It uses projectbrief, productContext, systemPatterns, techContext, activeContext and progress files. Updates come from the model following the instructions, or from the user saying "update memory bank". — [Cline docs](https://docs.cline.bot/features/memory-bank.md); [Cline blog](https://cline.bot/blog/memory-bank-how-to-make-cline-an-ai-agent-that-never-forgets)
- `/newrule` analyses the conversation and writes a named `.md` rule file into `.clinerules/`, which loads automatically in later tasks. It is user-invoked. — [Cline /newrule docs](https://docs.cline.bot/features/slash-commands/new-rule)
- The "self-improving-cline.md" community rule makes Cline offer, at task end, to reflect and propose edits to the active rules. It skips simple tasks with no feedback, and a later version asks for confirmation before applying. Users report it works "most of the time" and that Cline doesn't always follow `.clinerules`. — [Cline blog](https://cline.bot/blog/double-clicking-on-toggleable-clinerules-self-improving-cline); [Reddit thread](https://axebps-redlib.hf.space/r/CLine/comments/1k4v65d/my_workflow_for_selfimproving_cline)

**Kilo Code: Memory Bank (deprecated)**
- "The Kilo Code memory bank feature has been deprecated in favor of AGENTS.md". Existing rules in `.kilo/rules/memory-bank/` still work, and the old `[Memory Bank: Active]` status label may still appear. — [Kilo docs](https://kilo.ai/docs/advanced-usage/memory-bank)

**OpenHands: skills (formerly microagents)**
- Skill types:
  - Repository context (`AGENTS.md`, always loaded).
  - Keyword-triggered skills (`triggers`).
  - Path-triggered rules (`paths`, injected once when a matching file is touched).
  - Org, user and public registry skills.
- Storage is `.agents/skills/<name>/SKILL.md`. The legacy `.openhands/microagents/` still works.
- Skills are user-written; the docs do not say the agent creates them automatically.
— [OpenHands skills overview](https://docs.openhands.dev/usage/prompting/microagents-overview)

**Continue**
- Rules live in `.continue/rules/`. In Agent mode, with the `create_rule_block` tool enabled, the user can say "Create a rule for this" and the agent writes a rule from the conversation. Nothing is generated without that request. — [Continue rules docs](https://docs.continue.dev/customize/deep-dives/rules)

**Aider, mini-swe-agent**
- The Aider FAQ names `.aider.chat.history.md` as the persisted log, and every edit becomes a git commit. No memory or learning feature is described. — [Aider FAQ](https://aider.chat/docs/faq.html)
- mini-swe-agent has bash as its only tool and one linear message history, so "there's no difference between the trajectory and the messages". Its README describes no memory. — [mini-swe-agent README](https://raw.githubusercontent.com/SWE-agent/mini-swe-agent/main/README.md)

### Inferences
- Both automatic writers (Codex, Claude Code) separate *who decides* from *what is loaded*. Codex gates inputs (idle, non-short, no external context, quota) and uses a consolidation pass. Claude Code bounds what loads (a 200-line index, topic files read on demand, a staleness timestamp, a harness reminder to prune). Neither documents a review-before-save step, only after-the-fact browsing and editing.
- Codex's `disable_on_external_context` is the closest analogue to a privacy or provenance rule: it keeps chats that touched web or MCP content out of learning, which also limits prompt-injection poisoning of memory. This pattern suits Piertanova, whose journal should exclude untrusted content.
- The "memory bank" pattern is fading. Kilo deprecated it for AGENTS.md, and in Cline it was always a prompt, not code. For a ≤4B model, a pattern that depends on the model remembering to update files is unreliable. The harness should do the writing deterministically.

### Gaps
- Codex's default idle threshold, its consolidation cadence, and whether memories are experimental: not stated on the docs page.
- Goose recipes: I could not confirm from an official page whether Goose can generate a recipe from a session automatically. Treat as unverified.
- Roo Code's custom modes and any "memory" feature, and the project's 2026 status: only the checkpoints page was fetched (last updated 2026-05-15, no shutdown notice on it).
- Kilo's separate "Memory" page under Context & Indexing was not fetched.

## Do any learn tool-name aliases, per-model prompt/tool-format adaptations, or routing from failures?

### Takeaway
None of the harnesses documents learning aliases, formats or routing from observed failures. Per-model adaptation is hand-curated and static: Aider's per-model edit-format defaults, and the harness reminders in Claude Code. Failure signals are used *within* a session (OpenHands' stuck detector, Codex's auto-review that fails closed) but are not recorded to change later sessions. The only "learning from failures" with measured gains is offline prompt optimisation run by a third party (Arize on Cline).

### Cited Findings
- Aider picks a default edit format per model: whole-file for GPT-3.5, editblock (diff) for GPT-4o, udiff for GPT-4 Turbo. `--edit-format` overrides it, and the repo map may be off by default for some models. These are static defaults, and the FAQ does not say they persist or adapt. — [Aider FAQ](https://aider.chat/docs/faq.html)
- OpenHands stuck detector (on by default) watches events after the last user message for:
  - the same action and observation 4+ times
  - the same action and error 3+ times
  - 3+ agent monologue messages with no progress
  - 6+ cycles of ping-pong between two action-observation pairs
  - repeated context-window errors

  Events are compared by content (tool name, action, thought), ignoring IDs and timestamps. It can halt or take corrective action. Nothing documented persists the stuck state across sessions. — [OpenHands stuck detector guide](https://docs.openhands.dev/sdk/guides/agent-stuck-detector)
- An SDK issue reports these thresholds are hard-coded and can stop legitimate polling tasks. — [search summary citing OpenHands SDK issue](https://github.com/OpenHands/software-agent-sdk/issues/762)
- The OpenHands default condenser, `LLMSummarizingCondenser`, summarises history once it passes a size limit. It manages context within one session; it is not cross-session memory. — [OpenHands condenser docs](https://docs.openhands.dev/sdk/arch/condenser)
- Codex's `approvals_reviewer = "auto_review"` sends approval-needing actions to a reviewer agent first. Prompt-build, parse and timeout failures fail closed. This is a per-action gate, not learned routing. — [Codex approvals & security](https://learn.chatgpt.com/docs/agent-approvals-security)
- Arize's "prompt learning" loop rewrote Cline's `.clinerules` from evaluations of SWE-Bench runs and reported accuracy gains of over 15% in early testing. This is offline and eval-driven, not learning from daily use. — [Arize: Cline Rules](https://arize.com/resources/cline-rules/)

### Inferences
- Learning aliases, routing recall or format fixes from content-free failure signals is not something these CLIs ship. Piertanova would be ahead of the field here, which also means no field evidence exists that it helps.
- The OpenHands stuck-detector thresholds (4 / 3 / 3 / 6) closely match Piertanova's existing loop guard and repeated-failure notes (Gemini CLI/OpenHands style). The obvious next step, not taken by OpenHands, is to log the stuck signature (tool name, error class, counts) to a journal that can propose a fix.

### Gaps
- No source found for model fallback chains in these CLIs (for example, switching models after repeated failures) that learn from history. Codex/Claude model selection is a user setting. Not researched in depth.
- Did not verify whether any CLI collects tool-call failure telemetry centrally to tune per-model prompts (vendors likely do; no public documentation found).

## What review UX exists (approve memory, diff of rules, reset)?

### Takeaway
Review mostly happens after the fact: the artifact is a plain file the user can browse, edit or delete, plus a toggle and a reset. The one widespread approve-then-persist mechanism is permissions ("don't ask again" / "Allow always"), which writes durable allow rules the user can audit. Checkpoints give rewind and undo for edits, not for learned behaviour.

### Cited Findings
- Claude Code permissions: "Yes, and don't ask again" saves a rule to `.claude/settings.local.json` at the repo root. Compound Bash commands save one rule per subcommand. `/permissions` lists every rule and the file it came from. — [Claude Code permissions docs](https://code.claude.com/docs/en/permissions) (via search summary)
- Bug reports against Claude Code permissions:
  - Saved rules don't stop re-prompts. — [issue #29400](https://github.com/anthropics/claude-code/issues/29400)
  - "Don't ask again" overwrote the whole allow array (closed January 2026). — [claudeissues #5710](https://claudeissues.com/issue/5710-bug-dont-ask-again-overwrites-entire-permissions-array)
  - Rules written to the shared `settings.json` instead of the local file (open, July 2026). — [claudeissues #77530](https://claudeissues.com/issue/77530-bug-dont-ask-again-approvals-write-to-project-shared-claude-settings-json-instea)
- OpenCode: prompts offer once, always or reject. "Always" saves the tool's proposed patterns as "durable, project-scoped `allow` rules" that never override a configured `deny`. Reject can carry feedback. Rules are ordered with last match winning and `ask` as the default, and the docs recommend periodically removing broad rules. — [OpenCode permissions](https://opencode.ai/docs/permissions/)
- Codex: the granular approval policy covers sandbox, execpolicy rules, MCP elicitations, `request_permissions` and skill approvals. In an untrusted project, commands need approval "unless an execution-policy rule allows them". The page does not document how approvals become persisted rules. — [Codex approvals & security](https://learn.chatgpt.com/docs/agent-approvals-security)
- Claude Code checkpoints:
  - Taken before every prompt that starts a turn; the last 100 per session are kept; they survive resume; about 30 days retention.
  - `/rewind` offers restore code, conversation or both, and summarize from or up to a point.
  - Not tracked: Bash-only changes, most subagent edits, external edits, symlinks.
  — [Claude Code checkpointing](https://code.claude.com/docs/en/checkpointing)
- Roo Code checkpoints are commits in a shadow git repo, taken at task start and before file changes (not before commands). "Restore Files Only" needs no confirmation; "Restore Files & Task" needs confirmation and drops later messages. A diff against any checkpoint is available. — [Roo Code checkpoints](https://roocodeinc.github.io/Roo-Code/features/checkpoints)
- Memory review in each product:
  - Codex: per-chat `/memories` controls and a global "Delete Codex memories". — [Codex memories](https://learn.chatgpt.com/docs/customization/memories?surface=app)
  - Claude Code: a `/memory` browser and toggle, plus "Saved/Recalled N memories" notices. — [Claude Code memory](https://code.claude.com/docs/en/memory)
  - Goose: remove-category and remove-specific tools. — [Goose memory](https://goose-docs.ai/docs/mcp/memory-mcp)
  - The Cline self-improving rule asks for confirmation before editing rules. — [Reddit thread](https://axebps-redlib.hf.space/r/CLine/comments/1k4v65d/my_workflow_for_selfimproving_cline)

### Inferences
- The proven UX pattern is: learn in small, rule-shaped units; store them in a file or list the user can audit, with the source of each; never let a learned allow beat an explicit deny; offer a full reset. OpenCode's "learned allow never overrides deny" maps directly onto Piertanova's rule that routing is not a permission boundary and that learned fixes must not widen authority.
- The Claude Code permission bugs (overwrites, wrong file, re-prompts) show that persisting learned state is itself a source of bugs. A journal with versioned, append-only entries and one-click revert is safer than rewriting a config file in place.

### Gaps
- No product found that shows a diff of a learned rule or memory before saving it, other than the community Cline rule and Claude Code's general file-edit approvals.

## Any published measurement of gains from these learned artifacts?

### Takeaway
I found no first-party, published measurement from any of these vendors showing that auto memory, memories, memory banks, rules or saved permissions improve task success. The only number found is Arize's third-party claim of over 15% SWE-Bench gain from eval-driven `.clinerules` optimisation, which is offline and benchmark-driven, not learning from daily use.

### Cited Findings
- Arize: prompt learning on `.clinerules` "improve[s] Cline's accuracy by over 15% on SWE-Bench" (early testing, vendor blog). — [Arize: Cline Rules](https://arize.com/resources/cline-rules/)
- Claude Code's docs assert only qualitative effects: longer CLAUDE.md files "reduce adherence", the target is under 200 lines, and memory is context, not enforcement. They give no measured gain. — [Claude Code memory docs](https://code.claude.com/docs/en/memory)
- Cline users report that rule-following is unreliable ("doesn't always read and follow clinerules"). — [Reddit thread](https://axebps-redlib.hf.space/r/CLine/comments/1k4v65d/my_workflow_for_selfimproving_cline)

### Inferences
- Since no vendor publishes gains, Piertanova cannot borrow evidence. Its own regression and eval suite (run by developers, never by users) is the only way to confirm a learned fix helps. Learned artifacts should be small and deterministic (an alias map, a routing recall entry, a selection from a curated hint library) so each can be checked offline against `rust/evals` before it ships as a curated hint.
- Every harness that learns relies on a frontier model to decide what to remember. Codex and Claude Code both use a model judgment step, and Codex even has a dedicated consolidation model. A ≤4B local model is a poor judge of this, which supports Piertanova's plan for content-free counters plus bounded, harness-applied fixes rather than model-written memory.

### Gaps
- No ablation found for Codex memories or Claude Code auto memory. Anthropic and OpenAI engineering blogs from 2025–2026 were not searched exhaustively, so a later post may exist.
- No usage-telemetry-for-improvement documentation was checked (Aider analytics, Claude Code and Codex telemetry). Their opt-in status and use for model or prompt tuning remain unverified here.
