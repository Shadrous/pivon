# CPU runtime footprint for a tiny (2M–150M) decision model in a Rust desktop app

Research date: 2026-11-20. Scope: in-process CPU-only inference on Windows x64 and macOS arm64, with load on demand and unload on sleep. Many sources give no run date; that is noted where it matters. Numbers from single-author or vendor posts are flagged.

## Rust runtimes compared: ort, candle, tract, burn, model2vec-rs, fastembed-rs, rust-bert, linfa

### Takeaway
For a transformer encoder on CPU, ONNX Runtime through `ort` is clearly the fastest Rust option, roughly 1 ms per short query on Apple Silicon versus about 8 ms for candle. Its cost is a separate native library of about 10–14 MB plus extra build and packaging work. For a static-embedding (Model2Vec) classifier, `model2vec-rs` is pure Rust and loads in about 24 ms. It also processes hundreds of thousands of texts per second on one thread, so it avoids the runtime-size question entirely.

### Cited Findings
- **ort (ONNX Runtime bindings):** the current crate is 2.0.0-rc.15, wrapping ONNX Runtime v1.31.0. It is dual-licensed Apache-2.0/MIT. The README says it supports "other pure-Rust runtimes", such as alternative backends. — [pykeio/ort GitHub](https://github.com/pykeio/ort)
- **ort linking options:** `load-dynamic` loads the ONNX Runtime library at runtime from `ORT_DYLIB_PATH`, with no link-time dependency; the docs call it "heavily recommended" because it avoids shared-library problems. An older README note says static builds "drastically reduce binary size" and are recommended for release builds. However, building ONNX Runtime from source is slow, and Microsoft does not recommend static linking. — [ort docs on docs.rs (1.x README)](https://docs.rs/crate/ort/1.14.2/source/README.md); [ort 2.0 lib.rs](https://docs.rs/crate/ort/latest/source/src/lib.rs). (The ort.pyke.io linking page returned 403 to fetch, so the current 2.0 wording could not be checked.)
- **ort alternative backends:** the ort docs list the pure-Rust backends ort-candle and ort-tract behind the same API. — [ort features](https://docs.rs/crate/ort/latest/features)
- **ONNX Runtime library size:** I found no official per-DLL figure. A DirectML `onnxruntime.dll` on Hugging Face is 14.1 MB (version unknown), and a third-party Windows x86_64 build is 9.97 MB. The official 1.22.1 win-x64 zip is 73.7 MB and the NuGet package is 121.5 MB, but both include extra files. The 1.23.1 macOS x86_64 tarball is 11.7 MB. — [HF runtime-dml](https://huggingface.co/Scrybl/runtime-dml/blob/main/onnxruntime.dll); [HF onnxruntime-libs](https://huggingface.co/csukuangfj/onnxruntime-libs/tree/ada02a0bc164728e4aab356489afa0290deb6fdf); [SourceForge mirror v1.22.1](https://www.sourceforge.net/projects/onnx-runtime.mirror/files/v1.22.1); [SourceForge mirror v1.23.0](https://www.sourceforge.net/projects/onnx-runtime.mirror/files/v1.23.0)
- **ONNX Runtime reduced/minimal builds:** a reduced-operator config limits the build to the kernels your model uses. `--minimal_build` loads only the ORT model format, not .onnx, and MinSizeRel gives the smallest binary. An Android arm64 transformer build went from about 27 MB to 11 MB uncompressed (a third-party figure, Android `.so`, not a Windows DLL). — [ORT custom build docs](https://onnxruntime.ai/docs/build/custom.html); [reduced operator config](https://onnxruntime.ai/docs/reference/operators/reduced-operator-config-file.html); [third-party size write-up](https://theneuralbase.com/onnx/learn/intermediate/size-optimization-minimal-build/)
- **Head-to-head latency, all-MiniLM-L6-v2 on Apple M4 Max (single-author benchmark, 2026, unverified):**

  | Backend | ms p50, batch 1, short input | embeddings/s, batch 32, short | embeddings/s, batch 32, long |
  |---|---|---|---|
  | ort fp32, 8 threads | 1.10 | 3,052 | 261 |
  | fastembed | 1.71 | 2,849 | 315 |
  | candle, 8 threads | 8.15 | 603 | 31 |
  | llama-cpp-2 (Metal, uses the GPU) | 1.26 | 9,676 | 948 |

  The page reports no memory or load-time figures. — [jerrythomas/rust-embedding-bench](https://github.com/jerrythomas/rust-embedding-bench)
- **Candle vs ONNX Runtime in production (Manticore Search, published 2026-06-25, vendor post):** on all-MiniLM-L12-v2 with a 16-core/32-thread machine, switching from Candle to ORT gave about a 14× average speedup. Single-insert latency fell from over 200 ms to about 14 ms. With 1 thread and batch 1, ORT ran at 72 docs/s (about 14 ms each). Their settings were Level3 graph optimisation, intra-op spinning off, and approximate GELU. On Windows they wrap `Run()` in a Mutex because of an ORT threading issue. — [Manticore blog](https://manticoresearch.com/blog/onnx-embeddings-speedup)
- **tract:** pure Rust, and it passes about 85% of the ONNX backend tests. The repo ships a BERT example but publishes no latency figures. — [sonos/tract](https://github.com/sonos/tract). One crate's docs say tract is "typically 2–4× slower than ORT" on CPU (not measured there). Its reason for using tract is that Microsoft does not publish ORT for some targets, such as musl and wasm. — [blazen-embed-tract](https://docs.rs/crate/blazen-embed-tract/0.5.3). A third-party project measured tract at 267 crates and 16 MB, which it keeps out of the host binary by loading it with dlopen. — [imazen/zentract](https://github.com/imazen/zentract)
- **model2vec-rs (MIT):** on potion-base-8M, Apple M3 Pro, the model loads in 24 ms (Python takes 436 ms). Throughput is 575K texts/s on one thread and 2.60M texts/s on all cores. Float32 output matches Python to within 3e-7. It loads safetensors in f32, f16 and i8. Int8 models stay int8 in memory, and `quantize_int8` can convert at load time, using "a quarter of the memory" with cosine similarity above 0.9998 to f32. Constructors include `from_bytes`, `from_borrowed` and `from_borrowed_i8`. Features: default `onig` tokenizer and HF Hub download; `local-only` turns downloads off; `fancy-regex` is an alternative tokenizer backend; Rayon handles parallelism. Benchmark versions: model2vec-rs 0.4.0, Rust 1.99.1, no run date given. — [MinishLab/model2vec-rs](https://github.com/MinishLab/model2vec-rs)
- **fastembed:** sits on ORT and uses Qdrant's pre-optimised ONNX models; in the M4 Max benchmark above it is close to raw ort. — [rust-embedding-bench](https://github.com/jerrythomas/rust-embedding-bench)
- **llama.cpp for small encoders:** `llama-server --embeddings` with `--pooling none|mean|cls|last|rank` serves BERT-family GGUF models (BGE, MiniLM, Nomic, Gemma embeddings). `rank` is for rerankers, though I found no clear launch docs for them. One issue reports `/v1/embeddings` returning 501 on some later builds. — [llama.cpp embeddings guide (mintlify)](https://mintlify.com/ggml-org/llama.cpp/inference/embeddings); [llama.cpp issue #15406](https://github.com/ggml-org/llama.cpp/issues/15406)

### Inferences
- **Recommended path (the best size/latency trade-off):** a Model2Vec static-embedding model plus a tiny linear or MLP head, run with `model2vec-rs` and `local-only`, with no ONNX Runtime at all. It adds only pure-Rust code (tokenizers, safetensors, ndarray, rayon), loads in tens of ms and runs in microseconds per short input. It uses no GPU and needs no extra DLL in the Windows release allowlist.
- **If a contextual encoder is needed** (MiniLM-class, about 22–33M params), use `ort` with `load-dynamic` and ship `onnxruntime.dll`/`libonnxruntime.dylib` (about 10–14 MB) beside the exe. This avoids static-linking build pain, but it adds one more file to Piertanova's release/MSIX allowlists. Expect about 1–15 ms per query on 1–8 threads.
- Candle is about 7× slower than ORT on encoders, though still fine for one 20-token query (under 10 ms on M4 Max). It is pure Rust with no DLL, so it is a reasonable choice if one-off latency under about 20 ms is enough.
- Piertanova already ships llama.cpp, so a GGUF encoder could run in the existing CPU embedding `llama-server` (the same pattern as EmbeddingGemma). That avoids a new runtime but costs an extra process, a startup round-trip and HTTP per call. For a sub-millisecond decision path, in-process is clearly better.
- I found no current benchmarks for burn, rust-bert or linfa for this use case. rust-bert depends on libtorch, which is hundreds of MB, so it is unsuitable for a low-end target. linfa is classical ML (logistic regression, SVM), which suits only the classification head on top of embeddings.

### Gaps
- No measured binary-size delta for adding `ort`, candle, tract or burn to a Rust exe, and no official `onnxruntime.dll` size for 1.31. Measure with `cargo bloat` and by checking the stripped release size.
- No independent cold-load time or RAM-beyond-weights numbers for ort, candle or tract with small encoders.
- No Windows x64 numbers in any benchmark found; all were Apple Silicon or Linux servers.
- burn, rust-bert, linfa: no sourced benchmarks found.

## Static embedding inference (Model2Vec): real RAM/latency, memory-mapping

### Takeaway
Model2Vec inference is tokenise, look up rows, then mean-pool. In Rust it runs at about 575K texts/s on one core (a few microseconds per text) and loads in 24 ms. RAM is roughly the size of the embedding matrix, which int8 cuts to about a quarter. Memory-mapping is not documented, though the borrowed-slice constructors suggest it could be built.

### Cited Findings
- 575K texts/s single-thread and 24 ms load for potion-base-8M (M3 Pro). No per-model RAM figure is published. — [model2vec-rs](https://github.com/MinishLab/model2vec-rs)
- Model2Vec models are about 50% of the source model's size, and int8 brings them to about 25% "without loss of performance". — [model2vec on PyPI](https://www.pypi.org/project/model2vec)
- potion-multilingual-128M gives 256-dimensional embeddings distilled from BAAI/bge-m3 (a multilingual model, so it covers Turkish). — [model card](https://huggingface.co/minishlab/potion-multilingual-128m)
- A community int8 build with PCA reduced to 128 dimensions is about 64 MB, keeping the full multilingual vocabulary (unofficial). — [777Radik/potion-multilingual-128M-int8](https://huggingface.co/777Radik/potion-multilingual-128M-int8)
- model2vec-rs has `from_borrowed` and `from_borrowed_i8` constructors, but the README does not mention mmap. — [model2vec-rs](https://github.com/MinishLab/model2vec-rs)

### Inferences
- Size arithmetic (parameters × bytes): potion-multilingual-128M has about 128M parameters (roughly 500k vocab × 256 dims). That is about 512 MB in f32, 256 MB in f16 and about 128 MB in int8, which matches the "25%" claim. PCA to 128 dims halves it again (about 64 MB, consistent with the community build). potion-base-8M is about 32 MB in f32 and about 8 MB in int8.
- **Memory-mapping:** safetensors is a flat header plus raw tensors, so `memmap2` plus `from_borrowed_i8` should let the OS page in only the vocabulary rows actually touched. Resident memory would then stay far below file size for short inputs, and dropping the map returns everything at once. This is unverified: check that `from_borrowed*` does not copy.
- Latency for a 20-token input is dominated by tokenisation (onig regex plus WordPiece/Unigram), not the lookup. Expect tens of microseconds, so threading is irrelevant: use 1 thread and disable Rayon's global pool or use a 1-thread pool.

### Gaps
- No published resident-memory measurement for model2vec-rs.
- No confirmation that model2vec-rs borrowed loading is zero-copy over an mmap.
- No Turkish-specific accuracy numbers for potion-multilingual (that belongs to the model-selection research).

## Quantization for CPU: int8 ONNX, f16/int8 static embeddings, GGUF tiny encoders

### Takeaway
Dynamic int8 quantization of ONNX encoders is not a free win on a laptop CPU. On Apple Silicon it was no faster than fp32 and dropped cosine similarity to 0.961. On x86 with VNNI it can be 2–6× faster, and the accuracy cost ranges from negligible to about 3 points depending on the task. For static embeddings, int8 is near-lossless (cos > 0.9998) and the clear default.

### Cited Findings
- ORT dynamic int8 on Apple M4 Max was the same speed as or slower than fp32 ONNX, with cosine 0.961 against the reference (the only backend below 0.999). The author expects x86 AVX-512 VNNI to do better, but did not test it. — [rust-embedding-bench](https://github.com/jerrythomas/rust-embedding-bench)
- ORT INT8 can be "up to 6x" faster than FP32 on a VNNI machine, with smaller gains on AVX2. Accuracy matched PyTorch INT8 on fine-tuned BERT (exact figures not given in the snippet). — [Microsoft Azure / Medium](https://medium.com:443/microsoftazure/faster-and-smaller-quantized-nlp-with-hugging-face-and-onnx-runtime-ec5525473bb7)
- Intel Neural Compressor dynamic int8: DistilBERT on MRPC lost about 0.07% accuracy with a 2.18× speedup; BERT-large on RTE lost about 3.41% (74.01 to 71.48) with a 2.46× speedup. — [INC validated models](https://intel.github.io/neural-compressor/2.3/docs/source/validated_model_list.html)
- Model2Vec int8 gives cosine above 0.9998 to f32 on potion models. Rust and Python int8 embeddings differ (min cosine 0.27), so int8 outputs are implementation-specific: train the classification head on the same runtime's outputs. — [model2vec-rs](https://github.com/MinishLab/model2vec-rs)
- Firefox's translation student model went from about 798 MB to about 17 MB (quantized, 15.7M params) for a loss of 1.8 BLEU (2022). — [Mozilla Hacks 2022](https://hacks.mozilla.org/2022/06/training-efficient-neural-network-models-for-firefox-translations/)

### Inferences
- "Under 1% loss" holds for easy or small classification tasks but is not guaranteed. Always evaluate int8 against fp32 on the project's own decision eval set.
- On M1 (the test rig), keep encoders fp32, or try static or QDQ quantization rather than dynamic. The Windows RTX-3060-class laptops (Intel/AMD with AVX2, sometimes VNNI) are where int8 encoders may pay off. Measure on both.
- Quantization matters little for the head (a few thousand to a few hundred thousand weights); f32 is fine.
- GGUF via llama.cpp for a classifier gives up in-process control (pooling and head would have to live outside llama-server, or use the `rank` pooling path). It only makes sense if the encoder is reused for RAG.

### Gaps
- No int4 results found for static embeddings.
- No Optimum-specific int8 numbers for MiniLM-class classifiers.
- No measured cost of a second llama-server process (RAM and startup) for a tiny encoder; it could be measured with the existing `engine_bench` example.

## Threading and idle cost

### Takeaway
ONNX Runtime by default spins idle worker threads and uses one intra-op thread per physical core. In a desktop app sharing the CPU with llama.cpp, set intra-op threads to 1–2 and turn spinning off (or bound it with `spin_duration_us`). A Model2Vec path needs no thread pool at all.

### Cited Findings
- ORT default: intra-op threads equal the number of physical cores, with affinity set. Setting an explicit count disables affinity. `allow_spinning` defaults to 1, which is faster but "consumes more CPU, resources, and power". Disable it with `session.intra_op.allow_spinning = "0"` and the inter-op equivalent. — [ORT threading docs](https://onnxruntime.ai/docs/performance/tune-performance/threading.html)
- Newer keys: `session.intra_op.spin_duration_us` (0 disables spinning, a positive value caps it) and `session.intra_op.spin_backoff_max` (default 1; a power of two such as 8 lowers CPU and power). The docs say `spin_duration_us=1000` with `spin_backoff_max=8` was the most consistent in their benchmarks. The inter-op pool exists only in parallel execution mode (the default is sequential). The docs recommend not setting affinity in general. — [ORT threading docs](https://onnxruntime.ai/docs/performance/tune-performance/threading.html)
- The two sources disagree on the default: a 1.22.2 header comment says spinning is disabled by default for client/on-device workloads, while the docs page says the default is 1. — [1.22.2 header (HF mirror)](https://huggingface.co/csukuangfj/ios-onnxruntime/blob/main/1.22.2/onnxruntime.xcframework/Headers/onnxruntime_session_options_config_keys.h); [ORT threading docs](https://onnxruntime.ai/docs/performance/tune-performance/threading.html)
- For power efficiency, the XNNPACK EP docs recommend disabling intra-op spinning and using an intra-op pool size of 1. — [XNNPACK EP docs](https://onnxruntime.ai/docs/execution-providers/Xnnpack-ExecutionProvider.html)
- Manticore runs production with intra-op spinning off; 1-thread batch-1 throughput was 72 docs/s versus 143 docs/s at 8 threads, so 8× the threads gave only 2× the speed. — [Manticore blog](https://manticoresearch.com/blog/onnx-embeddings-speedup)
- Mozilla notes that matrix multiplication is the main CPU bottleneck in its local AI runtime. — [Mozilla blog](https://blog.mozilla.org/en/firefox/firefox-ai/speeding-up-firefox-local-ai-runtime/)

### Inferences
- **Recommended ORT settings for Piertanova:** `intra_op_num_threads = 1` (2 at most), sequential execution, spinning off (`allow_spinning=0`, and `spin_duration_us=0` on newer builds), no affinity. One thread is enough for a 20-token input. It also does not compete with llama.cpp's threads when the chat model runs partly on CPU (MoE experts in RAM or partial offload). Spinning off gives zero idle CPU between calls, which matters for laptop battery.
- Run inference on the existing blocking runtime (`runtime::blocking`), never the UI thread. Serialise calls with a Mutex, since Manticore hit an ORT `Run()` threading issue on Windows.
- For model2vec-rs, avoid Rayon's global pool spinning up all cores (Rayon threads sleep when idle, but creating the pool still allocates one thread per core). Use a dedicated 1-thread pool or encode single inputs directly.

### Gaps
- No measured data on contention between a small ORT session and a concurrent llama.cpp generation, or on laptop power draw.
- Which ORT version (1.31 bundled with ort rc.15) uses which spinning default needs checking against its own header.

## Memory-mapping, lazy load, unload on idle, and how other products handle tiny on-device models

### Takeaway
The products I found ship small models as separately downloaded components, load them in a separate or lazily created context, and accept tens to hundreds of MB while active. A 10–130 MB classifier loaded on first use and dropped at sleep is in line with them.

### Cited Findings
- Firefox Translations: quantized student models of about 17 MB and 15.7M params per language pair (2022). The Bergamot engine (a Marian fork) compiles to Wasm of about 6.5 MB and needs SSE4.1 SIMD. Models are per direction and downloaded per pair. — [Mozilla Hacks 2022](https://hacks.mozilla.org/2022/06/training-efficient-neural-network-models-for-firefox-translations/); [Mozilla Hacks engine post](https://hacks.mozilla.org/2022/06/neural-machine-translation-engine-for-firefox-translations-add-on/); [Firefox source docs overview](https://firefox-source-docs.mozilla.org/_sources/toolkit/components/translations/resources/01_overview.md.txt)
- A recent Firefox perf bug shows the translation inference process at about 203–257 MiB ("tiny" test) and 343–394 MiB ("base") on macOS, with a 15–18% regression flagged. — [Bugzilla 2070617](https://bugzilla.mozilla.org/show_bug.cgi?id=2070617)
- Chrome's on-device classifier (OptGuideOnDeviceClassifierModel): a third-party analysis reports a weights file of about 120 MB on TFLite 2.18, delivered as a Chrome Component and used for scam detection (unofficial). — [HF dejanseo analysis](https://huggingface.co/dejanseo/chrome_models/blob/refs%2Fpr%2F15/OptGuideOnDeviceClassifierModel/CLASSIFIER_MODEL_ANALYSIS.md)
- web.dev suggests 5 MB as a rule of thumb for client-side model download size, and recommends comparing quality against size because smaller models may be accurate enough. — [web.dev client-side AI performance](https://web.dev/articles/client-side-ai-performance)
- LiteRT notes that smaller models use less RAM at runtime, and that pruned models are the same size on disk but compress better. — [LiteRT model optimization](https://developers.google.com/edge/litert/models/model_optimization)

### Inferences
- Lifecycle pattern for Piertanova: keep the classifier as an `Option<Arc<Model>>` owned by `RuntimeCoordinator`, loaded lazily on the first routing decision (24 ms for Model2Vec; ORT session creation is likely tens to hundreds of ms, unmeasured). Drop it when sleep mode stops `llama-server`. With mmap'd safetensors, dropping releases pages at once; with ORT, dropping the `Session` frees its arena, but the dylib stays mapped unless it is unloaded explicitly.
- Fall back to the existing rule-based routing (`core/src/routing.rs`) while the model loads or if it fails, so the model is never on the critical path to a first answer.
- Ship the model as a pinned, SHA-256-checked download, like the existing catalog, rather than embedding it in the exe. Use `include_bytes!` only for very small heads (under about 1 MB).

### Gaps
- No official Apple or Windows documentation found on the footprint of their on-device intent classifiers.
- No VS Code extension data found.
- ORT session creation time and arena release behaviour on drop were not measured in any source found.

## Tokenizers and multilingual vocabulary size (Turkish)

### Takeaway
In multilingual small models the vocabulary embedding matrix is the main size cost (over 80% of parameters in some models). Trimming the vocabulary to the target languages (for example, the top 40k tokens per language) removes most of it with little or no loss. The `tokenizers` crate pulls in C/C++ code by default (onig, esaxx); turn the defaults off for a lean build.

### Cited Findings
- In multilingual LMs the embedding matrix can exceed 80% of parameters (mT5 has a 250k vocab against T5's 50k). Vocabulary trimming deletes tokens not used for the target language. — [Ushio et al. 2023, Efficient Multilingual LM Compression](https://arxiv.org/abs/2305.15020v1)
- Restricting the vocabulary to the top 40k most frequent tokens per target language caused "no measurable performance loss" in encoder compression for low-resource languages (2025). — [arXiv 2505.16956](https://arxiv.org/pdf/2505.16956)
- TextPruner prunes XLM-R by keeping only tokens seen in each language's training data. — [TextPruner](https://arxiv.org/pdf/2203.15996). Keeping only the XLM-R rows that overlap a 34k domain tokenizer cost about 1.77% on XNLI. — [arXiv 2509.15380](https://arxiv.org/pdf/2509.15380). CINO cut the vocabulary from 274,701 to 135,359 tokens by removing tokens absent from its corpus, giving 68% of XLM-R-base's size. — [CINO](https://arxiv.org/pdf/2202.13558)
- `tokenizers` 0.23.1 default features are `progressbar` (indicatif), `onig` (C regex, onig 6.5.1) and `esaxx_fast` (C++ via esaxx-rs). `fancy-regex` is the pure-Rust regex option used for wasm builds. — [tokenizers Cargo.toml](https://docs.rs/crate/tokenizers/0.23.1/source/Cargo.toml); [lib.rs features](https://lib.rs/crates/tokenizers/features)
- model2vec-rs uses `onig` by default with `fancy-regex` as an alternative. — [model2vec-rs](https://github.com/MinishLab/model2vec-rs)

### Inferences
- For a Turkish+English decision model, trimming a bge-m3-derived vocabulary (about 250k tokens) to the tokens actually seen in a Turkish+English corpus (likely 30–60k) would shrink potion-multilingual-128M from about 128 MB (int8) to roughly 8–16 MB int8 at 256 dims. This is arithmetic, not measured. Model2Vec can do this at distillation time by passing a custom vocabulary.
- Unigram (SentencePiece, used by XLM-R/bge-m3) and WordPiece tokenizers both work in the `tokenizers` crate. Use `default-features = false` with `fancy-regex` (or `onig` if speed matters) and drop `progressbar` and `esaxx_fast`; esaxx is needed only for training Unigram, not inference (an inference from the feature names, not verified). Piertanova likely already links a tokenizer through other paths, so the marginal size could be zero.
- Tokeniser JSON for a 250k vocabulary is itself several MB to tens of MB on disk; trimming shrinks it too.

### Gaps
- No measured binary-size or compile-time delta for `tokenizers` with and without `onig`/`esaxx_fast`; measure with `cargo bloat`.
- No measured `tokenizers` encode latency for a 20-token input.
- No Turkish-specific trimming results (morphologically rich languages may need more of the vocabulary kept).
