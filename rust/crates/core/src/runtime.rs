use crate::config::PiertanovaConfig;
use anyhow::Result;
use piertanova_memory::{ChunkerConfig, CpuEmbedder, MetadataStore, RagPipeline};
use piertanova_tools::{native_tools_with_context, NativeToolContext, Tool};
use std::sync::Arc;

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
        let rag_pipeline = Arc::new(RagPipeline::with_metadata_store(
            Some(&vector_path),
            metadata_store.clone(),
            CpuEmbedder::default_cpu(),
            ChunkerConfig::default(),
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
