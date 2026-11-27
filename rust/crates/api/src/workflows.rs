//! API surface for AWM-lite Procedural Workflow Memory (`1.17`).

use anyhow::Result;
use pivon_memory::workflows::{WorkflowRecord, WorkflowStore};

fn open_workflow_store() -> Result<WorkflowStore> {
    let config = crate::settings::get_config();
    let path = config.resolve_data_dir().join("db").join("workflows.sqlite");
    WorkflowStore::open(&path)
}

pub fn list_workflows() -> Result<Vec<WorkflowRecord>> {
    open_workflow_store()?.list_workflows()
}

pub fn save_workflow(record: &WorkflowRecord) -> Result<()> {
    let config = crate::settings::get_config();
    let mut record = record.clone();
    if record.embedding.is_none() {
        if let Some(embedder) = pivon_core::minilm::ensure_active_router_embedder(&config) {
            let text = format!(
                "{} {} {}",
                record.name,
                record.title,
                record.triggers.join(" ")
            );
            if let Ok(vec) = embedder.embed_text_sync(&text) {
                record.embedding = Some(vec);
            }
        }
    }
    open_workflow_store()?.save_workflow(&record)
}

pub fn delete_workflow(name_or_id: &str) -> Result<bool> {
    open_workflow_store()?.delete_workflow(name_or_id)
}

pub fn match_top_workflow(
    query: &str,
    query_embedding: Option<&[f32]>,
) -> Result<Option<WorkflowRecord>> {
    let config = crate::settings::get_config();
    let computed = if query_embedding.is_none() {
        pivon_core::minilm::ensure_active_router_embedder(&config)
            .and_then(|e| e.embed_text_sync(query).ok())
    } else {
        None
    };
    let effective = query_embedding.or(computed.as_deref());
    open_workflow_store()?.match_top_workflow(query, effective)
}
