# Search grounding, accuracy and citation quality in open-source search assistants and research agents

Research date: 2026-11-20. Scope: techniques beyond what Piertanova already does (SearXNG/DDG/Wikipedia search, ranking with dedup, trust priors and user domain preferences, numbered findings with separate source evidence, a deterministic post-hoc check on `[n]` markers and Sources lines, and a stop after two unproductive searches).

Note on sourcing: claims marked "(abstract, not re-fetched)" come from well-known arXiv abstracts that were not fetched during this session; the URL is given so they can be checked. Everything else was read from the cited page during this session. Several project READMEs are thin on internals (Perplexica/Vane, GPT Researcher intro, node-DeepResearch README), so the Gaps sections list what still needs a source-code read.

## Query handling: rewriting, decomposition, HyDE, multi-query, follow-up queries

### Takeaway
Every open project inserts at least one LLM step between the user's message and the search engine: one query (local-deep-researcher), a planner that writes several sub-questions (GPT Researcher, STORM), or an agent with a gap-question queue and embedding-based query deduplication (Jina node-DeepResearch). Jina's authors say query expansion is too hard for small models and ended up training a dedicated query-expansion SLM, which suggests a 1.7–4B answering model should not do open-ended expansion unaided. Cheap deterministic aids are a better fit: rewriting follow-ups into standalone queries, dedup against earlier queries, and a fixed set of templated query variants.

### Cited Findings
- local-deep-researcher (LangChain; formerly ollama-deep-researcher) has the local LLM turn the topic into one web search query, summarise the results, then "reflect on the summary to identify knowledge gaps" and write a new query for the gap. — [langchain-ai/local-deep-researcher](https://github.com/langchain-ai/local-deep-researcher)
- Its default model is `llama3.2` (3B in Ollama) via `LOCAL_LLM`. The README warns that DeepSeek R1 7B and 1.5B "have difficulty producing required JSON output", so the project has a fallback mechanism for structured output. — [local-deep-researcher](https://github.com/langchain-ai/local-deep-researcher)
- GPT Researcher: a "planner" agent writes research questions that "together form an objective view" of the task, and "execution" agents gather information for each one. It first builds a domain-specific agent persona from the query, aggregates "over 20 web sources per research", and uses gpt-4o-mini/gpt-4o "only when necessary" (~3 min, ~$0.1 per task). — [GPT Researcher docs](https://docs.gptr.dev/docs/gpt-researcher/getting-started/introduction)
- STORM finds viewpoints by surveying articles on similar topics, then simulates a conversation between a writer and a topic expert grounded in internet sources to produce follow-up questions. Co-STORM adds a moderator that "raises questions based on information not yet used" (EMNLP 2024). STORM supports a SearXNG retriever. — [stanford-oval/storm](https://github.com/stanford-oval/storm)
- Jina DeepSearch (Han Xiao, 2025-02-25): the query rewriter "expands queries to cover more potential answers across different languages, tones, and content formats". The author says small language models are unsuitable for this because it needs multilingual knowledge and real reasoning, not synonym swaps. — [Jina practical guide](https://jina.ai/news/a-practical-guide-to-implementing-deepsearch-deepresearch/)
- Jina deduplicates new queries against earlier ones before and after rewriting. LLM-based dedup was hard to tune, so they switched to jina-embeddings-v3 cosine similarity in memory, which is enough because queries and gap questions number "in the hundreds". No threshold is published. — [Jina practical guide](https://jina.ai/news/a-practical-guide-to-implementing-deepsearch-deepresearch/)
- Jina keeps a gap-question FIFO queue: new sub-questions go to the front and the original question always returns to the back. They rejected recursion because token budgets were hard to split across sub-questions. — [Jina practical guide](https://jina.ai/news/a-practical-guide-to-implementing-deepsearch-deepresearch/); flowchart in [jina-ai/node-DeepResearch](https://github.com/jina-ai/node-DeepResearch)
- In node-DeepResearch, an action that produces nothing new disables itself for the next step: reflect with no new unique questions, search with no new URLs, visit with no new content. — [node-DeepResearch README](https://github.com/jina-ai/node-DeepResearch)
- After their unreleased "re-search" project failed ("search grounding was poor, hallucinations were severe"), Jina trained a query-expansion SLM and built sentence-level fact-checking (g.jina.ai). — [Jina practical guide](https://jina.ai/news/a-practical-guide-to-implementing-deepsearch-deepresearch/)
- Open WebUI's classic web search has Open WebUI decide from prompt analysis whether and what to search. Agentic ("Native") mode, now the default, lets the model decide when to search, which pages to read and when to stop, using `search_web` and `fetch_url` tools. — [Open WebUI agentic search docs](https://docs.openwebui.com/features/chat-conversations/web-search/agentic-search)
- Open WebUI's minimum-bar model list for agentic search is all mid-size or larger models (e.g. Gemma 4 31B, Qwen 3.6 27B). It notes that any recent model with reliable native tool calling is enough. — [Open WebUI agentic search docs](https://docs.openwebui.com/features/chat-conversations/web-search/agentic-search)
- Search-R1 (2025-03, rev. 2025-08) trains Qwen2.5-3B/7B with RL to emit search queries inside step-by-step reasoning. It uses retrieved-token masking and a simple outcome reward, and reports ~41% (7B) and ~20% (3B) relative improvement over RAG baselines on seven QA datasets. — [arXiv 2503.09516](https://arxiv.org/abs/2503.09516)
- HyDE writes a hypothetical answer document with an LLM and retrieves by its embedding instead of the query's ("Precise Zero-Shot Dense Retrieval without Relevance Labels", 2022). (abstract, not re-fetched) — [arXiv 2212.10496](https://arxiv.org/abs/2212.10496)

### Inferences
- The gain from trained searchers (Search-R1: +20% at 3B, half the 7B gain) shows that small models issue weak queries without training. For a prompt-only 1.7–4B setup, a harness-side rewrite step (standalone query from conversation plus date, then dedup against earlier queries in the request) is likely to help more than asking the model to expand.
- Piertanova's "two unproductive searches" rule is a coarse version of node-DeepResearch's per-action disable. A finer rule could block only a search whose query nearly duplicates an earlier one, using the existing loop-guard word-overlap measure or the local embedding model, and still allow a different query.
- HyDE does not apply to Piertanova's web path, because SearXNG is keyword search with no dense retrieval step. It could apply to `knowledge_search` (local RAG), where an embedding index exists.

### Gaps
- No primary source gives Perplexica/Vane's follow-up rephrasing prompt. The README and architecture docs only say "the system classifies the question first" ([Vane architecture](https://github.com/ItzCrazyKns/Perplexica/blob/master/docs/architecture/README.md)). Perplexica has been renamed Vane ([repo](https://github.com/ItzCrazyKns/Perplexica)). Its source would need to be read.
- Morphic and Khoj query handling was not researched (tool-call budget).
- No measured comparison of query rewriting vs none for 1–4B answering models was found.

## Result processing: full pages vs snippets, extraction, chunking, reranking, context size

### Takeaway
Projects split into two camps. Snippet-only modes (Open WebUI agentic `search_web`, local-deep-researcher with `FETCH_FULL_PAGE=false`) leave page reading to an explicit fetch step. Fetch-and-retrieve pipelines (Open WebUI classic, GPT Researcher, Jina) fetch pages, then chunk, rerank or summarise them before the answering model sees them. Jina ranks URLs before fetching, using frequency across results, path depth and a small multilingual reranker. For a small local model with a tight context, ranking before fetching plus a capped, query-relevant excerpt is the transferable pattern.

### Cited Findings
- Open WebUI classic mode "fetches all results, chunks them, runs RAG" and passes top-K relevant fragments. Agentic mode returns snippets directly (no chunking, no vector DB) and gets full page text through `fetch_url`. — [Open WebUI agentic search docs](https://docs.openwebui.com/features/chat-conversations/web-search/agentic-search)
- Open WebUI does not list `search_web` snippets as citations "because nothing has opened those pages yet". Only fetched pages appear in the citations panel. — [Open WebUI agentic search docs](https://docs.openwebui.com/features/chat-conversations/web-search/agentic-search)
- Fetched pages are included whole by default. `WEB_FETCH_MAX_CONTENT_LENGTH` truncates at a character count and appends `[Content truncated...]`. The model's `count` is capped at the admin `WEB_SEARCH_RESULT_COUNT`. — [Open WebUI agentic search docs](https://docs.openwebui.com/features/chat-conversations/web-search/agentic-search)
- Open WebUI's "Bypass Embedding and Retrieval" passes snippets/content without the RAG step. A setup guide recommends both bypasses only for smoke tests and says to turn them off "when answers should use fetched page content and normal retrieval ranking". (Third-party guide, not official docs.) — [simplified.guide](https://www.simplified.guide/open-webui/web-search-enable); setting acknowledged in [Open WebUI docs](https://docs.openwebui.com/features/chat-conversations/web-search)
- local-deep-researcher: `FETCH_FULL_PAGE` defaults to `false` and works only with DuckDuckGo. Each loop summarises results into a running summary rather than keeping raw text. — [local-deep-researcher](https://github.com/langchain-ai/local-deep-researcher)
- GPT Researcher summarises each scraped resource "based on its relevant information" and tracks its source. It scrapes "with javascript support". — [GPT Researcher docs](https://docs.gptr.dev/docs/gpt-researcher/getting-started/introduction)
- Jina reads full pages through Jina Reader and keeps SERP snippets separately as "soundbites". URLs are normalised, already-visited URLs filtered and visits run in parallel with a per-step cap. — [Jina practical guide](https://jina.ai/news/a-practical-guide-to-implementing-deepsearch-deepresearch/)
- Jina's pre-fetch URL score combines (1) frequency: URLs and domains that recur across results get a boost, (2) path structure: common hierarchies score higher, with decay for deeper paths, and (3) semantic relevance from jina-reranker-v2-base-multilingual on title, snippet or anchor text vs the question. — [Jina practical guide](https://jina.ai/news/a-practical-guide-to-implementing-deepsearch-deepresearch/)
- CRAG (2024-01, rev. 2024-10) uses a "lightweight retrieval evaluator" to score retrieved-document quality and pick an action. It adds web search when retrieval is poor and uses "decompose-then-recompose" to keep key information and drop irrelevant text. — [arXiv 2401.15884](https://arxiv.org/abs/2401.15884)
- Memory in Jina DeepSearch is held in context with no vector DB: knowledge items (qa, url, coding, side-info) each carry a references array, plus a step diary and failed attempts. — [Jina practical guide](https://jina.ai/news/a-practical-guide-to-implementing-deepsearch-deepresearch/)

### Inferences
- Piertanova already ranks SERP results. Jina's cross-result frequency signal (a URL or domain returned by several engines or several queries) is cheap and deterministic, and SearXNG already reports multiple engines per result.
- If Piertanova adds page fetching, Open WebUI's rule fits its evidence model: only content actually read counts as citable, and snippets count as weaker evidence. Fetched text for a 4B model should be cut down to query-relevant passages (BM25 or the local EmbeddingGemma over chunks) rather than truncated by characters.
- CRAG's per-document relevance gate maps onto Piertanova's "unproductive search" logic: an evaluator could mark a search unproductive when its results are present but irrelevant, not only when they are new-page-free.

### Gaps
- Not verified this session: GPT Researcher's context compression and embedding-similarity filter internals (the intro page does not describe them), its scraper list, and trafilatura/readability usage across projects.
- No source was found comparing cross-encoder rerankers (bge-reranker-v2-m3 etc.) on web-search snippets for small answering models. The CRAG evaluator's model and size are not in the abstract.

## Citation generation and verification; benchmarks

### Takeaway
Citation support is weak even for strong models: ALCE found that the best models lacked complete citation support 50% of the time on ELI5. Verification with a dedicated NLI model, rather than an LLM judge, is the recurring fix in 2025 papers (VeriCite, Wallat et al.). Training small models with structured attribution can lift faithfulness sharply (RSAT, 1–8B). Correct citations are not the same as faithful ones. For Piertanova, the next step beyond word-overlap checks is a small NLI/entailment check per cited sentence, run on CPU like the embeddings.

### Cited Findings
- ALCE (Gao, Yen, Yu, Chen; EMNLP 2023) is a benchmark scoring fluency, correctness and citation quality, with metrics that correlate strongly with human judgments. "On ELI5, even the best models lack complete citation support 50% of the time." — [arXiv 2305.14627](https://arxiv.org/abs/2305.14627)
- VeriCite (2025-10-13, SIGIR-AP 2025) has three stages: (1) a draft answer whose claims an NLI model verifies, (2) per-document usefulness assessment and evidence extraction, and (3) a refined answer with citations. Tested on four datasets with five open-source LLMs, it "significantly improve[s] citation quality while maintaining the correctness of the answers". — [arXiv 2510.11394](https://arxiv.org/abs/2510.11394). Per search-result summary (not read in full): its ablation shows that removing NLI barely changes correctness but hurts citation quality, and a specific NLI model was preferred over large general LLMs as verifier. — [VeriCite PDF](https://arxiv.org/pdf/2510.11394)
- Wallat et al., "Correctness is not Faithfulness in RAG Attributions" (SIGIR 2025): a citation can be correct (the document supports the claim) without being faithful (the model did not actually rely on it). Uses NLI to measure support. (Search-result summary; PDF not read in full.) — [Wallat et al. 2025](https://staff.fnwi.uva.nl/m.derijke/wp-content/papercite-data/pdf/wallat-2025-correctness.pdf)
- RSAT (arXiv 2605.00199, 2026 preprint) trains 1–8B models (Qwen 2.5, Llama 3) to cite table cells with an NLI-based faithfulness reward. It reports faithfulness rising from ~0.22 to ~0.83 over SFT alone and citation validity ~0.99. These are self-reported numbers on tables, not web text. (Search-result summary.) — [arXiv 2605.00199](https://arxiv.org/abs/2605.00199)
- A 2025 survey covers attribution, citation and quotation in evidence-based generation. — [arXiv 2508.15396](https://arxiv.org/pdf/2508.15396)
- Self-RAG (2023) trains reflection tokens that decide when to retrieve and critique relevance, support and usefulness. The 7B/13B models outperform ChatGPT and retrieval-augmented Llama2-chat on open-domain QA and improve citation accuracy on long-form generation. (abstract, not re-fetched) — [arXiv 2310.11511](https://arxiv.org/abs/2310.11511)
- "Learning to refuse" and grounded attributions for RAG trustworthiness (2024). — [arXiv 2409.11242](https://arxiv.org/pdf/2409.11242)
- node-DeepResearch returns citations as GitHub-flavoured markdown footnotes (`[^1]`). Its flowchart sends a "definitive answer without references" back to the gaps queue rather than accepting it. — [node-DeepResearch](https://github.com/jina-ai/node-DeepResearch)
- Jina separates answer generation from answer evaluation. For each new question it first picks the evaluation criteria for that question type, then checks each criterion in its own few-shot prompt, and the answer passes only if all pass. — [Jina practical guide](https://jina.ai/news/a-practical-guide-to-implementing-deepsearch-deepresearch/)
- FRAMES (2024-09, NAACL 2025): multi-hop questions that need several sources. Accuracy is 0.40 without retrieval and 0.66 with a multi-step retrieval pipeline (a gain of over 50%). — [arXiv 2409.12941](https://arxiv.org/abs/2409.12941)
- BrowseComp (2025-04) has 1,266 hard-to-find, entangled questions. OpenAI calls SimpleQA "saturated" by models with fast browsing, so it no longer separates agents well. simple-evals is no longer updated. — [OpenAI BrowseComp](https://openai.com/index/browsecomp/); [arXiv 2504.12516](https://arxiv.org/pdf/2504.12516); [openai/simple-evals](https://github.com/openai/simple-evals)
- A secondary summary cites LiveBrowseComp finding that agents could answer up to 44.5% of BrowseComp without browsing, which suggests contamination. (Secondary source; primary not located.) — [aiwiki BrowseComp](https://aiwiki.ai/wiki/browsecomp)
- SimpleQA (2024) has 4,326 short fact questions and grades correct / incorrect / not attempted, so it rewards abstention over wrong answers. (abstract, not re-fetched) — [arXiv 2411.04368](https://arxiv.org/abs/2411.04368)

### Inferences
- Piertanova's citation check only appends. A cheap upgrade path, in order of cost: (a) per-sentence lexical support for each `[n]`, comparing the sentence with source n's snippet; (b) a small CPU NLI cross-encoder for sentences whose lexical support is ambiguous, flagging unsupported citations in the visible note; (c) a VeriCite-style refine pass only in `deep` effort.
- The Wallat distinction matters for a 4B model that often cites from habit: overlap-based Sources lines show correctness at best, not that the model used the source.
- For evals: SimpleQA-style "not attempted" grading and FRAMES-style multi-hop items fit Piertanova's `rust/evals` harness better than BrowseComp, which is far beyond 4B models and partly contaminated.

### Gaps
- No published ALCE, FRAMES or SimpleQA numbers were found for 1.7–4B prompt-only models with web search. The search for a 4B search agent with SimpleQA/BrowseComp results found none. Open agents that report them (Tongyi DeepResearch, 30.5B total / 3.3B active; OpenSeeker ~30B, BrowseComp 29.5%) are larger. — [Alibaba-NLP/DeepResearch](https://github.com/Alibaba-NLP/DeepResearch); [arXiv 2603.15594](https://arxiv.org/pdf/2603.15594v1)
- VeriCite's NLI model, datasets and numbers are not in the abstract. The full paper was not read.

## Iterative research loops: when to search again, sufficiency checks, stopping

### Takeaway
Stopping criteria in open agents are simple: a fixed loop count (local-deep-researcher, default 3), a token budget plus a maximum number of rejected answers (Jina), and per-action "nothing new" disabling. Sufficiency is judged by a separate evaluator pass (Jina) or a reflect-on-summary step (local-deep-researcher). Every agent has a forced-answer fallback ("beast mode") so the run never ends empty.

### Cited Findings
- local-deep-researcher loops a user-set number of times: `MAX_WEB_RESEARCH_LOOPS`, default `3`. Each loop runs query → search → update running summary → reflect for knowledge gaps → new query. The output is a markdown summary listing all sources. — [local-deep-researcher](https://github.com/langchain-ai/local-deep-researcher)
- Jina loops while token use is under budget and bad attempts are within a maximum (values not published). A rejected answer disables `answer` for the next step, and `visit` is disabled when memory holds no URLs. — [Jina practical guide](https://jina.ai/news/a-practical-guide-to-implementing-deepsearch-deepresearch/)
- Beast mode: when bad attempts reach the maximum (or the budget is exceeded, per the README flowchart), all other actions are disabled and an answer-only schema forces a final answer. — [Jina practical guide](https://jina.ai/news/a-practical-guide-to-implementing-deepsearch-deepresearch/); [node-DeepResearch](https://github.com/jina-ai/node-DeepResearch)
- A non-definitive answer is stored as a "bad attempt" and the context is reset. A definitive answer to a sub-question becomes intermediate knowledge. — [node-DeepResearch](https://github.com/jina-ai/node-DeepResearch)
- CRAG decides from the evaluator's confidence whether retrieved documents are enough or whether to go to web search. — [arXiv 2401.15884](https://arxiv.org/abs/2401.15884)
- Open WebUI agentic mode leaves when to stop entirely to the model. — [Open WebUI agentic search docs](https://docs.openwebui.com/features/chat-conversations/web-search/agentic-search)

### Inferences
- Piertanova already matches the beast-mode idea (`tool_choice: none` after skips or on the last turn) and the nothing-new disable. What it lacks is a sufficiency check that is separate from the answer. One option for `deep` effort: a tiny constrained-output evaluator turn ("does the evidence answer: yes/no/missing X") that either yields one gap query or proceeds. This mirrors Jina's split between answering and evaluating, which suits small models better than asking one turn to do both.
- local-deep-researcher's default of 3 loops on a 3B model is a reasonable empirical ceiling for `deep` with 1.7–4B models. No study backs a specific number.

### Gaps
- No study was found measuring the optimal number of search iterations for small models. Jina's budget and bad-attempt values are unpublished.

## Freshness, dates and conflicting sources

### Takeaway
Little primary material was found. Jina names freshness as a reason to expand queries and as an evaluation dimension in its codebase, but the fetched guide does not detail it. No project documentation found describes explicit conflict resolution between sources.

### Cited Findings
- Jina's guide does not list freshness or plurality as named evaluation types. Those names come from node-DeepResearch's code and were not verified this session. The guide only says criteria are chosen "based on question type". — [Jina practical guide](https://jina.ai/news/a-practical-guide-to-implementing-deepsearch-deepresearch/)
- Jina's URL ranking boosts URLs that recur across multiple sources, an implicit corroboration signal. — [Jina practical guide](https://jina.ai/news/a-practical-guide-to-implementing-deepsearch-deepresearch/)
- FRAMES questions require combining information from multiple sources, which indirectly tests cross-source synthesis. — [arXiv 2409.12941](https://arxiv.org/abs/2409.12941)

### Inferences
- Piertanova already injects the date each request. A deterministic aid would add the current year to queries with time-sensitive cues ("latest", "current", "price", "who is the CEO") and pass SearXNG's `time_range` parameter for those. It could also surface the page date in each numbered finding so the model can prefer newer sources. This is not tested in any source found.
- For conflicts, the cheapest approach that matches the evidence is to tell the model, when findings disagree on a number or date, to report both with their citations rather than choose. Cross-result frequency (Jina) can break ties.

### Gaps
- No primary source found on date filtering in Perplexica/Vane, Morphic, Khoj, Open WebUI or GPT Researcher, and none on conflict-handling prompts or their measured effect. A source-code read of node-DeepResearch's evaluator (`freshness` criterion) is the most promising next step.
