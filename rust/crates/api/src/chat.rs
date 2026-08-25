use anyhow::Result;
use piertanova_core::config::PiertanovaConfig;
use piertanova_core::context::{ContextManager, ContextStats};
use piertanova_memory::{MetadataStore, SessionRecord};
use std::sync::{Mutex, OnceLock};

static CONTEXT_MGR: OnceLock<Mutex<ContextManager>> = OnceLock::new();

fn get_context_manager() -> Result<&'static Mutex<ContextManager>> {
    if let Some(mgr) = CONTEXT_MGR.get() {
        return Ok(mgr);
    }

    let config = PiertanovaConfig::default();
    let db_path = config.data_dir.join("db").join("piertanova.db");
    let store = MetadataStore::open(&db_path).or_else(|_| MetadataStore::open_in_memory())?;

    let manager = ContextManager::new(store, &config);
    let _ = CONTEXT_MGR.set(Mutex::new(manager));

    Ok(CONTEXT_MGR.get().unwrap())
}

/// Create a new session via API.
pub fn create_session(title: Option<String>) -> Result<SessionRecord> {
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.create_session(title.as_deref(), None)
}

/// List all stored sessions via API.
pub fn list_sessions() -> Result<Vec<SessionRecord>> {
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.list_sessions()
}

/// Switch active session via API.
pub fn switch_session(session_id: String) -> Result<SessionRecord> {
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.switch_session(&session_id)
}

/// Get context stats (budget, tokens, consolidating state) via API.
pub fn get_context_stats() -> Result<ContextStats> {
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.get_context_stats()
}

/// Send a chat message through the API.
pub async fn send_message(message: String) -> Result<String> {
    let mgr = get_context_manager()?;
    {
        let guard = mgr.lock().unwrap();
        guard.record_user_message(&message)?;
    }
    // Stub for Flutter Bridge inference execution
    Ok(format!("Echo (M4 context recorded): {}", message))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_api_session_lifecycle() {
        let session = create_session(Some("API Test Session".to_string())).unwrap();
        assert_eq!(session.title, "API Test Session");

        let sessions = list_sessions().unwrap();
        assert!(!sessions.is_empty());

        let stats = get_context_stats().unwrap();
        assert_eq!(stats.session_id, session.id);
    }
}
