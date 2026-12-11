pub mod embedder;
pub mod journal;
pub mod metadata;
pub mod retriever;
pub mod sources;
pub mod trust;
pub mod vector_store;
pub mod workflows;

pub mod net {
    /// Returns true when `host` refers to the local loopback interface
    /// (`localhost`, `127.0.0.0/8`, `::1`, with optional IPv6 brackets).
    pub fn is_loopback_host(host: &str) -> bool {
        host.eq_ignore_ascii_case("localhost")
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|address| address.is_loopback())
    }

    /// Returns true when `url` targets a loopback host.
    pub fn is_loopback_url(url: &reqwest::Url) -> bool {
        url.host_str().is_some_and(is_loopback_host)
    }
}

pub use net::{is_loopback_host, is_loopback_url};

#[cfg(any(test, feature = "test-helpers"))]
pub use embedder::DeterministicTestEmbedder;
pub use embedder::{
    find_onnx_model_file, is_valid_onnx_embedder_dir, EmbeddingBackendStatus, EmbeddingError,
    EmbeddingIdentity, EmbeddingProvider, OnnxMiniLmEmbedder, UnavailableEmbedder,
    ONNX_MINILM_DIMENSION, ONNX_MINILM_MODEL_NAME,
};
pub use metadata::explicit_memory::{
    MemoryFilter, MemoryProvenance, MemoryRecord, MemoryRevision, MemoryScope, MemoryState,
    MemoryUpdate, NewMemory,
};
pub use metadata::{
    result_handle_prefix, Chunk, ChunkMetadata, DocumentMetadata, EpisodicHit, FileBatchRunRecord,
    FileBatchStepRecord, FileGrantRecord, MessageRecord, MetadataStore, ProjectRecord,
    ScheduledTaskRecord, SessionDeleteCounts, SessionRecord, SessionTreeNode, StorageStats,
    SummaryRecord, ToolOutcomeStatus,
};
pub use retriever::{ChunkerConfig, IngestionStats, RagPipeline, SearchResult};
pub use sources::{is_citable_source_url, source_identity, SourceEvidence};
pub use trust::{
    calculate_bayesian_score, calculate_composite_rank_score, normalize_domain, DomainPreference,
    TrustRecord, TrustStore, TrustTier,
};
pub use vector_store::{QuantizationLevel, QuantizedVector, TurboVecEntry, TurboVecIndex};
