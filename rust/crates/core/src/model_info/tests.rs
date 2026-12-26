use super::*;
use std::io::Cursor;

/// Minimal GGUF v3 writer for tests.
#[derive(Default)]
pub(crate) struct GgufBuilder {
    kv: Vec<u8>,
    kv_count: u64,
    tensors: Vec<(String, u64, u32)>,
}

impl GgufBuilder {
    fn key(&mut self, key: &str, kind: u32) {
        self.kv.extend((key.len() as u64).to_le_bytes());
        self.kv.extend(key.as_bytes());
        self.kv.extend(kind.to_le_bytes());
        self.kv_count += 1;
    }

    pub(crate) fn str(mut self, key: &str, value: &str) -> Self {
        self.key(key, 8);
        self.kv.extend((value.len() as u64).to_le_bytes());
        self.kv.extend(value.as_bytes());
        self
    }

    pub(crate) fn f32(mut self, key: &str, value: f32) -> Self {
        self.key(key, 6);
        self.kv.extend(value.to_le_bytes());
        self
    }

    pub(crate) fn bool(mut self, key: &str, value: bool) -> Self {
        self.key(key, 7);
        self.kv.push(value as u8);
        self
    }

    pub(crate) fn u32(mut self, key: &str, value: u32) -> Self {
        self.key(key, 4);
        self.kv.extend(value.to_le_bytes());
        self
    }

    pub(crate) fn bools(mut self, key: &str, values: &[bool]) -> Self {
        self.key(key, 9);
        self.kv.extend(7u32.to_le_bytes());
        self.kv.extend((values.len() as u64).to_le_bytes());
        self.kv.extend(values.iter().map(|&v| v as u8));
        self
    }

    pub(crate) fn u32s(mut self, key: &str, values: &[u32]) -> Self {
        self.key(key, 9);
        self.kv.extend(4u32.to_le_bytes());
        self.kv.extend((values.len() as u64).to_le_bytes());
        for value in values {
            self.kv.extend(value.to_le_bytes());
        }
        self
    }

    /// A long string array, like a tokenizer vocabulary.
    pub(crate) fn tokens(mut self, count: u64) -> Self {
        self.key("tokenizer.ggml.tokens", 9);
        self.kv.extend(8u32.to_le_bytes());
        self.kv.extend(count.to_le_bytes());
        for _ in 0..count {
            self.kv.extend(1u64.to_le_bytes());
            self.kv.push(b'a');
        }
        self
    }

    pub(crate) fn tensor(mut self, name: &str, bytes: u64) -> Self {
        self.tensors.push((name.to_string(), bytes, 0));
        self
    }

    pub(crate) fn tensor_typed(mut self, name: &str, bytes: u64, ggml_type: u32) -> Self {
        self.tensors.push((name.to_string(), bytes, ggml_type));
        self
    }

    /// Header bytes and the total file size the tensors imply.
    pub(crate) fn build(self) -> (Vec<u8>, u64) {
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend((self.tensors.len() as u64).to_le_bytes());
        out.extend(self.kv_count.to_le_bytes());
        out.extend(&self.kv);
        let mut offset = 0u64;
        for (name, bytes, ggml_type) in &self.tensors {
            out.extend((name.len() as u64).to_le_bytes());
            out.extend(name.as_bytes());
            out.extend(1u32.to_le_bytes());
            out.extend(16u64.to_le_bytes());
            out.extend(ggml_type.to_le_bytes());
            out.extend(offset.to_le_bytes());
            offset += bytes;
        }
        let data_start = (out.len() as u64).div_ceil(32) * 32;
        (out, data_start + offset)
    }
}

fn parse(builder: GgufBuilder, name: &str) -> ModelInfo {
    let (bytes, total) = builder.build();
    read_gguf(Cursor::new(bytes), total)
        .unwrap()
        .into_model_info(Path::new(name), total)
        .unwrap()
}

/// The Gemma 4 E2B layout as its GGUF header declares it.
pub(crate) fn gemma_e2b_like() -> GgufBuilder {
    let pattern: Vec<bool> = (0..35).map(|layer| (layer + 1) % 5 != 0).collect();
    let mut builder = GgufBuilder::default()
        .str("general.architecture", "gemma4")
        .str("general.name", "Gemma-4 E2B IT")
        .str("general.size_label", "4.6B")
        .u32("gemma4.block_count", 35)
        .u32("gemma4.context_length", 131072)
        .u32("gemma4.embedding_length", 1536)
        .u32("gemma4.attention.head_count", 8)
        .u32("gemma4.attention.head_count_kv", 1)
        .u32("gemma4.attention.key_length", 512)
        .u32("gemma4.attention.value_length", 512)
        .u32("gemma4.attention.key_length_swa", 256)
        .u32("gemma4.attention.value_length_swa", 256)
        .u32("gemma4.attention.sliding_window", 512)
        .u32("gemma4.attention.shared_kv_layers", 20)
        .bools("gemma4.attention.sliding_window_pattern", &pattern)
        .tokens(5000)
        .tensor("per_layer_token_embd.weight", 1_321_000_000)
        .tensor("token_embd.weight", 226_000_000)
        .tensor("output_norm.weight", 6_144);
    for layer in 0..35 {
        builder = builder.tensor(&format!("blk.{layer}.attn_q.weight"), 30_000_000);
    }
    builder
}

#[test]
fn reads_gemma_layout_with_sliding_window_and_shared_kv_layers() {
    let info = parse(gemma_e2b_like(), "gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf");
    assert_eq!(info.architecture, "gemma4");
    assert_eq!(info.layers, 35);
    assert_eq!(info.trained_context, Some(131072));
    assert_eq!(info.vocab_size, Some(5000));
    assert_eq!(info.quantization.as_deref(), Some("Q4_K_XL"));
    assert_eq!(info.summary(), "Gemma-4 E2B IT · 4.6B · Q4_K_XL");
    // 20 of 35 layers reuse earlier memory; of the 15 that keep their own,
    // layers 4, 9 and 14 are global.
    assert_eq!(info.kv_layers.len(), 15);
    let global: Vec<_> = info
        .kv_layers
        .iter()
        .filter(|l| l.window.is_none())
        .collect();
    assert_eq!(global.len(), 3);
    assert_eq!(global[0].elements_per_token, 1024);
    // Global: 3 × 1024 elements × 2 bytes × 16384 tokens = 96 MiB; sliding:
    // 12 × 512 × 2 × (512 × 4 + 512) tokens = 30 MiB.
    assert_eq!(
        info.kv_bytes(16384, 2.0),
        3 * 1024 * 2 * 16384 + 12 * 512 * 2 * 2560
    );
    // Input embeddings stay in system memory; the tied output head is a
    // device copy of the token table.
    assert_eq!(info.weights.host_input, 1_321_000_000 + 226_000_000);
    assert_eq!(info.weights.output, 226_000_000 + 6_144);
    assert_eq!(info.weights.device_total(), 35 * 30_000_000 + 226_006_144);
    assert!(!info.is_moe());
}

#[test]
fn looped_layers_keep_memory_for_every_pass() {
    let arch = "gemma4";
    let plain = parse(gemma_e2b_like(), "plain.gguf");
    let looped = parse(
        gemma_e2b_like()
            .u32(&format!("{arch}.loop.start"), 4)
            .u32(&format!("{arch}.loop.end"), 6)
            .u32(&format!("{arch}.loop.count"), 3),
        "looped.gguf",
    );
    for (one, many) in plain.kv_layers.iter().zip(&looped.kv_layers) {
        let passes = if (4..6).contains(&one.layer) { 3 } else { 1 };
        assert_eq!(many.elements_per_token, one.elements_per_token * passes);
    }
}

#[test]
fn reads_the_makers_recommended_sampling() {
    let info = parse(
        gemma_e2b_like()
            .f32("general.sampling.temp", 0.1)
            .u32("general.sampling.top_k", 50)
            .f32("general.sampling.penalty_repeat", 1.1),
        "lfm3-like.gguf",
    );
    let sampling = info.recommended_sampling;
    assert!((sampling.temperature.unwrap() - 0.1).abs() < 1e-6);
    assert_eq!(sampling.top_k, Some(50));
    assert!((sampling.repeat_penalty.unwrap() - 1.1).abs() < 1e-6);
    assert_eq!(sampling.top_p, None);
    // Models without the keys leave everything to the server.
    assert!(parse(gemma_e2b_like(), "plain.gguf")
        .recommended_sampling
        .is_empty());
}

#[test]
fn separates_expert_weights_for_mixture_of_experts_models() {
    let mut builder = GgufBuilder::default()
        .str("general.architecture", "qwen3moe")
        .u32("qwen3moe.block_count", 2)
        .u32("qwen3moe.embedding_length", 2048)
        .u32("qwen3moe.attention.head_count", 32)
        .u32("qwen3moe.attention.head_count_kv", 4)
        .u32("qwen3moe.expert_count", 128)
        .u32("qwen3moe.expert_used_count", 8)
        .u32s("qwen3moe.feed_forward_length", &[768, 768])
        .tensor("token_embd.weight", 300)
        .tensor("output.weight", 300);
    for layer in 0..2 {
        builder = builder
            .tensor(&format!("blk.{layer}.attn_q.weight"), 100)
            .tensor(&format!("blk.{layer}.ffn_up_exps.weight"), 1000)
            .tensor(&format!("blk.{layer}.ffn_down_exps.weight"), 1000);
    }
    let info = parse(builder, "Qwen3-30B-A3B-UD-IQ2_M.gguf");
    assert!(info.is_moe());
    assert_eq!(info.quantization.as_deref(), Some("IQ2_M"));
    assert_eq!(info.weights.layer_experts, vec![2000, 2000]);
    assert_eq!(info.weights.layer_dense, vec![100, 100]);
    // Untied output head: the token table stays on the host only.
    assert_eq!(info.weights.output, 300);
    assert_eq!(info.weights.host_input, 300);
    // Head size comes from embedding / heads when not stated: 64.
    assert_eq!(info.kv_layers[0].elements_per_token, 4 * 128);
    assert_eq!(info.feed_forward_max, Some(768));
    assert!(info.summary().contains("8 of 128 experts active"));
}

#[test]
fn quantization_label_ignores_model_names_that_start_with_q() {
    let label = |name: &str| quantization_label(Path::new(name), None, &[]);
    assert_eq!(label("Qwen3-8B-Q8_0.gguf").as_deref(), Some("Q8_0"));
    assert_eq!(label("LFM3-1.7B-Q8_0.gguf").as_deref(), Some("Q8_0"));
    assert_eq!(label("model-f16.gguf").as_deref(), Some("F16"));
    assert_eq!(label("Qwen3-8B.gguf"), None);
    let file_type = GgufValue::Int(15);
    assert_eq!(
        quantization_label(Path::new("Qwen3-8B.gguf"), Some(&file_type), &[]).as_deref(),
        Some("Q4_K_M")
    );
}

#[test]
fn rejects_files_that_are_not_gguf_or_lie_about_their_size() {
    assert_eq!(
        read_gguf(Cursor::new(b"NOPE0000".to_vec()), 8),
        Err(ModelInfoError::NotGguf)
    );
    let mut huge = b"GGUF".to_vec();
    huge.extend(3u32.to_le_bytes());
    huge.extend(u64::MAX.to_le_bytes());
    huge.extend(0u64.to_le_bytes());
    assert!(matches!(
        read_gguf(Cursor::new(huge), 1 << 30),
        Err(ModelInfoError::Corrupt(_))
    ));
    // A string length far beyond the file stops before allocating it.
    let mut long = b"GGUF".to_vec();
    long.extend(3u32.to_le_bytes());
    long.extend(0u64.to_le_bytes());
    long.extend(1u64.to_le_bytes());
    long.extend((1u64 << 40).to_le_bytes());
    assert!(matches!(
        read_gguf(Cursor::new(long), 1 << 30),
        Err(ModelInfoError::Corrupt(_))
    ));
    // Tensors past the end of the file are reported, not trusted.
    let (bytes, total) = GgufBuilder::default()
        .str("general.architecture", "llama")
        .u32("llama.block_count", 1)
        .tensor("blk.0.attn_q.weight", 1_000_000)
        .tensor("blk.0.attn_k.weight", 1_000_000)
        .build();
    assert!(read_gguf(Cursor::new(bytes), total - 1_500_000).is_err());
}

#[test]
fn finds_the_matching_draft_model_beside_the_model() {
    let dir = std::env::temp_dir().join(format!("pivon-draft-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let found = |model: &str| {
        find_draft_companion(&dir.join(model)).map(|draft| {
            let name = draft.path.file_name().unwrap().to_string_lossy();
            (name.into_owned(), draft.spec_type)
        })
    };
    let pair = |name: &str, spec: &str| Some((name.to_string(), spec.to_string()));
    let gemma = "gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf";
    let inkling = "Inkling-2-Mini-GSQ-RCO-Q2_K_XL.gguf";
    for name in [gemma, inkling, "mtp-gemma-4-E4B-it.gguf"] {
        std::fs::write(dir.join(name), b"x").unwrap();
    }
    assert_eq!(found(gemma), None);
    assert_eq!(found(inkling), None);
    std::fs::write(dir.join("mtp-gemma-4-E2B-it.gguf"), b"x").unwrap();
    std::fs::write(dir.join("dspark-Inkling-2-Mini-Q8_0.gguf"), b"x").unwrap();
    assert_eq!(found(gemma), pair("mtp-gemma-4-E2B-it.gguf", "draft-mtp"));
    assert_eq!(
        found(inkling),
        pair("dspark-Inkling-2-Mini-Q8_0.gguf", "draft-dspark")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn reads_mlx_folder_config_with_nested_text_config() {
    let dir = std::env::temp_dir().join(format!("pivon-mlx-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.json"),
        r#"{"model_type":"gemma4","quantization":{"bits":4},
            "text_config":{"num_hidden_layers":4,"hidden_size":1536,
            "num_attention_heads":8,"num_key_value_heads":1,"head_dim":256,
            "sliding_window":512,"num_kv_shared_layers":2,
            "layer_types":["sliding_attention","full_attention","sliding_attention","full_attention"]}}"#,
    )
    .unwrap();
    std::fs::write(dir.join("model.safetensors"), vec![0u8; 1000]).unwrap();
    let info = inspect_model(&dir).unwrap();
    assert_eq!(info.format, crate::engines::ModelFormat::Mlx);
    assert_eq!(info.layers, 4);
    assert_eq!(info.quantization.as_deref(), Some("4-bit"));
    assert_eq!(info.kv_layers.len(), 2);
    assert_eq!(info.kv_layers[0].window, Some(512));
    assert_eq!(info.kv_layers[1].window, None);
    assert!(info.file_bytes >= 1000);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Real header check: set PIVON_GGUF_HEADER to a GGUF (or its first
/// megabytes) and PIVON_GGUF_BYTES to the full file size.
#[test]
fn real_header_parses_when_provided() {
    let Ok(path) = std::env::var("PIVON_GGUF_HEADER") else {
        return;
    };
    let file = std::fs::File::open(&path).unwrap();
    let total = std::env::var("PIVON_GGUF_BYTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| file.metadata().unwrap().len());
    let info = read_gguf(BufReader::new(file), total)
        .unwrap()
        .into_model_info(Path::new(&path), total)
        .unwrap();
    eprintln!(
        "{}: layers {} kv layers {} kv@16k f16 {} MiB, device weights {} MiB, host {} MiB",
        info.summary(),
        info.layers,
        info.kv_layers.len(),
        info.kv_bytes(16384, 2.0) >> 20,
        info.weights.device_total() >> 20,
        info.weights.host_input >> 20
    );
}

/// Qwen3.5-style hybrid: three linear-attention (`ssm_*`) layers for each
/// full-attention layer. Only attention layers keep a KV cache.
#[test]
fn hybrid_recurrent_layers_keep_fixed_state_instead_of_kv() {
    let mut builder = GgufBuilder::default()
        .str("general.architecture", "qwen35")
        .u32("qwen35.block_count", 8)
        .u32("qwen35.embedding_length", 2560)
        .u32("qwen35.attention.head_count", 16)
        .u32("qwen35.attention.head_count_kv", 4)
        .u32("qwen35.attention.key_length", 256)
        .u32("qwen35.attention.value_length", 256)
        .u32("qwen35.ssm.state_size", 128)
        .u32("qwen35.ssm.inner_size", 4096)
        .u32("qwen35.ssm.conv_kernel", 4)
        .u32("qwen35.full_attention_interval", 4)
        .tensor("token_embd.weight", 1_000_000);
    for layer in 0..8 {
        builder = if (layer + 1) % 4 == 0 {
            builder.tensor(&format!("blk.{layer}.attn_k.weight"), 1_000_000)
        } else {
            builder
                .tensor(&format!("blk.{layer}.attn_qkv.weight"), 1_000_000)
                .tensor(&format!("blk.{layer}.ssm_out.weight"), 1_000_000)
        };
    }
    let info = parse(builder, "Qwen3.5-4B-UD-Q4_K_XL.gguf");
    let kv: Vec<u32> = info.kv_layers.iter().map(|layer| layer.layer).collect();
    assert_eq!(kv, [3, 7]);
    // 4 KV heads × (256 + 256) elements per token on each attention layer.
    assert_eq!(info.kv_bytes(1000, 2.0), 2 * 4 * 512 * 1000 * 2);
    // Per server slot: six recurrent layers × 4 bytes × (128 × 4096 + 3 × 8192).
    assert_eq!(info.recurrent_state_bytes, 6 * 4 * (128 * 4096 + 3 * 8192));
}

#[test]
fn quantization_label_recognizes_low_bit_and_ternary_formats() {
    for (name, expected) in [
        ("Ternary-Bonsai-2.5-27B-PTQ1_0.gguf", "PTQ1_0"),
        ("Ternary-Bonsai-2.5-27B-PQ2_0.gguf", "PQ2_0"),
        ("Ternary-Bonsai-2.5-27B-Q2_0.gguf", "Q2_0"),
        ("BitNet-b1.58-2B-TQ1_0.gguf", "TQ1_0"),
        ("BitNet-b1.58-2B-I2_S.gguf", "I2_S"),
        ("Model-IQ1_S.gguf", "IQ1_S"),
        ("Model-IQ2_XXS.gguf", "IQ2_XXS"),
    ] {
        let label = quantization_label(Path::new(name), None, &[]);
        assert_eq!(label.as_deref(), Some(expected), "name={name}");
    }
    for (ftype, expected) in [
        (36, "TQ1_0"),
        (19, "IQ2_XXS"),
        (41, "Q2_0"),
        (128, "PQ2_0"),
        (129, "PTQ1_0"),
        (141, "PQ2_0"),
        (142, "PQ2_0"),
        (143, "PTQ1_0"),
        (144, "PQ1_0"),
    ] {
        assert_eq!(
            quantization_label(Path::new("model.gguf"), Some(&GgufValue::Int(ftype)), &[])
                .as_deref(),
            Some(expected),
            "ftype={ftype}"
        );
    }
}

#[test]
fn gguf_bonsai_quant_detects_ptq1_and_pq2_from_header_even_when_renamed() {
    let dir = std::env::temp_dir().join(format!("pivon-bonsai-quant-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();

    // Renamed file whose tensor uses GGML_TYPE_PTQ1_0 (143) with no quant in filename or file_type.
    let (mut bytes, total) = GgufBuilder::default()
        .str("general.architecture", "qwen35")
        .u32("qwen35.block_count", 1)
        .tensor_typed("blk.0.ffn_gate.weight", 64, GGML_TYPE_PTQ1_0)
        .build();
    bytes.resize(total as usize, 0);
    let renamed_ptq = dir.join("renamed-model.gguf");
    std::fs::write(&renamed_ptq, &bytes).unwrap();
    assert_eq!(gguf_bonsai_quant(&renamed_ptq), Some("PTQ1_0"));
    let info = inspect_model(&renamed_ptq).unwrap();
    assert_eq!(info.quantization.as_deref(), Some("PTQ1_0"));

    // Renamed file with PQ2_0 file_type (141).
    let (mut bytes, total) = GgufBuilder::default()
        .str("general.architecture", "qwen35")
        .u32("qwen35.block_count", 1)
        .u32("general.file_type", 141)
        .tensor_typed("blk.0.ffn_gate.weight", 64, GGML_TYPE_PQ2_0)
        .build();
    bytes.resize(total as usize, 0);
    let renamed_pq2 = dir.join("another-renamed.gguf");
    std::fs::write(&renamed_pq2, &bytes).unwrap();
    assert_eq!(gguf_bonsai_quant(&renamed_pq2), Some("PQ2_0"));

    // Upstream-supported Q2_0 (file_type 41, ggml_type 42) must NOT require BonsaiLlama.
    let (mut bytes, total) = GgufBuilder::default()
        .str("general.architecture", "qwen35")
        .u32("qwen35.block_count", 1)
        .u32("general.file_type", 41)
        .tensor_typed("blk.0.ffn_gate.weight", 64, 42)
        .build();
    bytes.resize(total as usize, 0);
    let q2 = dir.join("Ternary-Bonsai-2.5-27B-Q2_0.gguf");
    std::fs::write(&q2, &bytes).unwrap();
    assert_eq!(gguf_bonsai_quant(&q2), None);

    // Stub GGUF (not a full header) falls back to filename detection.
    let stub = dir.join("Ternary-Bonsai-2.5-27B-PTQ1_0.gguf");
    std::fs::write(&stub, b"GGUF").unwrap();
    assert_eq!(gguf_bonsai_quant(&stub), Some("PTQ1_0"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn inspect_mlx_zero_attention_heads_does_not_panic() {
    let dir = std::env::temp_dir().join(format!("pivon-mlx-zero-heads-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.json"),
        r#"{
            "model_type": "qwen2",
            "num_hidden_layers": 12,
            "hidden_size": 1024,
            "num_attention_heads": 0,
            "max_position_embeddings": 8192
        }"#,
    )
    .unwrap();
    let info = inspect_mlx(&dir).expect("inspect_mlx must not panic on 0 heads");
    assert_eq!(info.layers, 12);
    let _ = std::fs::remove_dir_all(&dir);
}
