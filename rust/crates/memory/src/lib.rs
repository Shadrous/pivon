pub mod embedder;
pub mod journal;
pub mod metadata;
pub mod net;
pub mod retriever;
pub mod search_graph;
pub mod trust;
pub mod vector_store;
pub mod workflows;

pub use net::{is_loopback_host, is_loopback_url};

#[cfg(any(test, feature = "test-helpers"))]
pub use embedder::DeterministicTestEmbedder;
pub use embedder::{
    find_onnx_model_file, is_valid_onnx_embedder_dir, CpuEmbedder, EmbedderConfig,
    EmbeddingBackendStatus, EmbeddingError, EmbeddingIdentity, EmbeddingProfile, EmbeddingProvider,
    ManagedEmbeddingServerConfig, OnnxMiniLmEmbedder, SharedEngineAccess,
    DEFAULT_EMBEDDING_DIMENSION, ONNX_MINILM_DIMENSION, ONNX_MINILM_MODEL_NAME,
};
pub use metadata::explicit_memory::{
    MemoryFilter, MemoryProvenance, MemoryRecord, MemoryRevision, MemoryScope, MemoryState,
    MemoryUpdate, NewMemory,
};
pub use metadata::{
    Chunk, ChunkMetadata, DocumentMetadata, FileBatchRunRecord, FileBatchStepRecord,
    FullBackupPayload, MessageRecord, MetadataStore, ScheduledTaskRecord, SessionDeleteCounts,
    SessionRecord, SessionTreeNode, StorageStats, SummaryRecord, ToolOutcomeStatus,
};
pub use retriever::{ChunkerConfig, IngestionStats, RagPipeline, SearchResult};
pub use search_graph::{
    candidate_relevance, parse_unresponsive_engines, rank_search_results, AtomicQuery,
    DuckDuckGoApiProvider, FanoutEngine, ProviderSearchReport, QueryDecomposer,
    SearchGraphPipeline, SearchGraphRanker, SearchGraphResult, SearchLanguage, SearchNode,
    SearchProvider, SourceEvidence, WikipediaProvider,
};
pub use trust::{
    calculate_bayesian_score, calculate_bayesian_smoothed_score, calculate_composite_rank_score,
    normalize_domain, DomainPreference, TrustRecord, TrustStore, TrustTier,
};
pub use vector_store::{QuantizationLevel, QuantizedVector, TurboVecEntry, TurboVecIndex};
