//! M3: Branch-scoped hybrid episodic conversation recall tool (`recall_history`).
//!
//! Searches earlier turns in the active conversation branch (combining SQLite
//! FTS5 lexical search + MiniLM semantic embeddings) and returns source-backed
//! provenance (`message_id`, turn index, timestamp, excerpt) as both text and
//! `SourceEvidence`.

use crate::read_result::ResultScopeHandle;
use crate::{Tool, ToolCapability, ToolExecutionResult};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use pivon_memory::{MetadataStore, SourceEvidence};
use serde_json::{json, Value};
use std::sync::Arc;

/// Optional query embedder callback (backed by the shared in-process ONNX MiniLM
/// embedder when available; lexical FTS5 still works when `None`). Returns the
/// vector with the name of the model that made it, so stored vectors of another
/// model are never compared.
pub type QueryEmbedderFn = Arc<dyn Fn(&str) -> Option<(Vec<f32>, String)> + Send + Sync>;

const RECALL_HISTORY_DESCRIPTION: &str = "Search earlier turns of this conversation, including compacted ones, by keyword, exact ID or meaning. Returns excerpts with turn numbers; higher turns are newer and supersede earlier ones.";

fn recall_history_parameters_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "query": { "type": "string" },
            "limit": {
                "type": "integer",
                "description": "Default 6, max 12."
            }
        },
        "required": ["query"],
        "additionalProperties": false
    })
}

pub fn recall_history_tool_schema() -> Value {
    crate::tool_schema_json(
        "recall_history",
        RECALL_HISTORY_DESCRIPTION,
        recall_history_parameters_schema(),
    )
}

pub struct RecallHistoryTool {
    store: MetadataStore,
    scope: Option<ResultScopeHandle>,
    embedder: Option<QueryEmbedderFn>,
}

impl RecallHistoryTool {
    pub fn new(
        store: MetadataStore,
        scope: Option<ResultScopeHandle>,
        embedder: Option<QueryEmbedderFn>,
    ) -> Self {
        Self {
            store,
            scope,
            embedder,
        }
    }
}

pub fn format_utc(unix_secs: u64) -> String {
    DateTime::<Utc>::from_timestamp(unix_secs as i64, 0)
        .map(|dt| dt.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|| format!("ts:{unix_secs}"))
}

#[async_trait]
impl Tool for RecallHistoryTool {
    fn name(&self) -> &str {
        "recall_history"
    }

    fn description(&self) -> &str {
        RECALL_HISTORY_DESCRIPTION
    }

    fn parameters_schema(&self) -> Value {
        recall_history_parameters_schema()
    }

    fn is_mutating(&self) -> bool {
        false
    }

    fn capability(&self, _args: &Value) -> ToolCapability {
        ToolCapability::LocalOnly
    }

    async fn execute(&self, args: Value) -> anyhow::Result<String> {
        Ok(self.execute_result(args).await?.output)
    }

    async fn execute_result(&self, args: Value) -> anyhow::Result<ToolExecutionResult> {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .ok_or_else(|| anyhow::anyhow!("recall_history requires a non-empty 'query' string"))?;
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map(|v| v.clamp(1, 12) as usize)
            .unwrap_or(6);

        let Some(scope) = self.scope.as_ref().and_then(ResultScopeHandle::current) else {
            anyhow::bail!("recall_history is unavailable without an active conversation lineage.");
        };

        let (query_vec, query_model) = self.embedder.as_ref().and_then(|f| f(query)).unzip();
        let mut hits = self.store.search_episodic_history_excluding_with_model(
            &scope.session_id,
            scope.leaf_message_id.as_deref(),
            query,
            query_vec.as_deref(),
            limit,
            scope.current_user_message_id.as_deref(),
            query_model.as_deref(),
        )?;

        if hits.is_empty() {
            return Ok(ToolExecutionResult::text(
                "No matching earlier turns found in this conversation branch. Do not guess; tell the user that this detail is not present in the conversation history."
                    .to_string(),
            ));
        }

        // Present the top-k relevant turns in chronological order (oldest -> newest)
        // so small models can resolve updates and superseding values reliably.
        hits.sort_by_key(|h| h.turn_index);
        let latest_turn = hits.last().map(|h| h.turn_index);

        let mut lines = Vec::with_capacity(hits.len() + 1);
        lines.push(
            "Recalled conversation history (active branch only, chronological oldest -> newest; higher Turn # supersedes earlier values):"
                .to_string(),
        );
        let mut sources = Vec::with_capacity(hits.len());

        for (i, hit) in hits.iter().enumerate() {
            let ts = format_utc(hit.created_at);
            let mode = match (hit.matched_lexical, hit.matched_semantic) {
                (true, true) => "lexical+semantic",
                (true, false) => "lexical",
                (false, true) => "semantic",
                (false, false) => "match",
            };
            let latest_tag = if hits.len() > 1 && Some(hit.turn_index) == latest_turn {
                " | LATEST"
            } else {
                ""
            };
            lines.push(format!(
                "{}. [Turn #{} | msg:{} | {} | {} | {}{}] {}",
                i + 1,
                hit.turn_index,
                hit.message_id,
                ts,
                hit.role,
                mode,
                latest_tag,
                hit.excerpt
            ));
            sources.push(SourceEvidence {
                source_id: format!("history:{}", hit.message_id),
                url: format!("pivon://history/{}/{}", hit.session_id, hit.message_id),
                title: format!("Turn #{} ({}, {})", hit.turn_index, hit.role, ts),
                snippet: hit.excerpt.clone(),
                domain: "conversation-history".to_string(),
                provider: "episodic_recall".to_string(),
                relevance_score: hit.score,
                rank_score: hit.score,
                domain_prior_score: 1.0,
                domain_preference: None,
                preference_available: false,
            });
        }

        let mut result = ToolExecutionResult::text(lines.join("\n"));
        result.sources = sources;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pivon_memory::MessageRecord;

    fn add_msg(
        store: &MetadataStore,
        session_id: &str,
        id: &str,
        parent: Option<&str>,
        role: &str,
        content: &str,
    ) {
        store
            .add_session_message(&MessageRecord {
                id: id.to_string(),
                session_id: session_id.to_string(),
                parent_message_id: parent.map(str::to_string),
                role: role.to_string(),
                content: Some(content.to_string()),
                name: None,
                tool_call_id: None,
                tool_calls_json: None,
                sources_json: None,
                attachments_json: None,
                tool_outcome: None,
                token_count: 10,
                created_at: 1_700_000_000,
                scrubbed: false,
            })
            .unwrap();
    }

    #[tokio::test]
    async fn recall_history_enforces_branch_scope_and_emits_provenance() {
        let store = MetadataStore::open_in_memory().unwrap();
        store
            .create_session("s1", None, "Branch Test", None)
            .unwrap();
        add_msg(
            &store,
            "s1",
            "m1",
            None,
            "user",
            "Initial API key prefix is ALPHA_100.",
        );
        add_msg(
            &store,
            "s1",
            "m2_a",
            Some("m1"),
            "user",
            "Update: API key prefix is BETA_200.",
        );
        add_msg(
            &store,
            "s1",
            "m2_b",
            Some("m1"),
            "user",
            "Update: API key prefix is GAMMA_300.",
        );

        let scope_a = ResultScopeHandle::new("s1", Some("m2_a".to_string()));
        let tool_a = RecallHistoryTool::new(store.clone(), Some(scope_a), None);
        let res_a = tool_a
            .execute_result(json!({"query": "API key prefix"}))
            .await
            .unwrap();
        assert!(res_a.output.contains("BETA_200"));
        assert!(!res_a.output.contains("GAMMA_300"));
        assert!(res_a
            .sources
            .iter()
            .any(|s| s.url == "pivon://history/s1/m2_a"));

        // Forget m2_a -> must immediately disappear from recall_history
        assert!(store.forget_message("m2_a").unwrap());
        let after = tool_a
            .execute_result(json!({"query": "BETA_200"}))
            .await
            .unwrap();
        assert!(!after.output.contains("BETA_200"));
        assert!(after.sources.is_empty());
    }

    #[tokio::test]
    async fn recall_history_excludes_current_in_flight_user_question() {
        let store = MetadataStore::open_in_memory().unwrap();
        store
            .create_session("s1", None, "Current Question Exclusion", None)
            .unwrap();
        add_msg(
            &store,
            "s1",
            "m1",
            None,
            "user",
            "Our database port is 6432.",
        );
        add_msg(
            &store,
            "s1",
            "m2",
            Some("m1"),
            "assistant",
            "Noted port 6432.",
        );
        add_msg(
            &store,
            "s1",
            "m3_current_q",
            Some("m2"),
            "user",
            "What is our database port right now?",
        );

        let scope = ResultScopeHandle::new("s1", Some("m3_current_q".to_string()));
        scope.set_current_user_message(Some("m3_current_q".to_string()));
        let tool = RecallHistoryTool::new(store, Some(scope), None);

        let res = tool
            .execute_result(json!({"query": "database port right now"}))
            .await
            .unwrap();
        assert!(res.sources.iter().any(|s| s.source_id == "history:m1"));
        assert!(
            !res.sources
                .iter()
                .any(|s| s.source_id == "history:m3_current_q"),
            "current user question must be excluded from recall: {:?}",
            res.sources
        );
        // Chronological order: Turn #1 must appear before Turn #2, and Turn #2 is tagged LATEST.
        let pos_t1 = res.output.find("Turn #1").expect("Turn #1 present");
        let pos_t2 = res.output.find("Turn #2").expect("Turn #2 present");
        assert!(
            pos_t1 < pos_t2,
            "expected chronological ordering oldest -> newest: {}",
            res.output
        );
        assert!(
            res.output.contains("Turn #2") && res.output.contains("| LATEST]"),
            "expected LATEST marker on newest turn: {}",
            res.output
        );
    }

    #[tokio::test]
    async fn recall_history_ignores_vectors_from_another_embedding_model() {
        let store = MetadataStore::open_in_memory().unwrap();
        store
            .create_session("s1", None, "Model Check", None)
            .unwrap();
        add_msg(
            &store,
            "s1",
            "m1",
            None,
            "user",
            "The garden gate is green.",
        );
        let turn = store.get_session_messages("s1").unwrap().remove(0);
        store
            .index_episodic_turn(&turn, Some((&[1.0, 0.0], "model-a")))
            .unwrap();

        let recall = |model: &'static str| {
            let embedder: QueryEmbedderFn =
                Arc::new(move |_| Some((vec![1.0, 0.0], model.to_string())));
            let scope = ResultScopeHandle::new("s1", Some("m1".to_string()));
            RecallHistoryTool::new(store.clone(), Some(scope), Some(embedder))
        };
        // No word overlap with the stored turn, so only its vector can match.
        let query = json!({"query": "zebra"});
        let same = recall("model-a").execute_result(query.clone()).await;
        assert_eq!(same.unwrap().sources.len(), 1);
        let other = recall("model-b").execute_result(query).await;
        assert!(other.unwrap().sources.is_empty());
    }
}
