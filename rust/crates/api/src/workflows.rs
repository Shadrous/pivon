//! API surface for AWM-lite Procedural Workflow Memory (`1.17`).

use anyhow::Result;
use pivon_core::config::PivonConfig;
use pivon_memory::workflows::{select_top_workflow, WorkflowRecord, WorkflowStore};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

fn cached_store() -> &'static Mutex<Option<(PathBuf, WorkflowStore)>> {
    static STORE: OnceLock<Mutex<Option<(PathBuf, WorkflowStore)>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(None))
}

pub(crate) fn clear_cached_store() {
    if let Ok(mut guard) = cached_store().lock() {
        *guard = None;
    }
}

fn open_workflow_store_for(config: &PivonConfig) -> Result<WorkflowStore> {
    let path = config
        .resolve_data_dir()
        .join("db")
        .join("workflows.sqlite");
    if let Ok(mut guard) = cached_store().lock() {
        if let Some((cached_path, store)) = guard.as_ref() {
            if cached_path == &path {
                return Ok(store.clone());
            }
        }
        let store = WorkflowStore::open(&path)?;
        *guard = Some((path, store.clone()));
        return Ok(store);
    }
    WorkflowStore::open(&path)
}

fn router_encoder_id(config: &PivonConfig) -> Option<String> {
    pivon_core::minilm::resolve_router_minilm_dir(config).map(|dir| {
        dir.canonicalize()
            .unwrap_or(dir)
            .to_string_lossy()
            .into_owned()
    })
}

pub fn list_workflows() -> Result<Vec<WorkflowRecord>> {
    let config = crate::settings::get_config();
    open_workflow_store_for(&config)?.list_workflows()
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
                record.embedding_model = router_encoder_id(&config);
            }
        }
    }
    open_workflow_store_for(&config)?.save_workflow(&record)
}

pub fn delete_workflow(name_or_id: &str) -> Result<bool> {
    let config = crate::settings::get_config();
    open_workflow_store_for(&config)?.delete_workflow(name_or_id)
}

/// Match the single best workflow for `message` under `config` in one DB read,
/// skipping query embedding when the workflow library is empty or has no
/// embeddings from the active router encoder.
pub fn match_workflow_for_message(
    config: &PivonConfig,
    message: &str,
) -> Result<Option<WorkflowRecord>> {
    let workflows = open_workflow_store_for(config)?.list_workflows()?;
    if workflows.is_empty() {
        return Ok(None);
    }
    if let Some((wf_name, _)) = pivon_core::workflows::parse_workflow_command(message) {
        if wf_name.is_empty() {
            return Ok(None);
        }
        return Ok(workflows
            .into_iter()
            .find(|wf| wf.name.eq_ignore_ascii_case(wf_name)));
    }
    let query_model = router_encoder_id(config);
    let needs_embedding = query_model.as_deref().is_some_and(|qm| {
        workflows
            .iter()
            .any(|wf| wf.embedding.is_some() && wf.embedding_model.as_deref() == Some(qm))
    });
    let computed = if needs_embedding {
        pivon_core::minilm::ensure_active_router_embedder(config)
            .and_then(|e| e.embed_text_sync(message).ok())
    } else {
        None
    };
    Ok(select_top_workflow(
        &workflows,
        message,
        computed.as_deref(),
        query_model.as_deref(),
    ))
}

pub fn match_top_workflow(
    query: &str,
    query_embedding: Option<&[f32]>,
) -> Result<Option<WorkflowRecord>> {
    let config = crate::settings::get_config();
    let workflows = open_workflow_store_for(&config)?.list_workflows()?;
    if workflows.is_empty() {
        return Ok(None);
    }
    let query_model = router_encoder_id(&config);
    let computed = if query_embedding.is_none() {
        let needs_embedding = query_model.as_deref().is_some_and(|qm| {
            workflows
                .iter()
                .any(|wf| wf.embedding.is_some() && wf.embedding_model.as_deref() == Some(qm))
        });
        if needs_embedding {
            pivon_core::minilm::ensure_active_router_embedder(&config)
                .and_then(|e| e.embed_text_sync(query).ok())
        } else {
            None
        }
    } else {
        None
    };
    let effective = query_embedding.or(computed.as_deref());
    Ok(select_top_workflow(
        &workflows,
        query,
        effective,
        query_model.as_deref(),
    ))
}
