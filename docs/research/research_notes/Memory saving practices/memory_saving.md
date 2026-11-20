# When do assistants save memories? (research notes, 2026-11-20)

Question: do open-source assistants and agent harnesses tell the model *when* to save a memory, and what else do they use to make sure memorable facts get saved?

Method: read current source on GitHub `main`/`master` (fetched 2026-11-20) and official docs. About 20 lookups, so several projects in the brief were not checked (listed at the end). Quotes from code name the file.

## Per project

### LibreChat: separate memory agent, deliberately narrow trigger
- Source: `packages/api/src/agents/memory.ts` (https://github.com/danny-avila/LibreChat/blob/main/packages/api/src/agents/memory.ts).
- Memory writes are done by a **separate memory agent** (`processMemory`), not the chat model. It gets the recent messages plus current memory and has `set_memory` / `delete_memory` tools. It runs alongside each turn (it's a separate model call per turn, not part of the chat model's tool list).
- Its default instructions are keyword-gated and conservative: "Use the `set_memory` tool to save important information about the user, but ONLY when the user has requested you to remember something." It lists trigger phrases ("Remember [that] [I]...", "Don't forget...", "Please remember...", "Store this..."), and "NEVER store information just because the user mentioned it in conversation." It ends: "When in doubt, and the user hasn't asked to remember or forget anything, END THE TURN IMMEDIATELY."
- The chat model only gets a notice: "Persistent memory is available ... claim a memory was saved or deleted only after the action is confirmed." (`memoryInstructions`, same file).
- Tool description: "Saves important information about the user into memory."
- User confirms: no. Admins can override the instructions.
- Note: the trigger-phrase examples are in the prompt, but the agent still decides. Nothing forces the call by keyword.

### Open WebUI: tools on the hot path plus an optional background reviewer
- Built-in tool `add_memory` docstring (`backend/open_webui/tools/builtin.py`, https://github.com/open-webui/open-webui/blob/main/backend/open_webui/tools/builtin.py): "Save enduring information that can improve future chats. Save stable preferences, goals, projects, relationships, habits, and standing instructions. Do not save one-off activity, meals, routine daily events, temporary mood, or other short-lived details unless the user explicitly asks you to remember them."
- Note "standing instructions" is named directly as something to save. That covers our "I prefer short answers" case.
- Background review: `review_memory_after_turn` / `_generate_memory_operations` in `backend/open_webui/utils/memory.py` (https://github.com/open-webui/open-webui/blob/main/backend/open_webui/utils/memory.py) runs after a completed turn when `memories.background_review.enable` is on, every `memories.review_interval_turns` turns (default 10). Prompt: "Review the completed conversation turn and decide whether long-term memory should change." Types include "user: durable facts, preferences, or instructions about the user." It returns JSON add/replace/move/remove operations, which are applied directly with `source='background_review'`. User confirms: no.
- Called from `backend/open_webui/utils/middleware.py` (https://github.com/open-webui/open-webui/blob/main/backend/open_webui/utils/middleware.py).

### mem0: background extraction pipeline only
- Source: `mem0/configs/prompts.py` (https://github.com/mem0ai/mem0/blob/main/mem0/configs/prompts.py).
- The chat model does not decide. `add()` sends the conversation to an extraction LLM. `FACT_RETRIEVAL_PROMPT` ("You are a Personal Information Organizer...") lists types to remember (preferences, personal details, plans, professional details...) with few-shot examples, e.g. "Hi." gives `{"facts": []}`.
- The newer `ADDITIVE_EXTRACTION_PROMPT` stresses recall: "Every piece of memorable information must be captured — a missed extraction means lost context". It extracts from both user and assistant messages and dedups against "Recently Extracted Memories" and "Existing Memories".
- `DEFAULT_UPDATE_MEMORY_PROMPT` then decides ADD/UPDATE/DELETE/NONE against existing memories. User confirms: no.

### Khoj: background fact extractor
- Source: `src/khoj/processor/conversation/prompts.py`, `extract_facts_from_query` (https://github.com/khoj-ai/khoj/blob/master/src/khoj/processor/conversation/prompts.py).
- "You are Muninn, the user's memory manager... This can include who the user is, their interests, ... and any facts that the user explicitly asks you to remember." It outputs JSON `create`/`delete` lists after the chat session, written in the user's first person. There's a settings toggle: "Khoj will learn and remember from your conversations." (`src/interface/web/app/settings/page.tsx`). No per-fact confirmation.

### Goose (memory extension): hot path, proactive, user confirms
- Source: `crates/goose-mcp/src/memory/mod.rs` (https://github.com/block/goose/blob/main/crates/goose-mcp/src/memory/mod.rs).
- Extension instructions: "Save proactively when users share preferences, project configurations, workflow patterns, or recurring commands. Always confirm with the user before saving. Suggest relevant categories and tags, and clarify storage scope (local vs global)."
- Tool `remember_memory`: "Stores a memory with optional tags in a specified category". So the model is told to *suggest*, and the user confirms in chat.

### Gemini CLI: no memory tool any more, file edits with routing rules
- Source: `packages/core/src/prompts/snippets.ts`, `toolUsageRememberingFacts` (https://github.com/google-gemini/gemini-cli/blob/main/packages/core/src/prompts/snippets.ts).
- Current prompt: "There is no `save_memory` tool." The model edits `GEMINI.md` / private `MEMORY.md` / global `~/.gemini/GEMINI.md` with ordinary file tools. The guidance tells it *where* to save, using example phrasings: "When the user states a **cross-project personal preference** ... ("I always prefer X", "across all my projects", ... "in general I like Z"), update the global personal memory file." "If a fact could plausibly belong to more than one tier, **ask the user**". "Never save transient session state, summaries of code changes, bug fixes, or task-specific findings".
- Hot path, no confirmation beyond normal file-edit approval. The older `save_memory` tool (dedicated tool in `packages/core/src/tools/memoryTool.ts`) has been removed; that file now only holds path helpers.

### OpenAI Codex CLI: background only
- Docs: https://learn.chatgpt.com/docs/customization/memories?surface=app (redirect from https://developers.openai.com/codex/memories).
- Memories are generated "in the background" from "eligible prior chats". Codex "skips active or short-lived sessions", waits until a chat has been idle, redacts secrets, and can skip the pass near rate limits. Off by default. `/memories` sets per-chat use/generate. `memories.extract_model` / `consolidation_model` overrides are listed in translated docs (https://developers.openai.com/fr-FR/docs/customization/memories). No per-memory review; files are "generated state". AGENTS.md remains the hand-edited instruction file.

### Letta (MemGPT) / Letta Code
- The `letta-ai/letta` GitHub repo now holds only docs/policy files (git tree has 15 entries, checked 2026-11-20 via https://github.com/letta-ai/letta), so I could not read the original core-memory tool source or MemGPT system prompt here.
- Memory blocks doc (https://docs.letta.com/guides/agents/memory-blocks): agents "read and update them using built-in memory tools", and "The `description` is the main information used by the agent to determine how to read and write to that block." So "when to save" guidance is per block, in the block description.
- Background: https://docs.letta.com/guides/agents/architectures/sleeptime now describes "dreaming", which "uses background subagents" to review recent conversations and update memory "without interrupting your active work". It runs "after a set number of completed agent steps" or at context compaction. The primary agent also "updates memory when it learns something durable", and the user can use `/remember`. Optional "Agent reviews before applying" is a second agent review, not user approval.

### Cline memory bank: rule file, update triggers
- Source: `.clinerules/memory-bank.md` in https://github.com/cline/prompts/blob/main/.clinerules/memory-bank.md. "Memory Bank updates occur when:" new patterns are found, after significant changes, "When user requests with **update memory bank** (MUST review ALL files)", and "When context needs clarification". This is project documentation upkeep for coding, not user-preference memory.

### LangMem: names the two approaches
- Conceptual guide (`docs/docs/concepts/conceptual_guide.md`, https://github.com/langchain-ai/langmem/blob/main/docs/docs/concepts/conceptual_guide.md):
  - Hot path ("conscious formation"): "easy to implement and lets the agent itself choose how to store and update its memory. However, it adds perceptible latency to user interactions, and it adds one more obstacle to the agent's ability to satisfy the user's needs."
  - Background ("subconscious formation"): reflecting after the conversation "without slowing down the immediate interaction or adding complexity to the agent's tool choice decisions. This approach is perfect for ensuring higher recall of extracted information."
  - Docs recommend combining both.

### Not checked (budget)
OpenHands, Continue, Home Assistant, Jan, AnythingLLM. No claims made about them.

## Published evidence on missed memory writes
- DyadMem (arXiv 2610.03020, https://arxiv.org/abs/2610.03020): 20 models (16 open-weight). The abstract reports "low Capture recall" even for frontier LLMs, and "Gold-Memory QA is consistently strong, yet Full-Pipeline QA drops sharply". So the write (capture) step is the bottleneck, not answering from memory. A search summary also reported open-weight capture averaging 54.0% precision but 15.1% recall (https://arxiv.org/pdf/2610.03020). I did not check that figure in the PDF myself.
- "When Does Memory Help?" (arXiv 2609.05441, https://arxiv.org/pdf/2609.05441): agents that hold the correct fact still ignore it (Ignore Rate 0.45–0.53, per search summary, not checked). This is about use, not writing.
- MemFail (arXiv 2605.26667, https://arxiv.org/pdf/2605.26667) stress-tests memory failure modes. Not read in detail.
- LangMem's own docs claim background extraction gives "higher recall" (link above). That is a vendor claim, not a measurement.
- I found no controlled study of 1–4B models calling a memory tool on the hot path.

## Summary
- Telling the model *when* to save is common but takes different forms. LibreChat's memory agent uses explicit-request-only with trigger phrases. Open WebUI's tool description names "standing instructions" as a save target. Goose says "save proactively, always confirm". Gemini CLI uses example phrasings ("I always prefer X") as routing rules.
- Most systems that care about recall don't rely on the chat model alone. mem0, Khoj, Codex and Open WebUI (optional) extract in the background. Letta adds background "dreaming" subagents. LibreChat moves the decision to a separate memory agent with a narrow prompt.
- Only Goose (confirm in chat) has the user confirm individual saves. Gemini CLI asks only when the tier is unclear. Everyone else writes directly. Piertanova's user-reviewed candidates are more conservative than any of them.
- Evidence (DyadMem) says capture recall is the weak point even for strong models. That supports not depending on the hot-path call for small models.

## Options for Piertanova, ranked by evidence
1. **Run the background candidate extractor on every completed turn (or soon after), and name "standing preferences/instructions about how to answer" as a target in its prompt.** This is what mem0, Khoj, Codex and Open WebUI do, and LangMem/DyadMem point the same way. "Remember that I prefer short answers" then shows up as a candidate for review even when the chat model treats it as a one-chat instruction. Show the pending candidate right away so the user sees it was caught.
2. **Reword the `memory` tool description and system prompt the way Open WebUI and Gemini CLI do.** Say "standing instructions and preferences about how to respond" belong in memory. Add one example that `Remember ...`/"from now on"/"always" means persist across chats, alongside following it now. This is prompt guidance, not forced tool calls, but there is no small-model measurement for it. Check it with an eval case in `rust/evals/cases.toml`.
3. **Use a separate, narrow memory-decision pass (LibreChat-style memory agent).** Make one short extra call per turn with only the memory tool and a focused prompt, so the decision isn't competing with answering. The per-turn extra inference is costly on a 4B local model. It overlaps with option 1, so prefer folding it into the extractor.
4. **Suggest-then-confirm on the hot path (Goose-style).** The model offers "Want me to remember that?" Low evidence, and it still depends on the small model noticing.
