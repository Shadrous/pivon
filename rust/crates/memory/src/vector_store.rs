use anyhow::{Context, Result};
use byteorder::{LittleEndian, ReadBytesExt, WriteBytesExt};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Magic bytes header identifying TurboVec binary files on disk.
const TURBOVEC_MAGIC_V1: &[u8; 6] = b"TVEC01";
const TURBOVEC_MAGIC_V2: &[u8; 6] = b"TVEC02";
const TURBOVEC_MAGIC_V3: &[u8; 6] = b"TVEC03";
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

#[cfg(windows)]
fn replace_durable_file(temp_path: &Path, target_path: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, ReplaceFileW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    let temp_wide: Vec<u16> = temp_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let target_wide: Vec<u16> = target_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // ReplaceFileW preserves the old target until the replacement succeeds.
    let replaced = unsafe {
        ReplaceFileW(
            target_wide.as_ptr(),
            temp_wide.as_ptr(),
            std::ptr::null(),
            0,
            null_mut(),
            null_mut(),
        )
    };
    if replaced != 0 {
        return Ok(());
    }

    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(2) {
        let moved = unsafe {
            MoveFileExW(
                temp_wide.as_ptr(),
                target_wide.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if moved != 0 {
            return Ok(());
        }
        return Err(std::io::Error::last_os_error());
    }
    Err(error)
}

#[cfg(not(windows))]
fn replace_durable_file(temp_path: &Path, target_path: &Path) -> std::io::Result<()> {
    fs::rename(temp_path, target_path)
}

/// Supported quantization resolutions for TurboVec storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum QuantizationLevel {
    /// 4-bit scalar quantization: 2 values per byte (8x compression).
    SQ4 = 4,
    /// 2-bit scalar quantization: 4 values per byte (16x compression).
    SQ2 = 2,
}

impl TryFrom<u8> for QuantizationLevel {
    type Error = anyhow::Error;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            4 => Ok(Self::SQ4),
            2 => Ok(Self::SQ2),
            other => anyhow::bail!("Unsupported quantization level: {}", other),
        }
    }
}

/// A compact, quantized vector representation for high-speed similarity search.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QuantizedVector {
    pub min_val: f32,
    pub max_val: f32,
    pub norm: f32,
    pub data: Vec<u8>,
    pub quant_level: QuantizationLevel,
}

impl QuantizedVector {
    /// Quantize a full-precision f32 slice into a compact QuantizedVector.
    pub fn quantize(vector: &[f32], level: QuantizationLevel) -> Self {
        if vector.is_empty() {
            return Self {
                min_val: 0.0,
                max_val: 0.0,
                norm: 0.0,
                data: Vec::new(),
                quant_level: level,
            };
        }

        let mut min_val = f32::MAX;
        let mut max_val = f32::MIN;
        let mut sum_sq = 0.0f32;

        for &v in vector {
            if v < min_val {
                min_val = v;
            }
            if v > max_val {
                max_val = v;
            }
            sum_sq += v * v;
        }

        let norm = sum_sq.sqrt();
        let range = max_val - min_val;

        match level {
            QuantizationLevel::SQ4 => {
                let scale = if range.abs() < 1e-8 {
                    0.0
                } else {
                    15.0 / range
                };
                let packed_len = vector.len().div_ceil(2);
                let mut data = Vec::with_capacity(packed_len);

                for chunk in vector.chunks(2) {
                    let q0 = if scale == 0.0 {
                        0u8
                    } else {
                        ((chunk[0] - min_val) * scale).round().clamp(0.0, 15.0) as u8
                    };

                    let q1 = if chunk.len() > 1 {
                        if scale == 0.0 {
                            0u8
                        } else {
                            ((chunk[1] - min_val) * scale).round().clamp(0.0, 15.0) as u8
                        }
                    } else {
                        0u8
                    };

                    data.push((q0 << 4) | (q1 & 0x0F));
                }

                Self {
                    min_val,
                    max_val,
                    norm,
                    data,
                    quant_level: level,
                }
            }
            QuantizationLevel::SQ2 => {
                let scale = if range.abs() < 1e-8 { 0.0 } else { 3.0 / range };
                let packed_len = vector.len().div_ceil(4);
                let mut data = Vec::with_capacity(packed_len);

                for chunk in vector.chunks(4) {
                    let mut byte = 0u8;
                    for (i, &val) in chunk.iter().enumerate() {
                        let q = if scale == 0.0 {
                            0u8
                        } else {
                            ((val - min_val) * scale).round().clamp(0.0, 3.0) as u8
                        };
                        byte |= (q & 0x03) << (6 - i * 2);
                    }
                    data.push(byte);
                }

                Self {
                    min_val,
                    max_val,
                    norm,
                    data,
                    quant_level: level,
                }
            }
        }
    }

    /// Dequantize back to an approximate Vec<f32>.
    pub fn dequantize(&self, dimension: usize) -> Vec<f32> {
        let mut result = Vec::with_capacity(dimension);
        let range = self.max_val - self.min_val;

        match self.quant_level {
            QuantizationLevel::SQ4 => {
                let step = range / 15.0;
                for &byte in &self.data {
                    if result.len() < dimension {
                        let q0 = (byte >> 4) & 0x0F;
                        result.push(self.min_val + (q0 as f32) * step);
                    }
                    if result.len() < dimension {
                        let q1 = byte & 0x0F;
                        result.push(self.min_val + (q1 as f32) * step);
                    }
                }
            }
            QuantizationLevel::SQ2 => {
                let step = range / 3.0;
                for &byte in &self.data {
                    for i in 0..4 {
                        if result.len() < dimension {
                            let shift = 6 - i * 2;
                            let q = (byte >> shift) & 0x03;
                            result.push(self.min_val + (q as f32) * step);
                        }
                    }
                }
            }
        }

        result
    }

    /// Fast asymmetric dot product between an unquantized f32 query and this quantized vector.
    #[inline]
    pub fn asymmetric_dot_product(&self, query: &[f32], query_sum: f32) -> f32 {
        let range = self.max_val - self.min_val;
        if range.abs() < 1e-8 {
            return self.min_val * query_sum;
        }

        match self.quant_level {
            QuantizationLevel::SQ4 => {
                let step = range / 15.0;
                let mut sum_q_dot = 0.0f32;
                let mut idx = 0;

                for &byte in &self.data {
                    if idx < query.len() {
                        let q0 = (byte >> 4) & 0x0F;
                        sum_q_dot += query[idx] * (q0 as f32);
                        idx += 1;
                    }
                    if idx < query.len() {
                        let q1 = byte & 0x0F;
                        sum_q_dot += query[idx] * (q1 as f32);
                        idx += 1;
                    }
                }

                self.min_val * query_sum + step * sum_q_dot
            }
            QuantizationLevel::SQ2 => {
                let step = range / 3.0;
                let mut sum_q_dot = 0.0f32;
                let mut idx = 0;

                for &byte in &self.data {
                    for i in 0..4 {
                        if idx < query.len() {
                            let shift = 6 - i * 2;
                            let q = (byte >> shift) & 0x03;
                            sum_q_dot += query[idx] * (q as f32);
                            idx += 1;
                        }
                    }
                }

                self.min_val * query_sum + step * sum_q_dot
            }
        }
    }
}

/// An entry in the TurboVec index.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurboVecEntry {
    pub id: String,
    pub vector: QuantizedVector,
}

/// High-performance in-memory quantized vector store with disk persistence.
#[derive(Debug, Clone)]
pub struct TurboVecIndex {
    dimension: usize,
    quant_level: QuantizationLevel,
    entries: Vec<TurboVecEntry>,
    generation: u64,
    embedding_identity: Option<String>,
}

impl TurboVecIndex {
    /// Create a new TurboVecIndex with a fixed vector dimension and quantization level.
    pub fn new(dimension: usize, quant_level: QuantizationLevel) -> Self {
        Self {
            dimension,
            quant_level,
            entries: Vec::new(),
            generation: 0,
            embedding_identity: None,
        }
    }

    /// Dimension of indexed vectors.
    pub fn dimension(&self) -> usize {
        self.dimension
    }

    /// Number of indexed vectors.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the index contains any vectors.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Generation marker written with the durable index.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Update the generation marker before a durable save.
    pub fn set_generation(&mut self, generation: u64) {
        self.generation = generation;
    }

    /// Stable embedding-provider identity stored with the durable index.
    pub fn embedding_identity(&self) -> Option<&str> {
        self.embedding_identity.as_deref()
    }

    /// Update the embedding-provider identity before a durable save.
    pub fn set_embedding_identity(&mut self, identity: impl Into<String>) {
        self.embedding_identity = Some(identity.into());
    }

    /// Return whether at least one vector ID has the supplied prefix.
    pub fn contains_prefix(&self, prefix: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.id.starts_with(prefix))
    }

    /// Insert or update a vector by unique ID.
    pub fn add(&mut self, id: impl Into<String>, vector: &[f32]) -> Result<()> {
        if vector.len() != self.dimension {
            anyhow::bail!(
                "Vector dimension mismatch: expected {}, got {}",
                self.dimension,
                vector.len()
            );
        }

        let id = id.into();
        let quantized = QuantizedVector::quantize(vector, self.quant_level);

        if let Some(pos) = self.entries.iter().position(|e| e.id == id) {
            self.entries[pos].vector = quantized;
        } else {
            self.entries.push(TurboVecEntry {
                id,
                vector: quantized,
            });
        }

        Ok(())
    }

    /// Batch insert vectors into the index.
    pub fn add_batch(&mut self, items: Vec<(String, Vec<f32>)>) -> Result<()> {
        for (id, vec) in items {
            self.add(id, &vec)?;
        }
        Ok(())
    }

    /// Remove a vector entry by ID.
    pub fn remove(&mut self, id: &str) -> bool {
        if let Some(pos) = self.entries.iter().position(|e| e.id == id) {
            self.entries.swap_remove(pos);
            true
        } else {
            false
        }
    }

    /// Remove multiple vector entries matching a prefix or predicate.
    pub fn remove_where<F>(&mut self, mut predicate: F) -> usize
    where
        F: FnMut(&str) -> bool,
    {
        let initial_len = self.entries.len();
        self.entries.retain(|e| !predicate(&e.id));
        initial_len - self.entries.len()
    }

    /// Clear all vectors from index.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Search for top-K most similar vectors using asymmetric cosine similarity scoring.
    pub fn search(&self, query: &[f32], top_k: usize, min_score: f32) -> Vec<(String, f32)> {
        if self.entries.is_empty() || query.len() != self.dimension || top_k == 0 {
            return Vec::new();
        }

        let mut query_sum = 0.0f32;
        let mut query_sum_sq = 0.0f32;
        for &v in query {
            query_sum += v;
            query_sum_sq += v * v;
        }

        let query_norm = query_sum_sq.sqrt();
        if query_norm < 1e-8 {
            return Vec::new();
        }

        let mut scored: Vec<(String, f32)> = self
            .entries
            .iter()
            .filter_map(|entry| {
                let dot = entry.vector.asymmetric_dot_product(query, query_sum);
                let denom = query_norm * entry.vector.norm;
                let score = if denom < 1e-8 { 0.0 } else { dot / denom };

                if score >= min_score {
                    Some((entry.id.clone(), score))
                } else {
                    None
                }
            })
            .collect();

        // Sort descending by score
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(top_k);
        scored
    }

    fn write_to_file(&self, file: File) -> Result<()> {
        let mut writer = BufWriter::new(file);

        // 1. Versioned magic bytes.
        writer.write_all(TURBOVEC_MAGIC_V3)?;

        // 2. Metadata: quant_level (u8), dimension (u32), count (u64), generation (u64),
        // embedding identity (u16 length + UTF-8 bytes).
        writer.write_u8(self.quant_level as u8)?;
        writer.write_u32::<LittleEndian>(self.dimension as u32)?;
        writer.write_u64::<LittleEndian>(self.entries.len() as u64)?;
        writer.write_u64::<LittleEndian>(self.generation)?;
        let identity = self.embedding_identity.as_deref().unwrap_or("");
        let identity_bytes = identity.as_bytes();
        let identity_len = u16::try_from(identity_bytes.len())
            .context("TurboVec embedding identity exceeds the 65535-byte format limit")?;
        writer.write_u16::<LittleEndian>(identity_len)?;
        writer.write_all(identity_bytes)?;

        // 3. Entries.
        for entry in &self.entries {
            let id_bytes = entry.id.as_bytes();
            let id_len = u16::try_from(id_bytes.len())
                .context("TurboVec vector ID exceeds the 65535-byte format limit")?;
            writer.write_u16::<LittleEndian>(id_len)?;
            writer.write_all(id_bytes)?;

            writer.write_f32::<LittleEndian>(entry.vector.min_val)?;
            writer.write_f32::<LittleEndian>(entry.vector.max_val)?;
            writer.write_f32::<LittleEndian>(entry.vector.norm)?;

            let data_len = u32::try_from(entry.vector.data.len())
                .context("TurboVec vector payload exceeds the format limit")?;
            writer.write_u32::<LittleEndian>(data_len)?;
            writer.write_all(&entry.vector.data)?;
        }

        writer.flush()?;
        writer
            .into_inner()
            .context("Failed to flush TurboVec index writer")?
            .sync_all()
            .context("Failed to sync TurboVec index file")?;
        Ok(())
    }

    /// Persist the entire index to disk using same-directory replacement.
    pub fn save_to_disk(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("Failed to create parent directory for {:?}", path))?;
        }

        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let counter = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp_path = parent.join(format!(
            ".{}.tmp-{}-{}",
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("index.tvec"),
            std::process::id(),
            counter
        ));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .with_context(|| format!("Failed to create temporary vector store {:?}", temp_path))?;

        let write_result = self.write_to_file(file);
        if let Err(error) = write_result {
            let _ = fs::remove_file(&temp_path);
            return Err(error);
        }

        if let Err(replace_error) = replace_durable_file(&temp_path, path) {
            let _ = fs::remove_file(&temp_path);
            return Err(replace_error)
                .with_context(|| format!("Failed to replace vector store at {:?}", path));
        }

        Ok(())
    }

    /// Load a TurboVec index from a binary file on disk.
    pub fn load_from_disk(path: &Path) -> Result<Self> {
        let file = File::open(path)
            .with_context(|| format!("Failed to open vector store file at {:?}", path))?;
        let mut reader = BufReader::new(file);

        // 1. Validate magic header
        let mut magic = [0u8; 6];
        reader
            .read_exact(&mut magic)
            .context("Failed to read header magic")?;
        let is_v2 = &magic == TURBOVEC_MAGIC_V2;
        let is_v3 = &magic == TURBOVEC_MAGIC_V3;
        if &magic != TURBOVEC_MAGIC_V1 && !is_v2 && !is_v3 {
            anyhow::bail!("Invalid TurboVec binary file header");
        }

        // 2. Read metadata
        let quant_raw = reader.read_u8()?;
        let quant_level = QuantizationLevel::try_from(quant_raw)?;
        let dimension = reader.read_u32::<LittleEndian>()? as usize;
        let count_raw = reader.read_u64::<LittleEndian>()?;
        let count = usize::try_from(count_raw).context("TurboVec entry count is invalid")?;
        if count > 10_000_000 {
            anyhow::bail!("TurboVec entry count is unreasonably large: {}", count);
        }
        let generation = if is_v2 || is_v3 {
            reader.read_u64::<LittleEndian>()?
        } else {
            0
        };
        let embedding_identity = if is_v3 {
            let identity_len = reader.read_u16::<LittleEndian>()? as usize;
            let mut identity_buf = vec![0u8; identity_len];
            reader.read_exact(&mut identity_buf)?;
            if identity_buf.is_empty() {
                None
            } else {
                Some(String::from_utf8(identity_buf).context("Invalid UTF-8 embedding identity")?)
            }
        } else {
            None
        };

        // 3. Read entries
        let mut entries = Vec::with_capacity(count);

        for _ in 0..count {
            let id_len = reader.read_u16::<LittleEndian>()? as usize;
            let mut id_buf = vec![0u8; id_len];
            reader.read_exact(&mut id_buf)?;
            let id = String::from_utf8(id_buf).context("Invalid UTF-8 vector ID")?;

            let min_val = reader.read_f32::<LittleEndian>()?;
            let max_val = reader.read_f32::<LittleEndian>()?;
            let norm = reader.read_f32::<LittleEndian>()?;

            let data_len = reader.read_u32::<LittleEndian>()? as usize;
            let mut data = vec![0u8; data_len];
            reader.read_exact(&mut data)?;

            entries.push(TurboVecEntry {
                id,
                vector: QuantizedVector {
                    min_val,
                    max_val,
                    norm,
                    data,
                    quant_level,
                },
            });
        }

        Ok(Self {
            dimension,
            quant_level,
            entries,
            generation,
            embedding_identity,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn generate_test_vector(dim: usize, seed: f32) -> Vec<f32> {
        (0..dim)
            .map(|i| ((i as f32 * seed).sin() * 2.0).clamp(-1.0, 1.0))
            .collect()
    }

    #[test]
    fn test_turbovec_quantization_sq4_precision() {
        let vec = vec![0.1, -0.5, 0.9, 0.0, -1.0, 1.0, 0.33, -0.77];
        let quantized = QuantizedVector::quantize(&vec, QuantizationLevel::SQ4);
        assert_eq!(quantized.data.len(), 4); // 8 elements -> 4 bytes

        let dequantized = quantized.dequantize(8);
        assert_eq!(dequantized.len(), 8);

        for (orig, deq) in vec.iter().zip(dequantized.iter()) {
            let diff = (orig - deq).abs();
            assert!(
                diff <= 0.15,
                "SQ4 error too large: orig={}, deq={}, diff={}",
                orig,
                deq,
                diff
            );
        }
    }

    #[test]
    fn test_turbovec_quantization_sq2_precision() {
        let vec = vec![0.1, -0.5, 0.9, 0.0, -1.0, 1.0, 0.33, -0.77];
        let quantized = QuantizedVector::quantize(&vec, QuantizationLevel::SQ2);
        assert_eq!(quantized.data.len(), 2); // 8 elements -> 2 bytes

        let dequantized = quantized.dequantize(8);
        assert_eq!(dequantized.len(), 8);
    }

    #[test]
    fn test_turbovec_search_top_k() {
        let mut index = TurboVecIndex::new(64, QuantizationLevel::SQ4);

        let v1 = generate_test_vector(64, 1.0);
        let v2 = generate_test_vector(64, 2.0);
        let v3 = generate_test_vector(64, 3.0);

        index.add("doc1", &v1).unwrap();
        index.add("doc2", &v2).unwrap();
        index.add("doc3", &v3).unwrap();

        assert_eq!(index.len(), 3);

        // Search with exact v1 query -> doc1 should have highest score ~1.0
        let results = index.search(&v1, 2, 0.0);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].0, "doc1");
        assert!(
            results[0].1 > 0.95,
            "Expected high similarity for exact match, got {}",
            results[0].1
        );
    }

    #[test]
    fn test_turbovec_disk_serialization_roundtrip() {
        let temp_dir = std::env::temp_dir().join("piertanova_test_tvec");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let index_path = temp_dir.join("index.tvec");

        let mut index = TurboVecIndex::new(32, QuantizationLevel::SQ4);
        let v1 = generate_test_vector(32, 0.5);
        let v2 = generate_test_vector(32, 1.5);

        index.add("chunk_1", &v1).unwrap();
        index.add("chunk_2", &v2).unwrap();

        index.save_to_disk(&index_path).unwrap();

        let loaded = TurboVecIndex::load_from_disk(&index_path).unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded.dimension(), 32);

        let results = loaded.search(&v1, 1, 0.0);
        assert_eq!(results[0].0, "chunk_1");

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
