use crate::config::PiertanovaConfig;
use anyhow::Result;
use piertanova_memory::{
    ChunkerConfig, CpuEmbedder, EmbedderConfig, ManagedEmbeddingServerConfig, MetadataStore,
    RagPipeline, DEFAULT_EMBEDDING_DIMENSION,
};
use piertanova_tools::{native_tools_with_context, NativeToolContext, Tool};
use std::sync::Arc;
use std::time::Duration;

/// Policy inputs shared by all native-tool runtimes.
#[derive(Debug, Clone, Copy)]
pub struct RuntimePolicy {
    pub trust_weight: f64,
}

/// One configured owner for SQLite metadata and the active RAG index.
#[derive(Clone)]
pub struct RuntimeServices {
    metadata_store: MetadataStore,
    rag_pipeline: Arc<RagPipeline>,
    policy: RuntimePolicy,
}

impl RuntimeServices {
    /// Build services from resolved configuration and an already-open metadata store.
    pub fn new(
        config: &PiertanovaConfig,
        metadata_store: MetadataStore,
        policy: RuntimePolicy,
    ) -> Result<Self> {
        let data_dir = config.resolve_data_dir();
        let vector_path = data_dir.join("vectors").join("index.tvec");
        let embedding_port = config.embedding_server_port;
        let embedding_config = EmbedderConfig {
            endpoint_url: format!("http://127.0.0.1:{embedding_port}/v1/embeddings"),
            model_name: config.embedding_model_file.clone(),
            dimension: DEFAULT_EMBEDDING_DIMENSION,
            timeout_secs: 30,
            ..EmbedderConfig::default()
        };
        let embedding_model_path =
            config.resolve_path(&config.model_path.join(&config.embedding_model_file));
        let embedder = CpuEmbedder::with_managed_server(
            embedding_config,
            ManagedEmbeddingServerConfig {
                executable_path: config.resolve_server_path(),
                model_path: embedding_model_path,
                host: "127.0.0.1".to_string(),
                port: embedding_port,
                readiness_timeout: Duration::from_secs(10),
            },
        )?;
        let rag_pipeline = Arc::new(RagPipeline::with_metadata_store(
            Some(&vector_path),
            metadata_store.clone(),
            embedder,
            ChunkerConfig {
                max_chunk_chars: config.chunk_size_chars,
                overlap_chars: config.chunk_overlap_chars,
            },
        )?);
        Ok(Self {
            metadata_store,
            rag_pipeline,
            policy,
        })
    }

    pub fn metadata_store(&self) -> MetadataStore {
        self.metadata_store.clone()
    }

    pub fn rag_pipeline(&self) -> Arc<RagPipeline> {
        self.rag_pipeline.clone()
    }

    pub fn native_tools(&self) -> Vec<Arc<dyn Tool>> {
        native_tools_with_context(&NativeToolContext::new(
            self.metadata_store.clone(),
            self.rag_pipeline.clone(),
            self.policy.trust_weight,
        ))
    }
}
