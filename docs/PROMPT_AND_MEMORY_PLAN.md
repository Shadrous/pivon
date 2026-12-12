# Smaller requests, reliable answers and scalable recall

12 December 2026 · Proposed experiments following [the agent comparison](AGENT_COMPARISON.md). [First results and decisions](PROMPT_AND_MEMORY_RESULTS.md).

## 1. Measure what the model actually receives

First request only, 900 matched questions per model. Read the first ModelRequest on Pivon and the first recorded usage on mini and bare from the A100 archive. Pair by ID and prompt hash. Subtract the bare request for that question before taking the median. Counts include each model's chat template. They exclude subsequent calls and observations.

| Median tokens | LFM3 1.7B | Qwen3.5 4B |
|---|---:|---:|
| Question with native chat formatting | 73.5 | 76.5 |
| Adapted mini | 209.5 | 412.5 |
| Pivon offline | 4,256 | 4,617 |
| Mini overhead | 136 | 336 |
| Pivon overhead | 4,182 | 4,539 |
| Mini first request less cached tokens | 209.5 | 136.5 |
| Pivon first request less cached tokens | 432 | 80 |

Cache hits reduce repeated computation. The model can still attend to cached content. Report full context, uncached input, total decoded tokens, requests per success and time to first token separately. Different slot counts preclude speed claims.

### The mini input used here

The sibling evaluation repository's mainmini.py uses mini-swe-agent 2.4.6 DefaultAgent and LitellmModel. Its system message was “You are a helpful assistant that can interact with a computer.” The user message contained the same task, choices and output instruction as Pivon, then this adapter text.

> Use the bash tool to submit your final answer. Run exactly this command replacing ANSWER with your answer:
> echo COMPLETE_TASK_AND_SUBMIT_FINAL_OUTPUT; echo ANSWER
> The first line of output ends the task. Only echo and read-only ls or cat memo.txt are available.

One Bash function accepts a required command string. Later attempts can include commands, observations and format feedback. This describes the adapted run. The stock coding workflow has additional instructions. The archive holds usage and commands, not a complete capture of the rendered wire payload.

### Candidate changes

1. Instrument the final rendered request in an external Colab driver. Measure marginal tokens with and without instructions, environment, tool schemas, history, memory and evidence using the same tokenizer and template. Account for interactions. Save counts and hashes only. Leave the production content-free journal intact.
2. Keep Direct as the control and default. Remove duplicate tool inventories and instructions for unavailable tools in an experimental arm. The current grounded prompt lists search and shell behavior even on this offline profile. Keep trust boundaries, approval checks, grounding and multilingual behavior. Keep every allowed tool callable with unchanged argument validation. Measure descriptions and schemas separately.
3. Test a minimal direct-answer path only when the caller explicitly supplies an empty tool set. No keyword classifier, hidden router call or silent loss of capability. Preserve user instructions and relevant conversation state. Target less than 136 added tokens on LFM and 336 on Qwen for equivalent simple tasks, with a stretch goal below 100 on both. This is a lower bound on the cost of answering. It is not equivalent to keeping full tools available.
4. If a compact tool interface is explored, compare it separately with full Direct on actual tool tasks. Charge all discovery calls, failures and retries. The [prior exposure experiment](TOOL_EXPOSURE_RESULTS.md) found multilingual regressions from reducing visible tools. Reject any change that saves tokens by losing tool reachability.

## 2. Identify why answers drift

Qwen had 365 strict and 542 secondary passes. Of the 177 additional passes, 169 occurred on a single request without tool execution. LFM had 430 strict and 482 secondary passes, with 39 of the 52 additional passes on one request without tools. The secondary parser can accept an answer embedded in contradictory prose. Audit a blinded sample before classifying those differences as formatting errors.

Start with Qwen. Run a paired two-by-two experiment crossing current versus compact guidance with full versus empty schemas. The empty-schema arms are diagnostic. Then isolate the environment exchange and compare compact guidance with length-matched neutral padding in multiple variants. Padding is an imperfect control. Hold the question last, vary only one component per comparison and record the actual rendered order. Keep the same engine build, slot count, thinking setting, output allowance and sampling configuration. Rotate answer positions and randomize arm order. Use three repeats per case on Colab, with a fresh session and no shared prior facts.

Use held-out questions alongside a diagnostic replay. Include letter-only, number-only, short structured answers and open explanations in multiple languages. Add companion file, recall, denied-write and untrusted-content tasks. Score the complete answer before any extraction. Track exact compliance, independent answer correctness, unnecessary tool calls, missed tools, refusals, contradictions and truncation. Cluster uncertainty by question. An improvement that merely strips explanations or breaks requests for detailed answers fails.

Advance the smallest full-capability variant that improves strict compliance with no material loss in answer correctness, tool completion or language coverage. Require all policy, deletion and branch isolation checks to pass. Recheck at matched concurrency before making latency claims.

## 3. Make history scale without weakening isolation

The optimized exact-ID probe found all 20 first hits at each size. Median time grew from 0.49 ms at 100 messages to 45.87 ms at 10,000 and 603.27 ms at 50,000. Rebuilding 49,999 records took 565.9 seconds. The scale probe was lexical and synthetic. LongMemEval-S measured retrieval separately, with only 290 of 500 hybrid rows saved.

1. Add timers for strict branch construction, missing-index checks, FTS, identifier fallback, vector reads and scoring, fusion, hydration, index writes and rebuild transactions. Record rows visited, bytes read, peak memory and p50/p95. Run release builds at 100, 1k, 10k and 50k with cold reopen and warm queries. Profile rebuild separately.
2. Start with the observed broad reads in rust/crates/memory/src/metadata/episodic.rs. Compare a narrow lineage ID and order lookup with full message loading. Restrict ranking to eligible lineage before applying limits. Load full content only for selected candidates where possible. Preserve exact substring semantics for punctuated IDs. Measure identifier indexing and incremental missing-row tracking independently.
3. Profile per-row rebuild work before batching. Preserve cancellation, concurrent deletion, model identity and crash recovery. Revalidate scrubbed status before returning hits and committing derived data. Defer approximate vector search until profiling justifies it.
4. Replay the complete frozen retrieval set, including the 210 missing hybrid rows, with matched IDs. Report all-source coverage and abstention separately. For end-to-end restart tests, verify target absence from the actual outgoing context before crediting out-of-window recall. Include corrections, sibling branches, Turkish paraphrases and deletion before and after rebuild.

Proposed first performance gate on comparable hardware is at least a twofold improvement at 50k for both median lookup and rebuild, preserving all exact-ID hits, source provenance and privacy invariants. Record regressions on small profiles too.

## Follow-up queue

4. Verify scheduler, notifications and shell denial behavior on Linux with and without a supported sandbox.
5. Recheck fairness with matched answer submission, retry limits, concurrency and tool access. The LFM mini arm returned the literal placeholder ANSWER on 63 of 100 GSM8K items.
