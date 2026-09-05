pub mod embedder;
pub mod metadata;
pub mod retriever;
pub mod search_graph;
pub mod trust;
pub mod vector_store;

#[cfg(any(test, feature = "test-helpers"))]
pub use embedder::DeterministicTestEmbedder;
pub use embedder::{
    CpuEmbedder, EmbedderConfig, EmbeddingBackendStatus, EmbeddingError, EmbeddingIdentity,
    EmbeddingProvider, ManagedEmbeddingServerConfig, DEFAULT_EMBEDDING_DIMENSION,
};
pub use metadata::{
    Chunk, ChunkMetadata, DocumentMetadata, FullBackupPayload, MessageRecord, MetadataStore,
    ScheduledTaskRecord, SessionRecord, SessionTreeNode, StorageStats, SummaryRecord,
};
pub use retriever::{ChunkerConfig, IngestionStats, RagPipeline, SearchResult};
pub use search_graph::{
    AtomicQuery, DuckDuckGoApiProvider, FanoutEngine, QueryDecomposer, SearchGraphPipeline,
    SearchGraphRanker, SearchGraphResult, SearchNode, SearchProvider, WikipediaProvider,
};
pub use trust::{
    calculate_bayesian_smoothed_score, calculate_composite_rank_score, normalize_domain,
    TrustRecord, TrustStore, TrustTier,
};
pub use vector_store::{QuantizationLevel, QuantizedVector, TurboVecEntry, TurboVecIndex};
