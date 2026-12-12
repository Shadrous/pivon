# Pi-inspired tool selection and the LFM submission failure

12 December 2026 · Colab L4 · follow-up to [the architecture comparison](ARCHITECTURE_COMPARISON.md)

## What the original result measured

The original LFM K score stands at 23/60 against adapted mini’s 40/60. K combined native Pivon tools, a concise instruction and a mandatory typed answer in an experimental turn loop. The integrated app does not require that action. The failure was partly introduced by our experiment.

Of 60 K attempts, 23 were correct, nine submitted a wrong answer and 28 failed the submission protocol. The 32 valid submissions are a selected subset. Scoring only those would remove the hardest failures. No answers were recovered or regraded.

- All 39 attempts that used a native operation began with knowledge_search. The tool searches indexed project material. These questions supplied no relevant project corpus. There were file reads on 34 questions. Of the 39, seven were correct. Of the other 21, sixteen were correct. Harder questions may elicit more searches.
- The 23 attempts with find_skills were exactly the 23 attempts with an approval denial. The archived event list lacks an explicit per-denial tool link, so this is co-occurrence. Every denied attempt failed submission. The five other invalid attempts all reached the eighth request.
- In [turn_loop.rs](../rust/crates/core/src/engine/turn_loop.rs), a rejection sets user_denied_mutation. On the next turn that flag, the loop guard or reaching the turn limit triggers answer_now. The request asks for text and sets tool_choice to none or removes tools on rescue. The experimental patch still told the model to submit via a tool and bailed on an empty call list when answer_now was true, before normal finalization. A valid text response could therefore be discarded. The historical logs cannot establish what those discarded answers said.
- The original sample included only anatomy (4/20 correct, 14 invalid) and astronomy (19/40 correct, 14 invalid). Mini scored 10/20 and 30/40 respectively. Subject joins were verified against prompt SHA-256 hashes. The earlier report’s MMLU result should be interpreted as this narrow slice.

## What we borrowed from Pi

Pi’s [prompt builder](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/src/core/system-prompt.ts) defaults to four coding tools and builds instructions from the selected tools. Its [agent loop](https://github.com/earendil-works/pi/blob/main/packages/agent/src/agent-loop.ts) can finish on an ordinary assistant response once no calls or pending work remain. The useful ideas for Pivon are a small active set of fully typed operations and a coherent way to finish. A single command string is a different design.

The experiment used real Pivon Send with a disposable Rust patch. The four native operations were read_file, list_dir, ripgrep_search and compute. They were fixed for every task, retained native descriptions and required no language or benchmark detection. This is a restricted diagnostic interface. It does not provide full access to memory, skills, scheduling, writes or other Pivon features. No Pi binary was benchmarked. No production policy or approval requirement changed.

## Controlled run

LFM3 1.7B Q8_0, llama.cpp b12387, thinking off, three workers. Each worker ran every variant in randomized order for its assigned questions in separate sessions. The first 24 shuffled MMLU cases from rows 300–399 cover 23 astronomy questions and one business ethics question. Six new GSM8K cases and six fresh memo tasks check for obvious regressions. Grading uses full trimmed equality and counts failures. No new mini comparison. Cases are exploratory and the subject mix differs from the earlier holdout.

- A uses integrated Send. V limits visible operations to four with ordinary completion.
- K reproduces the old experimental contract. T keeps all native tools and the same concise typed-answer instruction on normal turns. It drops the incompatible instruction on forced turns and passes text through native finalization.
- U combines T with the four-operation interface. U versus T tests tool breadth. U versus V changes both the instruction and submission mechanism. The typed action still uses an experimental early return on ordinary turns.

| Variant | MMLU /24 | GSM8K /6 | Files /6 | Total /36 | Median time, all | Decoded, all |
|---|---:|---:|---:|---:|---:|---:|
| A integrated | 13 | 6 | 3 | 22 | 2.44 s | 10,080 |
| K original typed | 16 | 6 | 6 | 28 | 3.40 s | 8,020 |
| T corrected typed | 17 | 6 | 6 | 29 | 5.06 s | 14,894 |
| U four operations + corrected typed | 22 | 6 | 5 | 33 | 4.72 s | 20,176 |
| V four operations + ordinary completion | 8 | 6 | 4 | 18 | 3.81 s | 11,340 |

**The protocol conflict is reproducible.** All four K failures had a denial, a forced text turn, zero calls on that turn and 95 bytes of text rejected by the adapter. T had no invalid submissions. Its six denied cases still all failed strict grading. Five answers discussed missing evidence and one supplied the wrong letter. Fixing submission alone gained only one net MMLU answer (three wins, two losses). A denial can derail the task before formatting becomes relevant.

**The strongest combination still wastes work.** U beat T on five MMLU items and lost none (two-sided exact paired p = 0.0625). It beat V on 14 and lost none (p = 0.000122). These exploratory comparisons are unadjusted. The benefit of reducing tool breadth alone remains uncertain. U kept descriptions and cut median MMLU first-request tokens from T’s 3,872 to 1,570. Yet 19/24 questions still triggered operations, including 27 ripgrep_search calls and 14 directory listings in total. U used 18,006 MMLU decoded tokens versus T’s 13,307 and its median MMLU latency rose from 5.72 to 6.90 seconds. One U question alone consumed 7,002 decoded tokens. U also failed submission on one Turkish lookup after reading the file.

## Decision

Keep the correction in the experimental runner. Carry the four-operation hybrid forward as a research candidate. A fixed reduction would hide important capabilities and has no demonstrated speed advantage. Do not roll it out as a product default.

Next, compare U against an otherwise identical arm with a short system instruction that permits answering from the supplied information and reserves local searches for tasks that need local evidence. Check the active tool descriptions and any grounding instructions together. Measure operation-free accuracy, file reads on self-contained questions, denials, time, decoded tokens and successful use of real memory and project evidence. Use subject-balanced fresh data, multiple languages and both models. For a product trial, provide policy-checked access to the remaining tools on demand and route typed answers through normal safety, streaming and persistence handling. Keep the user’s Answer Now button independent of this internal submission mechanism.

## Audit

The sibling pivon-evals repository contains scripts/pi-2026-12-12 and reports/pi-2026-12-12. The latter includes per-attempt and per-request metrics, final-turn flags, operation sequences, subject checks and checksums. The private archive holds the original JSONL and traces. All 180 attempts and 473 requests were accounted for, with matched question hashes and no missing request metrics. The three workers each emitted an active inference lease error on shutdown after saving 60 results. The launcher did not propagate those child exit codes. Treat shutdown as an open lifecycle issue. Colab termination was verified. No model ran locally.
