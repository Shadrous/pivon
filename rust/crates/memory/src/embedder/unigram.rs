//! Compact pure-Rust SentencePiece Unigram tokenizer (~6.5 MiB RAM for 250k vocab).
//!
//! Replaces the `tokenizers` crate for XLM-RoBERTa / `paraphrase-multilingual-MiniLM-L12-v2`,
//! avoiding ~375 MiB of double-array trie & DOM JSON overhead.

use anyhow::{bail, Context, Result};
use serde::de::{self, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use std::fmt;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

const BOS_ID: u32 = 0;
const EOS_ID: u32 = 2;
const DEFAULT_UNK_ID: u32 = 3;

#[derive(Clone, Copy)]
struct VocabEntry {
    offset: u32,
    len: u16,
    id: u32,
    score: f32,
}

/// Memory-compact Unigram tokenizer backed by one contiguous UTF-8 buffer
/// and a lexicographically sorted index table (~6.5 MiB for 250k pieces).
pub struct UnigramTokenizer {
    pool: String,
    entries: Vec<VocabEntry>,
    unk_id: u32,
    unk_score: f32,
    max_piece_bytes: usize,
}

impl UnigramTokenizer {
    /// Stream-parse `model.vocab` and `model.unk_id` directly from a Hugging Face
    /// `tokenizer.json` without allocating an intermediate JSON DOM.
    pub fn from_tokenizer_json(path: &Path) -> Result<Self> {
        let file = File::open(path)
            .with_context(|| format!("failed to open tokenizer at {}", path.display()))?;
        let reader = BufReader::with_capacity(64 * 1024, file);
        let mut de = serde_json::Deserializer::from_reader(reader);
        let parsed: ParsedTokenizerFile =
            de::Deserialize::deserialize(&mut de).context("failed to parse tokenizer.json")?;
        let Some(mut model) = parsed.model else {
            bail!("tokenizer.json missing `model` object");
        };
        if model.entries.is_empty() {
            bail!("tokenizer.json has empty Unigram vocabulary");
        }
        let pool = model.pool;
        model.entries.sort_unstable_by(|a, b| {
            let sa = &pool[a.offset as usize..a.offset as usize + a.len as usize];
            let sb = &pool[b.offset as usize..b.offset as usize + b.len as usize];
            sa.cmp(sb)
        });
        Ok(Self {
            pool,
            entries: model.entries,
            unk_id: model.unk_id,
            unk_score: model.min_score - 10.0,
            max_piece_bytes: model.max_piece_bytes,
        })
    }

    #[inline]
    fn lookup(&self, piece: &str) -> Option<(u32, f32)> {
        let idx = self
            .entries
            .binary_search_by(|e| {
                let s = &self.pool[e.offset as usize..e.offset as usize + e.len as usize];
                s.cmp(piece)
            })
            .ok()?;
        let e = self.entries[idx];
        Some((e.id, e.score))
    }

    /// Encode text as `[<s>, ...pieces, </s>]`, truncated to `max_len` tokens.
    pub fn encode(&self, text: &str, max_len: usize) -> Vec<i64> {
        if max_len < 2 {
            return Vec::new();
        }
        let max_body = max_len - 2;
        let mut ids = Vec::with_capacity(32);
        ids.push(BOS_ID as i64);

        let mut word_buf = String::with_capacity(64);
        for word in text.split_whitespace() {
            if ids.len() > max_body {
                break;
            }
            word_buf.clear();
            word_buf.push('\u{2581}'); // SentencePiece metaspace '▁'
            word_buf.push_str(word);
            self.viterbi_word(&word_buf, &mut ids, max_body);
        }

        ids.push(EOS_ID as i64);
        ids
    }

    /// Count content tokens (excluding BOS/EOS) produced for `text`, capped at `max_len` total sequence tokens.
    pub fn count_tokens(&self, text: &str, max_len: usize) -> usize {
        self.encode(text, max_len).len().saturating_sub(2)
    }

    fn viterbi_word(&self, word: &str, out: &mut Vec<i64>, max_body: usize) {
        let len = word.len();
        if len == 0 {
            return;
        }
        // Char boundary byte offsets in `word`.
        let mut bounds: Vec<usize> = word.char_indices().map(|(i, _)| i).collect();
        bounds.push(len);
        let n = bounds.len() - 1;

        let mut best_score = vec![f32::NEG_INFINITY; n + 1];
        let mut best_prev = vec![0usize; n + 1];
        let mut best_id = vec![self.unk_id; n + 1];
        best_score[0] = 0.0;

        for i in 0..n {
            let start_byte = bounds[i];
            let base_score = best_score[i];
            if !base_score.is_finite() {
                continue;
            }
            let mut matched_any = false;
            for j in (i + 1)..=n {
                let end_byte = bounds[j];
                if end_byte - start_byte > self.max_piece_bytes {
                    break;
                }
                if let Some((id, score)) = self.lookup(&word[start_byte..end_byte]) {
                    matched_any = true;
                    let cand = base_score + score;
                    if cand > best_score[j] {
                        best_score[j] = cand;
                        best_prev[j] = i;
                        best_id[j] = id;
                    }
                }
            }
            if !matched_any {
                let cand = base_score + self.unk_score;
                if cand > best_score[i + 1] {
                    best_score[i + 1] = cand;
                    best_prev[i + 1] = i;
                    best_id[i + 1] = self.unk_id;
                }
            }
        }

        // Backtrack piece IDs.
        let mut rev = Vec::with_capacity(n);
        let mut cur = n;
        while cur > 0 {
            rev.push(best_id[cur]);
            cur = best_prev[cur];
        }
        rev.reverse();

        let mut prev_was_unk = false;
        for id in rev {
            if out.len() > max_body {
                break;
            }
            if id == self.unk_id {
                if prev_was_unk {
                    continue;
                }
                prev_was_unk = true;
            } else {
                prev_was_unk = false;
            }
            out.push(id as i64);
        }
    }
}

// ---------------------------------------------------------------------------
// Zero-DOM streaming deserialization of `tokenizer.json`
// ---------------------------------------------------------------------------

struct ParsedTokenizerFile {
    model: Option<ParsedModel>,
}

struct ParsedModel {
    pool: String,
    entries: Vec<VocabEntry>,
    unk_id: u32,
    min_score: f32,
    max_piece_bytes: usize,
}

impl<'de> de::Deserialize<'de> for ParsedTokenizerFile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct RootVisitor;
        impl<'de> Visitor<'de> for RootVisitor {
            type Value = ParsedTokenizerFile;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("tokenizer.json root object")
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut model = None;
                while let Some(key) = map.next_key::<String>()? {
                    if key == "model" {
                        model = Some(map.next_value::<ParsedModel>()?);
                    } else {
                        let _: IgnoredAny = map.next_value()?;
                    }
                }
                Ok(ParsedTokenizerFile { model })
            }
        }
        deserializer.deserialize_map(RootVisitor)
    }
}

impl<'de> de::Deserialize<'de> for ParsedModel {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct ModelVisitor;
        impl<'de> Visitor<'de> for ModelVisitor {
            type Value = ParsedModel;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("Unigram model object")
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut unk_id = DEFAULT_UNK_ID;
                let mut vocab: Option<ParsedVocab> = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "unk_id" => {
                            if let Some(id) = map.next_value::<Option<u32>>()? {
                                unk_id = id;
                            }
                        }
                        "vocab" => {
                            vocab = Some(map.next_value::<ParsedVocab>()?);
                        }
                        _ => {
                            let _: IgnoredAny = map.next_value()?;
                        }
                    }
                }
                let v = vocab.unwrap_or_default();
                Ok(ParsedModel {
                    pool: v.pool,
                    entries: v.entries,
                    unk_id,
                    min_score: v.min_score,
                    max_piece_bytes: v.max_piece_bytes,
                })
            }
        }
        deserializer.deserialize_map(ModelVisitor)
    }
}

#[derive(Default)]
struct ParsedVocab {
    pool: String,
    entries: Vec<VocabEntry>,
    min_score: f32,
    max_piece_bytes: usize,
}

impl<'de> de::Deserialize<'de> for ParsedVocab {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct VocabVisitor;
        impl<'de> Visitor<'de> for VocabVisitor {
            type Value = ParsedVocab;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("array of [piece, score] pairs")
            }
            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut pool = String::with_capacity(2_600_000);
                let mut entries = Vec::with_capacity(256_000);
                let mut min_score = 0.0_f32;
                let mut max_piece_bytes = 0usize;
                let mut id: u32 = 0;

                while let Some((piece, score)) = seq.next_element::<(String, f32)>()? {
                    if !piece.is_empty() && piece.len() <= u16::MAX as usize {
                        let offset = pool.len() as u32;
                        let len = piece.len() as u16;
                        pool.push_str(&piece);
                        if score < min_score {
                            min_score = score;
                        }
                        if piece.len() > max_piece_bytes {
                            max_piece_bytes = piece.len();
                        }
                        entries.push(VocabEntry {
                            offset,
                            len,
                            id,
                            score,
                        });
                    }
                    id = id.saturating_add(1);
                }
                pool.shrink_to_fit();
                entries.shrink_to_fit();
                Ok(ParsedVocab {
                    pool,
                    entries,
                    min_score,
                    max_piece_bytes,
                })
            }
        }
        deserializer.deserialize_seq(VocabVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_streaming_unigram_json_and_segments_with_viterbi() {
        let dir = std::env::temp_dir().join(format!("pivon-unigram-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tokenizer.json");
        std::fs::write(
            &path,
            r#"{
              "version": "1.0",
              "normalizer": {"type": "Precompiled", "precompiled_charsmap": "ignored"},
              "model": {
                "type": "Unigram",
                "unk_id": 3,
                "vocab": [
                  ["<s>", 0.0],
                  ["<pad>", 0.0],
                  ["</s>", 0.0],
                  ["<unk>", 0.0],
                  ["▁", -4.0],
                  ["▁hello", -1.0],
                  ["▁world", -1.5],
                  ["▁merhaba", -1.2],
                  ["h", -5.0],
                  ["e", -5.0]
                ]
              }
            }"#,
        )
        .unwrap();

        let tok = UnigramTokenizer::from_tokenizer_json(&path).unwrap();
        // Known words select single high-score pieces wrapped with <s>=0 and </s>=2.
        assert_eq!(tok.encode("hello world merhaba", 16), vec![0, 5, 6, 7, 2]);
        // Truncation respects max_len while keeping BOS/EOS.
        assert_eq!(tok.encode("hello world merhaba", 4), vec![0, 5, 6, 2]);
        // Unknown characters collapse into a single <unk>=3 after ▁=4.
        assert_eq!(tok.encode("xyz", 16), vec![0, 4, 3, 2]);

        let _ = std::fs::remove_dir_all(dir);
    }
}
