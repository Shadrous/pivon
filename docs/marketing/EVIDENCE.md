# Evidence ledger

These are internal evaluations. Keep each result with its scope. The earlier studies use different builds and cannot be combined into an overall reliability percentage.

## What a supporter can verify

| Observation | What was measured | Limit |
|---|---|---|
| Both models completed six held-out desktop chores each. | LFM3 1.7B and Qwen3.5 4B on disposable Linux profiles. The separate original ten chores scored 7/10 and 9/10. | Small, historical task sets. No current-build rerun or macOS GUI claim. |
| After restart both models passed six of six retrieval checks. | The cases included abstention and deletion. Both passed branch separation and deletion checks before and after rebuilding. | Strict source-grounded answers passed 4/6 on LFM and 3/6 on Qwen. Some targets were still in context. |
| The optimized index found the target first on 60 of 60 exact-ID probes. | A synthetic 50k-record branch, three rounds of 20 probes. The old implementation also found all 60. Deleted IDs stayed absent. | A speed improvement with preserved exact-match retrieval. It does not measure natural-language recall. |
| A 49,999-record full-text rebuild took 4.07–4.77 seconds in two optimized runs. | The single earlier control took 411 seconds on the Colab host. The rebuild skipped redundant per-row deletes after clearing the index transactionally. | One control and two optimized runs. Host load overlapped other work. No consumer-device speed promise. |

Detailed records are in [chores, restart and LongMemEval](../AGENT_COMPARISON.md#real-chores-and-memory) and [index experiments](../PROMPT_AND_MEMORY_RESULTS.md). In the LongMemEval-S retrieval adaptation, lexical search returned at least one relevant session for 447 of 470 positive questions and all needed sessions for 359. Hybrid search covered a different subset. Do not label those figures answer accuracy.

## A narrowly scoped product improvement

In a [paired file check](../FILE_RESPONSE_FORMAT.md), Qwen went from 18/25 to 25/25 exact replies and LFM from 23/25 to 25/25. Each set contained five previously investigated cases and 20 fresh records on the same templates. Both models passed the 20 fresh cases after the change. The sample covers five languages and two file operations, code lookup and addition. One separate explanation missed the requested sentence count. Avoid treating 25/25 as a general compliance guarantee.

## Why the agent comparison needs care

A production Pivon CLI configuration and a restricted mini-swe-agent 2.4.6 adapter each attempted 200 cases per model with thinking enabled. The sample combined 120 public questions, 40 file tasks and 40 synthetic paired questions. Hardware was a Colab L4. Pivon used additional guidance through the ordinary system prompt setting.

| Model | Pivon strict | Adapted mini strict | Pivon after extraction | Adapted mini after extraction |
|---|---:|---:|---:|---:|
| LFM3 1.7B | 177/200 | 148/200 | 177/200 | 148/200 |
| Qwen3.5 4B | 172/200 | 188/200 | 182/200 | 188/200 |

The second scoring method was developed after inspecting misses and is diagnostic. Mini returned 36 empty LFM answers. Pivon and mini each scored 148 on the other 164. The LFM latency difference includes that adapter's submission behavior. Avoid a head-to-head marketing headline. The eight-case Bonsai pilot is a compatibility check only.

See the [paired report](../DIRECT_TOOL_DIAGNOSIS.md), [case audit](../QWEN_AND_BONSAI.md) and [file response check](../FILE_RESPONSE_FORMAT.md). The most useful next evidence would be repeatable product tasks on independently operated consumer devices.
