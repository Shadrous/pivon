#[allow(unused_imports)]
use super::admission::*;
use super::*;
use rusqlite::params;
use std::fs::OpenOptions;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    windows
))]
#[test]
fn process_start_marker_identifies_live_and_exited_processes() {
    let own = process_start_marker(std::process::id());
    assert!(matches!(own, ProcessStartQuery::Running(_)), "{own:?}");
    assert_eq!(own, process_start_marker(std::process::id()));
    let owner = current_process_owner_id().expect("current process identity");
    assert_eq!(
        process_instance_state(&owner, false),
        ProcessInstanceState::Alive
    );

    let mut child = if cfg!(windows) {
        std::process::Command::new("cmd")
            .args(["/C", "exit 0"])
            .spawn()
    } else {
        std::process::Command::new("true").spawn()
    }
    .expect("spawn short-lived child");
    let child_pid = child.id();
    let child_marker = process_start_marker(child_pid);
    child.wait().expect("reap child");
    if let ProcessStartQuery::Running(start) = child_marker {
        let stale_owner = format!("{child_pid}:{start}");
        assert_eq!(
            process_instance_state(&stale_owner, false),
            ProcessInstanceState::Dead
        );
    }
    assert_eq!(process_start_marker(child_pid), ProcessStartQuery::Absent);
}

fn scheduled_test_task(id: &str, max_runs: Option<usize>) -> ScheduledTaskRecord {
    ScheduledTaskRecord {
        id: id.to_string(),
        task_type: "system_command".to_string(),
        schedule_type: "interval".to_string(),
        schedule_expr: "60".to_string(),
        next_run_at: 100,
        payload: "would mutate the host if executed".to_string(),
        description: "S02 durable run test".to_string(),
        enabled: true,
        created_at: 1,
        last_run_at: None,
        last_status: None,
        run_count: 0,
        max_runs,
        permission_policy: "exact_system_command".to_string(),
    }
}

fn scheduled_test_db(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "pivon-s02-memory-{}-{}-{}",
        name,
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("metadata.db");
    (root, path)
}

#[test]
fn profile_open_lock_wait_is_bounded() {
    let (root, path) = scheduled_test_db("profile-admission-bounded");
    let (_, lock_path) = profile_admission_paths(&path).unwrap();
    let owner = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .unwrap();
    fs2::FileExt::lock_exclusive(&owner).unwrap();
    let contender = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock_path)
        .unwrap();
    let started = Instant::now();
    let error = ProfileAdmissionLock::acquire_shared_bounded(
        &contender,
        &lock_path,
        Duration::from_millis(30),
    )
    .expect_err("an exclusive owner must bound shared acquisition");
    assert!(error.to_string().contains("profile maintenance lock"));
    assert!(started.elapsed() < Duration::from_secs(1));
    fs2::FileExt::unlock(&owner).unwrap();
    drop(contender);
    drop(owner);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn scheduled_run_claim_result_and_latest_bound_survive_reopen() {
    let (root, path) = scheduled_test_db("reopen");
    let store = MetadataStore::open(&path).unwrap();
    store
        .add_scheduled_task(&scheduled_test_task("durable", Some(1)))
        .unwrap();

    let claim = store
        .claim_scheduled_task_run("durable", 100)
        .unwrap()
        .expect("one owner claims the occurrence");
    assert!(!claim.run_id.is_empty());
    assert_eq!(claim.occurrence_at, 100);
    assert_eq!(claim.status, "claimed");
    assert!(store
        .mark_scheduled_task_run_started(&claim.run_id)
        .unwrap());

    let oversized_result = "result-".to_string() + &"x".repeat(MAX_SCHEDULED_RESULT_BYTES);
    assert!(store
        .finish_scheduled_task_run(
            &claim.run_id,
            "success",
            Some(&oversized_result),
            Some("session:durable/run:1"),
            None,
            None,
        )
        .unwrap());
    drop(store);

    let reopened = MetadataStore::open(&path).unwrap();
    let runs = reopened.list_scheduled_task_runs("durable").unwrap();
    assert_eq!(runs.len(), 1);
    let run = reopened
        .get_latest_scheduled_task_run("durable")
        .unwrap()
        .unwrap();
    assert_eq!(run.run_id, claim.run_id);
    assert_eq!(run.status, "success");
    assert_eq!(run.transcript_ref.as_deref(), Some("session:durable/run:1"));
    assert!(run.result_truncated);
    assert!(run.result.as_deref().unwrap().contains("truncated"));
    assert!(run.claimed_at <= run.started_at.unwrap());
    assert!(run.started_at.unwrap() <= run.finished_at.unwrap());

    let task = reopened.get_scheduled_task("durable").unwrap().unwrap();
    assert_eq!(task.run_count, 1);
    assert!(!task.enabled);
    assert_eq!(task.last_status.as_deref(), Some("success"));
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn independent_owners_claim_once_and_dead_claim_becomes_needs_review() {
    let (root, path) = scheduled_test_db("claim");
    let store = MetadataStore::open(&path).unwrap();
    store
        .add_scheduled_task(&scheduled_test_task("claimed", None))
        .unwrap();
    drop(store);

    let first = MetadataStore::open(&path).unwrap();
    let second = MetadataStore::open(&path).unwrap();
    let (left, right) = std::thread::scope(|scope| {
        let left = scope.spawn(|| first.claim_scheduled_task_run("claimed", 100));
        let right = scope.spawn(|| second.claim_scheduled_task_run("claimed", 100));
        (
            left.join().unwrap().unwrap(),
            right.join().unwrap().unwrap(),
        )
    });
    assert_eq!(
        usize::from(left.is_some()) + usize::from(right.is_some()),
        1
    );
    let run_id = left
        .or(right)
        .expect("exactly one scheduler owns the occurrence")
        .run_id;

    let recovered = MetadataStore::open(&path).unwrap();
    {
        let conn = recovered.conn.lock().unwrap();
        conn.execute(
            "UPDATE scheduled_task_runs SET owner_id = '4294967294:1', status = 'running', started_at = 101 WHERE run_id = ?1",
            params![run_id],
        )
        .unwrap();
    }
    assert_eq!(
        recovered.recover_interrupted_scheduled_task_runs().unwrap(),
        1
    );
    let run = recovered
        .get_latest_scheduled_task_run("claimed")
        .unwrap()
        .unwrap();
    assert_eq!(run.status, "needs-review");
    assert!(run.finished_at.is_some());
    assert!(run.error.as_deref().unwrap().contains("owner"));
    let task = recovered.get_scheduled_task("claimed").unwrap().unwrap();
    assert!(!task.enabled);
    assert_eq!(task.last_status.as_deref(), Some("needs-review"));
    drop(recovered);
    drop(first);
    drop(second);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn scheduled_run_schema_migration_preserves_legacy_task_rows() {
    let (root, path) = scheduled_test_db("migration");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        r#"CREATE TABLE scheduled_tasks (
            id TEXT PRIMARY KEY,
            task_type TEXT NOT NULL,
            schedule_type TEXT NOT NULL,
            schedule_expr TEXT NOT NULL,
            next_run_at INTEGER NOT NULL,
            payload TEXT NOT NULL,
            description TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1,
            created_at INTEGER NOT NULL,
            last_run_at INTEGER,
            last_status TEXT,
            run_count INTEGER NOT NULL DEFAULT 0,
            max_runs INTEGER
        );
        INSERT INTO scheduled_tasks
            (id, task_type, schedule_type, schedule_expr, next_run_at, payload, description, enabled, created_at, run_count)
        VALUES
            ('legacy', 'reminder', 'once', '14:00', 100, 'remember', 'legacy reminder', 1, 5, 0),
            ('legacy-command', 'system_command', 'once', '14:00', 100, 'echo legacy', 'legacy command', 1, 5, 0),
            ('legacy-unknown', 'old_task_type', 'once', '14:00', 100, 'payload', 'unknown task', 1, 5, 0);
        CREATE TABLE scheduled_task_runs (
            run_id TEXT PRIMARY KEY,
            task_id TEXT NOT NULL,
            occurrence_at INTEGER NOT NULL,
            owner_id TEXT NOT NULL,
            attempt INTEGER NOT NULL,
            claimed_at INTEGER NOT NULL,
            started_at INTEGER,
            finished_at INTEGER,
            status TEXT NOT NULL,
            result TEXT,
            transcript_ref TEXT,
            error TEXT,
            result_truncated INTEGER NOT NULL DEFAULT 0,
            UNIQUE(task_id, occurrence_at),
            FOREIGN KEY(task_id) REFERENCES scheduled_tasks(id) ON DELETE CASCADE
        );
        INSERT INTO scheduled_task_runs
            (run_id, task_id, occurrence_at, owner_id, attempt, claimed_at, started_at, finished_at, status, result)
        VALUES ('legacy-run', 'legacy', 100, 'legacy-owner', 1, 10, 11, 12, 'success', 'legacy result');"#,
    )
    .unwrap();
    drop(conn);

    let store = MetadataStore::open(&path).unwrap();
    let task = store.get_scheduled_task("legacy").unwrap().unwrap();
    assert_eq!(task.payload, "remember");
    assert_eq!(task.permission_policy, "notify_only");
    assert_eq!(
        store
            .get_scheduled_task("legacy-command")
            .unwrap()
            .unwrap()
            .permission_policy,
        "exact_system_command"
    );
    let unknown = store.get_scheduled_task("legacy-unknown").unwrap().unwrap();
    assert!(!unknown.enabled);
    assert!(unknown
        .last_status
        .as_deref()
        .is_some_and(|status| status.contains("needs-attention")));
    let legacy_run = store
        .get_latest_scheduled_task_run("legacy")
        .unwrap()
        .expect("legacy run survives the additive scheduler schema migration");
    assert_eq!(legacy_run.run_id, "legacy-run");
    assert_eq!(legacy_run.status, "success");
    assert!(!store
        .is_scheduled_task_run_cancel_requested(
            &legacy_run.run_id,
            &legacy_run.owner_id,
            legacy_run.task_revision,
        )
        .unwrap());
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn stale_occurrence_and_pause_fence_claim_and_start() {
    let store = MetadataStore::open_in_memory().unwrap();
    store
        .add_scheduled_task(&scheduled_test_task("fenced", None))
        .unwrap();

    assert!(store
        .claim_scheduled_task_run("fenced", 99)
        .unwrap()
        .is_none());

    let claim = store
        .claim_scheduled_task_run("fenced", 100)
        .unwrap()
        .expect("current occurrence is claimable");
    assert!(store.set_task_enabled("fenced", false).unwrap());
    assert!(!store
        .mark_scheduled_task_run_started(&claim.run_id)
        .unwrap());

    let run = store
        .get_latest_scheduled_task_run("fenced")
        .unwrap()
        .unwrap();
    assert_eq!(run.status, "cancelled");
    assert!(run.finished_at.is_some());
    assert!(run.error.as_deref().unwrap().contains("paused"));
}

#[test]
fn cancelled_running_outcome_survives_reopen_without_rescheduling() {
    let (root, path) = scheduled_test_db("cancel-history");
    let store = MetadataStore::open(&path).unwrap();
    store
        .add_scheduled_task(&scheduled_test_task("cancelled", None))
        .unwrap();
    let claim = store
        .claim_scheduled_task_run("cancelled", 100)
        .unwrap()
        .unwrap();
    assert!(store
        .mark_scheduled_task_run_started(&claim.run_id)
        .unwrap());
    assert!(store.cancel_scheduled_task("cancelled").unwrap());
    assert!(store
        .finish_scheduled_task_run(
            &claim.run_id,
            "success",
            Some("completed after cancellation"),
            Some("session:cancelled/run:1"),
            None,
            Some(200),
        )
        .unwrap());
    drop(store);

    let reopened = MetadataStore::open(&path).unwrap();
    let run = reopened
        .get_latest_scheduled_task_run("cancelled")
        .unwrap()
        .unwrap();
    assert_eq!(run.status, "success");
    assert_eq!(run.result.as_deref(), Some("completed after cancellation"));
    assert_eq!(
        run.transcript_ref.as_deref(),
        Some("session:cancelled/run:1")
    );
    let task = reopened.get_scheduled_task("cancelled").unwrap().unwrap();
    assert!(!task.enabled);
    assert_eq!(task.next_run_at, 100);
    assert_eq!(task.last_status.as_deref(), Some("cancelled"));
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cancellation_intent_remains_fenced_to_its_run_after_replacement_claim() {
    let (root, path) = scheduled_test_db("run-cancel-fence");
    let store = MetadataStore::open(&path).unwrap();
    store
        .add_scheduled_task(&scheduled_test_task("replacement", Some(2)))
        .unwrap();
    let first = store
        .claim_scheduled_task_run("replacement", 100)
        .unwrap()
        .unwrap();
    assert!(store
        .mark_scheduled_task_run_started(&first.run_id)
        .unwrap());
    assert!(store.request_cancel_scheduled_task("replacement").unwrap());
    assert!(
        store
            .is_scheduled_task_run_cancel_requested(
                &first.run_id,
                &first.owner_id,
                first.task_revision,
            )
            .unwrap()
    );
    assert!(store
        .finish_scheduled_task_run(
            &first.run_id,
            "cancelled",
            None,
            None,
            Some("process cleanup was observed"),
            None,
        )
        .unwrap());

    let mut replacement_task = store.get_scheduled_task("replacement").unwrap().unwrap();
    replacement_task.enabled = true;
    replacement_task.next_run_at = 200;
    store.add_scheduled_task(&replacement_task).unwrap();
    let second = store
        .claim_scheduled_task_run("replacement", 200)
        .unwrap()
        .expect("new occurrence gets a distinct durable owner identity");
    assert_ne!(first.run_id, second.run_id);
    assert!(store
        .mark_scheduled_task_run_started(&second.run_id)
        .unwrap());
    drop(store);

    let reopened = MetadataStore::open(&path).unwrap();
    assert!(
        reopened
            .is_scheduled_task_run_cancel_requested(
                &first.run_id,
                &first.owner_id,
                first.task_revision,
            )
            .unwrap()
    );
    assert!(!reopened
        .is_scheduled_task_run_cancel_requested(
            &second.run_id,
            &second.owner_id,
            second.task_revision,
        )
        .unwrap());
    assert_eq!(
        reopened
            .get_latest_scheduled_task_run("replacement")
            .unwrap()
            .unwrap()
            .run_id,
        second.run_id
    );
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cancellation_racing_with_completed_effect_preserves_confirmed_result() {
    let (root, path) = scheduled_test_db("cancel-completion-race");
    let store = MetadataStore::open(&path).unwrap();
    store
        .add_scheduled_task(&scheduled_test_task("completion-race", Some(1)))
        .unwrap();
    let run = store
        .claim_scheduled_task_run("completion-race", 100)
        .unwrap()
        .unwrap();
    assert!(store.mark_scheduled_task_run_started(&run.run_id).unwrap());

    // The child has already reported success, but its scheduler owner has
    // not committed the durable result when the other owner requests cancel.
    assert!(store
        .request_cancel_scheduled_task("completion-race")
        .unwrap());
    assert!(store
        .finish_scheduled_task_run(
            &run.run_id,
            "success",
            Some("effect completed before cancellation cleanup began"),
            None,
            None,
            None,
        )
        .unwrap());
    drop(store);

    let reopened = MetadataStore::open(&path).unwrap();
    let outcome = reopened
        .get_latest_scheduled_task_run("completion-race")
        .unwrap()
        .unwrap();
    assert_eq!(outcome.status, "success");
    assert_eq!(
        outcome.result.as_deref(),
        Some("effect completed before cancellation cleanup began")
    );
    assert!(reopened
        .is_scheduled_task_run_cancel_requested(&run.run_id, &run.owner_id, run.task_revision,)
        .unwrap());
    let task = reopened
        .get_scheduled_task("completion-race")
        .unwrap()
        .unwrap();
    assert!(!task.enabled);
    assert_eq!(task.last_status.as_deref(), Some("success"));
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn completed_run_history_is_bounded_and_keeps_latest_outcome() {
    let store = MetadataStore::open_in_memory().unwrap();
    store
        .add_scheduled_task(&scheduled_test_task("retained", None))
        .unwrap();

    for occurrence in 100..(100 + MAX_SCHEDULED_RUN_HISTORY as u64 + 5) {
        let claim = store
            .claim_scheduled_task_run("retained", occurrence)
            .unwrap()
            .expect("each current occurrence is claimable");
        assert!(store
            .mark_scheduled_task_run_started(&claim.run_id)
            .unwrap());
        assert!(store
            .finish_scheduled_task_run(
                &claim.run_id,
                "success",
                Some(&format!("outcome-{occurrence}")),
                None,
                None,
                Some(occurrence + 1),
            )
            .unwrap());
        store
            .postpone_task("retained", occurrence + 1, "test next occurrence")
            .unwrap();
    }

    let runs = store.list_scheduled_task_runs("retained").unwrap();
    assert!(runs.len() <= MAX_SCHEDULED_RUN_HISTORY);
    assert_eq!(
        store
            .get_latest_scheduled_task_run("retained")
            .unwrap()
            .unwrap()
            .result
            .as_deref(),
        Some("outcome-204")
    );
}

#[test]
fn scheduled_task_history_query_bounds_imported_rows_to_latest_in_display_order() {
    let store = MetadataStore::open_in_memory().unwrap();
    store
        .add_scheduled_task(&scheduled_test_task("imported-history", None))
        .unwrap();
    let total = MAX_SCHEDULED_RUN_HISTORY as u64 + 17;

    // Seed rows directly to exercise the read bound without running the
    // completion-time retention pass.
    {
        let conn = store.conn.lock().unwrap();
        for occurrence in 1..=total {
            conn.execute(
                "INSERT INTO scheduled_task_runs
                    (run_id, task_id, occurrence_at, task_revision, owner_id, attempt,
                     claimed_at, started_at, finished_at, status, result)
                 VALUES (?1, 'imported-history', ?2, 0, 'import-owner', 1, ?2, ?2, ?2,
                         'success', ?3)",
                params![
                    format!("imported-{occurrence:03}"),
                    occurrence as i64,
                    format!("result-{occurrence:03}"),
                ],
            )
            .unwrap();
        }
    }

    let runs = store.list_scheduled_task_runs("imported-history").unwrap();
    let first_expected = total - MAX_SCHEDULED_RUN_HISTORY as u64 + 1;
    let expected_ids = (first_expected..=total)
        .map(|occurrence| format!("imported-{occurrence:03}"))
        .collect::<Vec<_>>();
    assert_eq!(runs.len(), MAX_SCHEDULED_RUN_HISTORY);
    assert_eq!(
        runs.iter()
            .map(|run| run.run_id.clone())
            .collect::<Vec<_>>(),
        expected_ids
    );
    assert!(runs
        .windows(2)
        .all(|pair| pair[0].occurrence_at < pair[1].occurrence_at));

    // The durable schema enforces one row per task occurrence. Shadow it
    // temporarily to pin the query's stable order if imported rows tie.
    {
        let conn = store.conn.lock().unwrap();
        conn.execute_batch(
            "CREATE TEMP TABLE scheduled_task_runs (
                run_id TEXT, task_id TEXT, occurrence_at INTEGER, task_revision INTEGER,
                owner_id TEXT, attempt INTEGER, claimed_at INTEGER, started_at INTEGER,
                finished_at INTEGER, status TEXT, result TEXT, transcript_ref TEXT,
                error TEXT, result_truncated INTEGER NOT NULL DEFAULT 0
            )",
        )
        .unwrap();
        for run_id in ["tie-z", "tie-a"] {
            conn.execute(
                "INSERT INTO scheduled_task_runs
                    (run_id, task_id, occurrence_at, task_revision, owner_id, attempt,
                     claimed_at, started_at, finished_at, status)
                 VALUES (?1, 'imported-history', 500, 0, 'import-owner', 1,
                         500, 500, 500, 'success')",
                [run_id],
            )
            .unwrap();
        }
    }
    let tied_runs = store.list_scheduled_task_runs("imported-history").unwrap();
    assert_eq!(
        tied_runs
            .iter()
            .map(|run| run.run_id.as_str())
            .collect::<Vec<_>>(),
        vec!["tie-a", "tie-z"]
    );
}

#[test]
fn test_metadata_store_in_memory_crud() {
    let store = MetadataStore::open_in_memory().unwrap();

    assert_eq!(store.count_documents().unwrap(), 0);
    assert_eq!(store.count_chunks().unwrap(), 0);

    let chunks = vec![
        Chunk {
            id: "c1".to_string(),
            chunk_index: 0,
            content: "fn main() { println!(\"Hello\"); }".to_string(),
            start_line: 1,
            end_line: 1,
            token_count: 8,
        },
        Chunk {
            id: "c2".to_string(),
            chunk_index: 1,
            content: "fn helper() -> bool { true }".to_string(),
            start_line: 2,
            end_line: 2,
            token_count: 6,
        },
    ];

    let old_ids = store
        .insert_or_update_document("doc_1", "src/main.rs", "hash_abc_123", &chunks)
        .unwrap();
    assert!(old_ids.is_empty());

    assert_eq!(store.count_documents().unwrap(), 1);
    assert_eq!(store.count_chunks().unwrap(), 2);

    // Check document retrieval
    let doc = store.get_document("src/main.rs").unwrap().unwrap();
    assert_eq!(doc.sha256_hash, "hash_abc_123");

    // Hydrate chunk
    let chunk_meta = store.get_chunk("c1").unwrap().unwrap();
    assert_eq!(chunk_meta.doc_path, "src/main.rs");
    assert_eq!(chunk_meta.start_line, 1);
    assert_eq!(chunk_meta.content, "fn main() { println!(\"Hello\"); }");

    // Delete document
    let deleted_ids = store.delete_document_by_path("src/main.rs").unwrap();
    assert_eq!(deleted_ids.len(), 2);
    assert_eq!(store.count_documents().unwrap(), 0);
    assert_eq!(store.count_chunks().unwrap(), 0);
}

#[test]
fn list_documents_under_path_uses_literal_separator_bounded_matching() {
    let store = MetadataStore::open_in_memory().unwrap();
    for (id, path) in [
        ("root", "C:/workspace/data_a"),
        ("nested", "C:/workspace/data_a/nested/file.txt"),
        ("sibling", "C:/workspace/dataXa/file.txt"),
        ("percent", "C:/workspace/data%_literal/file.txt"),
    ] {
        store
            .insert_or_update_document(id, path, "hash", &[])
            .unwrap();
    }

    let data_a = store
        .list_documents_under_path("C:/workspace/data_a/")
        .unwrap();
    assert_eq!(
        data_a
            .iter()
            .map(|document| document.id.as_str())
            .collect::<Vec<_>>(),
        vec!["root", "nested"]
    );

    let literal_percent = store
        .list_documents_under_path("C:/workspace/data%_literal")
        .unwrap();
    assert_eq!(literal_percent.len(), 1);
    assert_eq!(literal_percent[0].id, "percent");
}

#[test]
fn test_session_crud_and_summarizing_flag() {
    let store = MetadataStore::open_in_memory().unwrap();

    let s1 = store
        .create_session("sess_1", None, "First Session", None)
        .unwrap();
    assert_eq!(s1.id, "sess_1");
    assert_eq!(s1.title, "First Session");
    assert!(!s1.is_summarizing);

    // Toggle summarizing flag via fenced claim/release
    assert!(store.try_claim_session_summarizing("sess_1", 1).unwrap());
    let fetched = store.get_session("sess_1").unwrap().unwrap();
    assert!(fetched.is_summarizing);

    assert!(store.release_session_summarizing("sess_1", 1).unwrap());
    let fetched2 = store.get_session("sess_1").unwrap().unwrap();
    assert!(!fetched2.is_summarizing);

    // Update title
    store
        .update_session_title("sess_1", "Updated Title")
        .unwrap();
    let fetched3 = store.get_session("sess_1").unwrap().unwrap();
    assert_eq!(fetched3.title, "Updated Title");

    // List sessions
    let list = store.list_sessions().unwrap();
    assert_eq!(list.len(), 1);

    // Delete session
    store.delete_session("sess_1").unwrap();
    assert!(store.get_session("sess_1").unwrap().is_none());
}

#[test]
fn session_delete_rechecks_children_atomically_across_store_owners() {
    let root = std::env::temp_dir().join(format!(
        "pivon-session-delete-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let database = root.join("db").join("sessions.sqlite");
    let deleting_owner = MetadataStore::open(&database).unwrap();
    let branching_owner = MetadataStore::open(&database).unwrap();
    deleting_owner
        .create_session("parent", None, "Parent", None)
        .unwrap();

    // The second database owner adds a branch after the deleting owner
    // could have performed its own list-based preflight.
    branching_owner
        .create_session("child", Some("parent"), "Child", None)
        .unwrap();
    let error = deleting_owner
        .delete_session("parent")
        .expect_err("a concurrently added branch must block the parent delete");
    assert!(error.to_string().contains("branched sessions"));
    assert!(deleting_owner.get_session("parent").unwrap().is_some());
    assert!(branching_owner.get_session("child").unwrap().is_some());

    branching_owner.delete_session("child").unwrap();
    deleting_owner.delete_session("parent").unwrap();
    let late_branch =
        branching_owner.create_session("late-child", Some("parent"), "Must not outlive its parent", None);
    assert!(late_branch.is_err());
    assert!(branching_owner.get_session("late-child").unwrap().is_none());
    let missing = deleting_owner
        .delete_session("parent")
        .expect_err("missing sessions are distinct from branch conflicts");
    assert!(missing.to_string().contains("not found"));

    drop(branching_owner);
    drop(deleting_owner);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn deleting_leaf_session_scrubs_pending_candidate_and_preserves_unrelated_memory() {
    use crate::metadata::explicit_memory::{
        MemoryCandidateCreation, MemoryFilter, MemoryProvenance, MemoryScope, MemoryState,
        NewMemory, NewMemoryCandidate,
    };

    let (root, path) = scheduled_test_db("pending-candidate-leaf-delete");
    let project_root = root.join("unrelated-project");
    std::fs::create_dir_all(&project_root).unwrap();

    let store = MetadataStore::open(&path).unwrap();
    store
        .create_session("source-session", None, "Source leaf", None)
        .unwrap();
    store
        .add_session_message(&MessageRecord {
            id: "source-message".to_string(),
            session_id: "source-session".to_string(),
            parent_message_id: None,
            role: "user".to_string(),
            content: Some("My favorite color is cobalt blue.".to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            scrubbed: false,
            token_count: 7,
            created_at: 1,
        })
        .unwrap();

    let unrelated_global = store
        .remember_memory(NewMemory {
            key: "answer_style".to_string(),
            text: "Use concise answers.".to_string(),
            scope: MemoryScope::Global,
            source_session_id: None,
            source_message_id: None,
            provenance: MemoryProvenance::ExplicitUser,
        })
        .unwrap();
    let project_path = project_root.to_string_lossy().into_owned();
    let unrelated_project = store
        .remember_memory(NewMemory {
            key: "project_stack".to_string(),
            text: "This project uses Rust.".to_string(),
            scope: MemoryScope::Project {
                project_root: project_path.clone(),
            },
            source_session_id: None,
            source_message_id: None,
            provenance: MemoryProvenance::ExplicitUser,
        })
        .unwrap();
    let deleted_session_memory = store
        .remember_memory(NewMemory {
            key: "temporary_context".to_string(),
            text: "Keep this only for the source session.".to_string(),
            scope: MemoryScope::Session {
                session_id: "source-session".to_string(),
            },
            source_session_id: None,
            source_message_id: None,
            provenance: MemoryProvenance::ExplicitUser,
        })
        .unwrap();
    store
        .save_summary(&SummaryRecord {
            id: "source-summary".to_string(),
            session_id: "source-session".to_string(),
            level: 1,
            start_message_id: None,
            end_message_id: None,
            summary_text: "A source session summary.".to_string(),
            token_count: 6,
            created_at: 2,
            method: "manual".to_string(),
            degraded: false,
            failure_reason: None,
        })
        .unwrap();

    let candidate_epoch = store.memory_revision_epoch().unwrap();
    let candidate = match store
        .create_conversation_memory_candidates(
            "source-session",
            "source-message",
            &candidate_epoch,
            vec![NewMemoryCandidate {
                key: "favorite_color".to_string(),
                text: "My favorite color is cobalt blue.".to_string(),
                evidence: "My favorite color is cobalt blue.".to_string(),
            }],
        )
        .unwrap()
    {
        MemoryCandidateCreation::Created(mut records) => {
            assert_eq!(records.len(), 1);
            records.remove(0)
        }
        MemoryCandidateCreation::Stale => panic!("fresh candidate epoch must be accepted"),
    };
    assert_eq!(candidate.state, MemoryState::Candidate);
    assert_eq!(candidate.revision, 1);

    let counts = store.delete_session_with_counts("source-session").unwrap();
    assert_eq!(
        counts,
        SessionDeleteCounts {
            deleted_session_count: 1,
            deleted_message_count: 1,
            deleted_summary_count: 1,
            deleted_memory_count: 1,
        }
    );
    assert!(store.get_session("source-session").unwrap().is_none());
    drop(store);

    let reopened = MetadataStore::open(&path).unwrap();
    let memories = reopened
        .list_memories(MemoryFilter {
            include_forgotten: true,
            ..Default::default()
        })
        .unwrap();
    let rejected = memories
        .iter()
        .find(|memory| memory.id == candidate.id)
        .expect("deleted source leaves a durable rejected candidate tombstone");
    assert_eq!(rejected.state, MemoryState::Rejected);
    assert_eq!(rejected.revision, 2);
    assert_eq!(rejected.key, None);
    assert_eq!(rejected.text, None);
    assert_eq!(rejected.source_session_id, None);
    assert_eq!(rejected.source_message_id, None);
    assert!(reopened
        .list_memories(MemoryFilter {
            state: Some(MemoryState::Candidate),
            include_forgotten: true,
            ..Default::default()
        })
        .unwrap()
        .is_empty());

    let revisions = reopened.list_memory_revisions(&candidate.id).unwrap();
    assert_eq!(
        revisions
            .iter()
            .map(|revision| revision.revision)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(revisions[0].change, "created");
    assert_eq!(revisions[1].change, "updated");

    let reopened_global = memories
        .iter()
        .find(|memory| memory.id == unrelated_global.id)
        .expect("unrelated global memory survives source deletion");
    assert_eq!(
        reopened_global.text.as_deref(),
        Some("Use concise answers.")
    );
    assert_eq!(reopened_global.scope, MemoryScope::Global);
    let reopened_project = memories
        .iter()
        .find(|memory| memory.id == unrelated_project.id)
        .expect("unrelated project memory survives source deletion");
    assert_eq!(
        reopened_project.text.as_deref(),
        Some("This project uses Rust.")
    );
    assert_eq!(reopened_project.scope, unrelated_project.scope);
    assert!(memories
        .iter()
        .all(|memory| memory.id != deleted_session_memory.id));
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn test_message_tree_branching_and_reconstruction() {
    let store = MetadataStore::open_in_memory().unwrap();
    store
        .create_session("sess_tree", None, "Tree Test", None)
        .unwrap();

    // 1. Root message (m1: user)
    let m1 = MessageRecord {
        id: "m1".to_string(),
        session_id: "sess_tree".to_string(),
        parent_message_id: None,
        role: "user".to_string(),
        content: Some("Hello".to_string()),
        name: None,
        tool_call_id: None,
        tool_calls_json: None,
        sources_json: None,
        attachments_json: None,
        tool_outcome: None,
        scrubbed: false,
        token_count: 5,
        created_at: 100,
    };
    store.add_session_message(&m1).unwrap();

    // 2. Main branch (m2: assistant)
    let m2 = MessageRecord {
        id: "m2".to_string(),
        session_id: "sess_tree".to_string(),
        parent_message_id: Some("m1".to_string()),
        role: "assistant".to_string(),
        content: Some("Hi there!".to_string()),
        name: None,
        tool_call_id: None,
        tool_calls_json: None,
        sources_json: None,
        attachments_json: None,
        tool_outcome: None,
        scrubbed: false,
        token_count: 8,
        created_at: 200,
    };
    store.add_session_message(&m2).unwrap();

    // 3. Main branch continue (m3: user)
    let m3 = MessageRecord {
        id: "m3".to_string(),
        session_id: "sess_tree".to_string(),
        parent_message_id: Some("m2".to_string()),
        role: "user".to_string(),
        content: Some("How is the weather?".to_string()),
        name: None,
        tool_call_id: None,
        tool_calls_json: None,
        sources_json: None,
        attachments_json: None,
        tool_outcome: None,
        scrubbed: false,
        token_count: 10,
        created_at: 300,
    };
    store.add_session_message(&m3).unwrap();

    // 4. Fork/Branch from m1 (m4: alternative user turn)
    let m4 = MessageRecord {
        id: "m4".to_string(),
        session_id: "sess_tree".to_string(),
        parent_message_id: Some("m1".to_string()),
        role: "user".to_string(),
        content: Some("Tell me a joke instead".to_string()),
        name: None,
        tool_call_id: None,
        tool_calls_json: None,
        sources_json: None,
        attachments_json: None,
        tool_outcome: None,
        scrubbed: false,
        token_count: 12,
        created_at: 400,
    };
    store.add_session_message(&m4).unwrap();

    // Check active branch ending at m3
    let branch_m3 = store.get_branch_messages("sess_tree", Some("m3")).unwrap();
    assert_eq!(branch_m3.len(), 3);
    assert_eq!(branch_m3[0].id, "m1");
    assert_eq!(branch_m3[1].id, "m2");
    assert_eq!(branch_m3[2].id, "m3");

    // Check active branch ending at m4 (forked branch)
    let branch_m4 = store.get_branch_messages("sess_tree", Some("m4")).unwrap();
    assert_eq!(branch_m4.len(), 2);
    assert_eq!(branch_m4[0].id, "m1");
    assert_eq!(branch_m4[1].id, "m4");

    // Check session tree structure
    let tree = store.get_session_tree("sess_tree").unwrap();
    assert_eq!(tree.len(), 1); // 1 root node (m1)
    assert_eq!(tree[0].message.id, "m1");
    assert_eq!(tree[0].children.len(), 2); // 2 children: m2 and m4
}

#[test]
fn test_hierarchical_summary_persistence() {
    let store = MetadataStore::open_in_memory().unwrap();
    store
        .create_session("sess_sum", None, "Summary Test", None)
        .unwrap();

    let s1 = SummaryRecord {
        id: "sum_1".to_string(),
        session_id: "sess_sum".to_string(),
        level: 1,
        start_message_id: Some("m1".to_string()),
        end_message_id: Some("m5".to_string()),
        summary_text: "User asked about codebase architecture.".to_string(),
        token_count: 25,
        created_at: 1000,
        method: "manual".to_string(),
        degraded: false,
        failure_reason: None,
    };
    store.save_summary(&s1).unwrap();

    let s2 = SummaryRecord {
        id: "sum_2".to_string(),
        session_id: "sess_sum".to_string(),
        level: 2,
        start_message_id: None,
        end_message_id: None,
        summary_text: "Executive session summary: Full project overview discussed.".to_string(),
        token_count: 50,
        created_at: 2000,
        method: "manual".to_string(),
        degraded: false,
        failure_reason: None,
    };
    store.save_summary(&s2).unwrap();

    let l1_sums = store.get_summaries("sess_sum", Some(1)).unwrap();
    assert_eq!(l1_sums.len(), 1);
    assert_eq!(l1_sums[0].summary_text, s1.summary_text);

    let all_sums = store.get_summaries("sess_sum", None).unwrap();
    assert_eq!(all_sums.len(), 2);
    assert_eq!(all_sums[1].level, 2);
    assert_eq!(all_sums[1].summary_text, s2.summary_text);
}

#[test]
fn test_scheduled_tasks_crud_and_due_queries() {
    let store = MetadataStore::open_in_memory().unwrap();

    let task1 = ScheduledTaskRecord {
        id: "task_shutdown".to_string(),
        task_type: "system_command".to_string(),
        schedule_type: "once".to_string(),
        schedule_expr: "14:00".to_string(),
        next_run_at: 1000,
        payload: "shutdown /s /t 0".to_string(),
        description: "Shutdown PC at 2 PM".to_string(),
        enabled: true,
        created_at: 500,
        last_run_at: None,
        last_status: None,
        run_count: 0,
        max_runs: Some(1),
        permission_policy: "exact_system_command".to_string(),
    };

    let task2 = ScheduledTaskRecord {
        id: "task_dinner".to_string(),
        task_type: "agent_prompt".to_string(),
        schedule_type: "daily".to_string(),
        schedule_expr: "15:00".to_string(),
        next_run_at: 2000,
        payload: "Search healthy recipes and write note to Desktop".to_string(),
        description: "Daily 3 PM dinner recipe note".to_string(),
        enabled: true,
        created_at: 500,
        last_run_at: None,
        last_status: None,
        run_count: 0,
        max_runs: None,
        permission_policy: "bounded_local_reads".to_string(),
    };

    store.add_scheduled_task(&task1).unwrap();
    store.add_scheduled_task(&task2).unwrap();

    // List tasks
    let all = store.list_scheduled_tasks(false).unwrap();
    assert_eq!(all.len(), 2);

    // Query due tasks at timestamp 1500 -> only task1 should be due
    let due_1500 = store.get_due_tasks(1500).unwrap();
    assert_eq!(due_1500.len(), 1);
    assert_eq!(due_1500[0].id, "task_shutdown");

    // Cancel task1
    assert!(store.cancel_scheduled_task("task_shutdown").unwrap());
    let fetched_task1 = store.get_scheduled_task("task_shutdown").unwrap().unwrap();
    assert!(!fetched_task1.enabled);

    // Query due tasks at timestamp 2500 -> task1 is disabled, task2 is due
    let due_2500 = store.get_due_tasks(2500).unwrap();
    assert_eq!(due_2500.len(), 1);
    assert_eq!(due_2500[0].id, "task_dinner");

    // Postpone task2 recurring next_run_at to 3000
    store
        .postpone_task("task_dinner", 3000, "deferred")
        .unwrap();
    let fetched_task2 = store.get_scheduled_task("task_dinner").unwrap().unwrap();
    assert!(fetched_task2.enabled);
    assert_eq!(fetched_task2.next_run_at, 3000);
}

#[test]
fn test_storage_stats_and_data_export_flow() {
    let store = MetadataStore::open_in_memory().unwrap();

    // 1. Initial empty storage stats
    let stats_empty = store.get_storage_stats().unwrap();
    assert_eq!(stats_empty.session_count, 0);
    assert_eq!(stats_empty.message_count, 0);

    // 2. Populate session, messages, summaries, and seeds
    store
        .create_session("sess_export", None, "Rust Architecture Discussion", None)
        .unwrap();

    let m1 = MessageRecord {
        id: "m_u1".to_string(),
        session_id: "sess_export".to_string(),
        parent_message_id: None,
        role: "user".to_string(),
        content: Some("Explain Pivon RAG memory.".to_string()),
        name: None,
        tool_call_id: None,
        tool_calls_json: None,
        sources_json: None,
        attachments_json: None,
        tool_outcome: None,
        scrubbed: false,
        token_count: 6,
        created_at: 100,
    };
    let m2 = MessageRecord {
        id: "m_a1".to_string(),
        session_id: "sess_export".to_string(),
        parent_message_id: Some("m_u1".to_string()),
        role: "assistant".to_string(),
        content: Some(
            "TurboVec provides 4-bit scalar quantization with zero VRAM CPU embeddings."
                .to_string(),
        ),
        name: None,
        tool_call_id: None,
        tool_calls_json: Some(
            r#"[{"name":"rag_search","arguments":"{\"query\":\"TurboVec\"}"}]"#.to_string(),
        ),
        sources_json: None,
        attachments_json: None,
        tool_outcome: None,
        scrubbed: false,
        token_count: 14,
        created_at: 200,
    };
    store.add_session_message(&m1).unwrap();
    store.add_session_message(&m2).unwrap();

    let s1 = SummaryRecord {
        id: "sum_exp".to_string(),
        session_id: "sess_export".to_string(),
        level: 1,
        start_message_id: Some("m_u1".to_string()),
        end_message_id: Some("m_a1".to_string()),
        summary_text: "Discussed TurboVec SQ4 architecture.".to_string(),
        token_count: 10,
        created_at: 300,
        method: "manual".to_string(),
        degraded: false,
        failure_reason: None,
    };
    store.save_summary(&s1).unwrap();

    // Re-seed trust scores
    let seed_count = store.reset_trust_scores_to_curated().unwrap();
    assert!(seed_count > 30);

    // 3. Test updated stats
    let stats = store.get_storage_stats().unwrap();
    assert_eq!(stats.session_count, 1);
    assert_eq!(stats.message_count, 2);
    assert_eq!(stats.summary_count, 1);
    assert_eq!(stats.trust_domain_count, seed_count);

    // 4. Test Session Markdown Export
    let md = store.export_session_markdown("sess_export").unwrap();
    assert!(md.contains("# Conversation Log: Rust Architecture Discussion"));
    assert!(md.contains("Explain Pivon RAG memory."));
    assert!(md.contains("TurboVec provides 4-bit scalar quantization"));
    assert!(md.contains("🛠️ Tool Invocations"));

    // 5. Test Session JSON Export
    let json_str = store.export_session_json("sess_export").unwrap();
    assert!(json_str.contains("sess_export"));
    assert!(json_str.contains("m_u1"));

    // 6. Test Clear Session History
    store.clear_session_history().unwrap();
    let stats_after_clear = store.get_storage_stats().unwrap();
    assert_eq!(stats_after_clear.session_count, 0);
    assert_eq!(stats_after_clear.message_count, 0);
    assert_eq!(stats_after_clear.summary_count, 0);
    // Trust domains should still be retained after session history clear
    assert_eq!(stats_after_clear.trust_domain_count, seed_count);
}

#[test]
fn reset_trust_scores_preserves_domain_preferences_and_seeds_canonical_columns() {
    let store = MetadataStore::open_in_memory().unwrap();
    let trust = crate::TrustStore::from_metadata_store(&store).unwrap();

    trust
        .set_domain_preference("https://doc.rust-lang.org/std/", Some(1))
        .unwrap();
    trust
        .set_domain_preference("lowtrust.example", Some(-1))
        .unwrap();
    trust
        .set_domain_trust("doc.rust-lang.org", 1.0, None)
        .unwrap();

    let count = store.reset_trust_scores_to_curated().unwrap();
    assert!(count > 30);

    // User domain preferences must survive trust score reset.
    let prefs = trust.list_domain_preferences().unwrap();
    assert_eq!(prefs.len(), 2);
    assert_eq!(
        trust
            .get_domain_preference("doc.rust-lang.org")
            .unwrap()
            .map(|p| p.preference),
        Some(1)
    );
    assert_eq!(
        trust
            .get_domain_preference("lowtrust.example")
            .unwrap()
            .map(|p| p.preference),
        Some(-1)
    );

    // Canonical seed columns must be populated accurately.
    let conn = store.conn.lock().unwrap();
    let (trust_score, total_ratings, feedback_sum, feedback_count, prior_score, prior_weight, version): (
        f64,
        i64,
        f64,
        i64,
        f64,
        f64,
        i64,
    ) = conn
        .query_row(
            "SELECT trust_score, total_ratings, feedback_sum, feedback_count,
                    prior_score, prior_weight, statistics_version
             FROM source_trust WHERE domain = 'doc.rust-lang.org'",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(trust_score, 10.0);
    assert_eq!(total_ratings, 0);
    assert_eq!(feedback_sum, 0.0);
    assert_eq!(feedback_count, 0);
    assert_eq!(prior_score, 10.0);
    assert_eq!(prior_weight, 50.0);
    assert_eq!(version, 1);
}

#[test]
fn export_session_json_isolates_active_strict_branch() {
    let store = MetadataStore::open_in_memory().unwrap();
    store
        .create_session("sess_branch_export", None, "Branch Export", None)
        .unwrap();

    let mk = |id: &str, parent: Option<&str>, content: &str, created_at: u64| MessageRecord {
        id: id.to_string(),
        session_id: "sess_branch_export".to_string(),
        parent_message_id: parent.map(str::to_string),
        role: "user".to_string(),
        content: Some(content.to_string()),
        name: None,
        tool_call_id: None,
        tool_calls_json: None,
        sources_json: None,
        attachments_json: None,
        tool_outcome: None,
        scrubbed: false,
        token_count: 5,
        created_at,
    };

    store.add_session_message(&mk("root", None, "ROOT_MSG", 1)).unwrap();
    store
        .add_session_message(&mk("sib", Some("root"), "SIBLING_BRANCH_MSG", 2))
        .unwrap();
    store
        .add_session_message(&mk("active", Some("root"), "ACTIVE_BRANCH_MSG", 3))
        .unwrap();

    let exported = store.export_session_json("sess_branch_export").unwrap();
    assert!(exported.contains("ROOT_MSG"));
    assert!(exported.contains("ACTIVE_BRANCH_MSG"));
    assert!(!exported.contains("SIBLING_BRANCH_MSG"));
}

const P1_MARKER: &str = "P1_DELETED_MARKER_7F3A9C";

fn p1_message(
    id: &str,
    parent: Option<&str>,
    role: &str,
    content: &str,
    created_at: u64,
) -> MessageRecord {
    MessageRecord {
        id: id.to_string(),
        session_id: "p1-session".to_string(),
        parent_message_id: parent.map(str::to_string),
        role: role.to_string(),
        content: Some(content.to_string()),
        name: None,
        tool_call_id: None,
        tool_calls_json: None,
        sources_json: None,
        attachments_json: None,
        tool_outcome: None,
        scrubbed: false,
        token_count: 8,
        created_at,
    }
}

fn p1_snapshot_fixture() -> MetadataStore {
    let store = MetadataStore::open_in_memory().unwrap();
    store
        .create_session("p1-session", None, "P1 Snapshot", None)
        .unwrap();
    for msg in [
        p1_message("p1-root", None, "user", "root context", 1),
        p1_message(
            "p1-deleted-user",
            Some("p1-root"),
            "user",
            &format!("the code is {P1_MARKER}"),
            2,
        ),
        p1_message(
            "p1-adjacent-assistant",
            Some("p1-deleted-user"),
            "assistant",
            "valid adjacent turn",
            3,
        ),
        p1_message(
            "p1-sibling-user",
            Some("p1-root"),
            "user",
            &format!("the code is {P1_MARKER}"),
            4,
        ),
    ] {
        store.add_session_message(&msg).unwrap();
    }
    store
        .save_summary(&SummaryRecord {
            id: "p1-prior-l1".to_string(),
            session_id: "p1-session".to_string(),
            level: 1,
            start_message_id: Some("p1-root".to_string()),
            end_message_id: Some("p1-root".to_string()),
            summary_text: "root summary".to_string(),
            token_count: 2,
            created_at: 1,
            method: "llm".to_string(),
            degraded: false,
            failure_reason: None,
        })
        .unwrap();
    store
}

fn p1_covered_and_prior(
    store: &MetadataStore,
) -> (Vec<MessageRecord>, Vec<MessageRecord>, Vec<SummaryRecord>) {
    let all = store.get_session_messages("p1-session").unwrap();
    let covered: Vec<MessageRecord> = all
        .iter()
        .filter(|m| m.id == "p1-deleted-user" || m.id == "p1-adjacent-assistant")
        .cloned()
        .collect();
    let ancestors = store
        .capture_summary_source_ancestors("p1-session", &covered)
        .unwrap();
    let prior = store.get_summaries("p1-session", None).unwrap();
    (covered, ancestors, prior)
}

fn p1_summary_record(id: &str) -> SummaryRecord {
    SummaryRecord {
        id: id.to_string(),
        session_id: "p1-session".to_string(),
        level: 1,
        start_message_id: Some("p1-deleted-user".to_string()),
        end_message_id: Some("p1-adjacent-assistant".to_string()),
        summary_text: format!("summary mentioning {P1_MARKER}"),
        token_count: 4,
        created_at: 9,
        method: "llm".to_string(),
        degraded: false,
        failure_reason: None,
    }
}

#[test]
fn summary_snapshot_allows_appended_tail_but_rejects_scrubbed_covered_ancestor_and_prior() {
    // Append-only success: a tail appended after capture is outside the
    // covered prefix and must not invalidate publication.
    {
        let store = p1_snapshot_fixture();
        let (covered, ancestors, prior) = p1_covered_and_prior(&store);
        assert_eq!(
            ancestors.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["p1-root"]
        );
        assert!(store.try_claim_session_summarizing("p1-session", 41).unwrap());
        store
            .add_session_message(&p1_message(
                "p1-tail-user",
                Some("p1-adjacent-assistant"),
                "user",
                "appended tail turn",
                5,
            ))
            .unwrap();
        let record = p1_summary_record("p1-l1-append-ok");
        assert!(store
            .save_summary_if_snapshot_current(&record, "P1 Snapshot", 41, &covered, &ancestors, &prior)
            .unwrap());
        let summaries = store.get_summaries("p1-session", None).unwrap();
        assert!(summaries.iter().any(|s| s.id == "p1-l1-append-ok"));
        assert!(summaries.iter().any(|s| s.id == "p1-prior-l1"));
    }

    // Covered scrub after capture: the row is retained (count unchanged)
    // and the claim still matches, yet publication must be rejected.
    {
        let store = p1_snapshot_fixture();
        let (covered, ancestors, prior) = p1_covered_and_prior(&store);
        let count_before = store.get_session_messages("p1-session").unwrap().len();
        assert!(store.try_claim_session_summarizing("p1-session", 42).unwrap());
        assert!(store.forget_message("p1-deleted-user").unwrap());
        let messages = store.get_session_messages("p1-session").unwrap();
        assert_eq!(messages.len(), count_before, "scrub retains the row");
        let deleted = messages.iter().find(|m| m.id == "p1-deleted-user").unwrap();
        assert!(deleted.scrubbed);
        assert_eq!(deleted.content, None);
        let record = p1_summary_record("p1-l1-stale-covered");
        assert!(!store
            .save_summary_if_snapshot_current(&record, "P1 Snapshot", 42, &covered, &ancestors, &prior)
            .unwrap());
        assert!(store.get_summaries("p1-session", None).unwrap().is_empty());
        // Unrelated same-text sibling control and the adjacent turn survive.
        let sibling = messages.iter().find(|m| m.id == "p1-sibling-user").unwrap();
        assert_eq!(sibling.content.as_deref(), Some(format!("the code is {P1_MARKER}").as_str()));
        assert!(!sibling.scrubbed);
        let adjacent = messages
            .iter()
            .find(|m| m.id == "p1-adjacent-assistant")
            .unwrap();
        assert_eq!(adjacent.content.as_deref(), Some("valid adjacent turn"));
    }

    // Ancestor scrub after capture, isolated with an empty prior set so
    // only ancestor revalidation can reject.
    {
        let store = p1_snapshot_fixture();
        let all = store.get_session_messages("p1-session").unwrap();
        let covered: Vec<MessageRecord> = all
            .iter()
            .filter(|m| m.id == "p1-adjacent-assistant")
            .cloned()
            .collect();
        let ancestors = store
            .capture_summary_source_ancestors("p1-session", &covered)
            .unwrap();
        assert_eq!(
            ancestors.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["p1-deleted-user", "p1-root"]
        );
        assert!(store.try_claim_session_summarizing("p1-session", 43).unwrap());
        assert!(store.forget_message("p1-root").unwrap());
        let record = p1_summary_record("p1-l1-stale-ancestor");
        assert!(!store
            .save_summary_if_snapshot_current(&record, "P1 Snapshot", 43, &covered, &ancestors, &[])
            .unwrap());
        assert!(store.get_summaries("p1-session", None).unwrap().is_empty());
    }

    // Prior-summary removal after capture, isolated with covered and
    // ancestors intact.
    {
        let store = p1_snapshot_fixture();
        let (covered, ancestors, prior) = p1_covered_and_prior(&store);
        assert!(store.try_claim_session_summarizing("p1-session", 44).unwrap());
        {
            let conn = store.conn().unwrap();
            conn.execute("DELETE FROM summaries WHERE id = 'p1-prior-l1'", [])
                .unwrap();
        }
        let record = p1_summary_record("p1-l1-stale-prior");
        assert!(!store
            .save_summary_if_snapshot_current(&record, "P1 Snapshot", 44, &covered, &ancestors, &prior)
            .unwrap());
        assert!(store.get_summaries("p1-session", None).unwrap().is_empty());
    }
}

#[test]
fn forget_malformed_tool_calls_scrubs_paired_tools_and_preserves_sibling_after_reopen() {
    use crate::metadata::explicit_memory::{
        MemoryFilter, MemoryProvenance, MemoryScope, MemoryState, NewMemory, NewMemoryCandidate,
    };

    let (root, path) = scheduled_test_db("p1-malformed-reopen");
    let build = |store: &MetadataStore| {
        store
            .create_session("p1-session", None, "P1 Malformed", None)
            .unwrap();
        let malformed_assistant = MessageRecord {
            id: "p1-malformed-assistant".to_string(),
            session_id: "p1-session".to_string(),
            parent_message_id: Some("p1-root".to_string()),
            role: "assistant".to_string(),
            content: Some(format!("Calling writer for {P1_MARKER}")),
            name: None,
            tool_call_id: None,
            tool_calls_json: Some(
                "[{\"id\":\"p1-call-1\",\"type\":\"function\",\"function\":{\"name\":\"write_file\",\"arguments\":\"unterminated"
                    .to_string(),
            ),
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            scrubbed: false,
            token_count: 9,
            created_at: 2,
        };
        let tool_sources = serde_json::to_string(&vec![crate::sources::SourceEvidence {
            source_id: "history:p1-malformed-assistant".to_string(),
            url: "pivon://history/p1-session/p1-malformed-assistant".to_string(),
            title: "Turn #2 (assistant)".to_string(),
            snippet: format!("Calling writer for {P1_MARKER}"),
            domain: "conversation-history".to_string(),
            provider: "episodic_recall".to_string(),
            relevance_score: 1.0,
            rank_score: 1.0,
            domain_prior_score: 1.0,
            legacy_rating_count: 0,
            domain_preference: None,
            preference_available: false,
        }])
        .unwrap();
        let mut tool1 = p1_message(
            "p1-malformed-tool-1",
            Some("p1-malformed-assistant"),
            "tool",
            &format!("Wrote {P1_MARKER} to note.txt"),
            3,
        );
        tool1.name = Some("write_file".to_string());
        tool1.tool_call_id = Some("p1-call-1".to_string());
        tool1.sources_json = Some(tool_sources);
        tool1.attachments_json =
            Some("[{\"id\":\"p1-shared-attachment\",\"name\":\"note.txt\"}]".to_string());
        tool1.tool_outcome = Some(ToolOutcomeStatus::VerifiedSuccess);
        let mut tool2 = p1_message(
            "p1-malformed-tool-2",
            Some("p1-malformed-tool-1"),
            "tool",
            &format!("shell echoed {P1_MARKER}"),
            4,
        );
        tool2.name = Some("shell_exec".to_string());
        tool2.tool_call_id = Some("p1-call-2".to_string());
        tool2.tool_outcome = Some(ToolOutcomeStatus::VerifiedSuccess);
        let mut sibling_assistant =
            p1_message("p1-sibling-assistant", Some("p1-sibling-user"), "assistant", "sibling calling", 7);
        sibling_assistant.tool_calls_json = Some(
            "[{\"id\":\"p1-sibling-call\",\"name\":\"write_file\",\"arguments\":\"{}\"}]".to_string(),
        );
        let mut sibling_tool = p1_message(
            "p1-sibling-tool",
            Some("p1-sibling-assistant"),
            "tool",
            &format!("Sibling wrote {P1_MARKER} independently"),
            8,
        );
        sibling_tool.name = Some("write_file".to_string());
        sibling_tool.tool_call_id = Some("p1-sibling-call".to_string());
        sibling_tool.tool_outcome = Some(ToolOutcomeStatus::VerifiedSuccess);
        for msg in [
            p1_message("p1-root", None, "user", "root context", 1),
            malformed_assistant.clone(),
            tool1,
            tool2,
            p1_message("p1-followup-assistant", Some("p1-malformed-tool-2"), "assistant", "done", 5),
            p1_message("p1-sibling-user", Some("p1-root"), "user", "sibling request", 6),
            sibling_assistant,
            sibling_tool,
        ] {
            store.add_session_message(&msg).unwrap();
        }
        store.index_episodic_turn(&malformed_assistant, None).unwrap();
        store
            .index_verified_tool_outcomes(10, |_| Some((vec![1.0, 0.0], "p1-test-model".to_string())))
            .unwrap();
        store
            .save_summary(&SummaryRecord {
                id: "p1-malformed-summary".to_string(),
                session_id: "p1-session".to_string(),
                level: 1,
                start_message_id: Some("p1-root".to_string()),
                end_message_id: Some("p1-malformed-assistant".to_string()),
                summary_text: format!("summary {P1_MARKER}"),
                token_count: 4,
                created_at: 9,
                method: "llm".to_string(),
                degraded: false,
                failure_reason: None,
            })
            .unwrap();
        let tool_memory = store
            .remember_memory(NewMemory {
                key: "p1_tool_fact".to_string(),
                text: format!("tool wrote {P1_MARKER}"),
                scope: MemoryScope::Session {
                    session_id: "p1-session".to_string(),
                },
                source_session_id: Some("p1-session".to_string()),
                source_message_id: Some("p1-malformed-tool-1".to_string()),
                provenance: MemoryProvenance::Conversation,
            })
            .unwrap();
        let sibling_memory = store
            .remember_memory(NewMemory {
                key: "p1_sibling_fact".to_string(),
                text: format!("Sibling wrote {P1_MARKER} independently"),
                scope: MemoryScope::Session {
                    session_id: "p1-session".to_string(),
                },
                source_session_id: Some("p1-session".to_string()),
                source_message_id: Some("p1-sibling-tool".to_string()),
                provenance: MemoryProvenance::Conversation,
            })
            .unwrap();
        let epoch = store.memory_revision_epoch().unwrap();
        let candidate = match store
            .create_conversation_memory_candidates(
                "p1-session",
                "p1-root",
                &epoch,
                vec![NewMemoryCandidate {
                    key: "p1_root_fact".to_string(),
                    text: "root context".to_string(),
                    evidence: "root context".to_string(),
                }],
            )
            .unwrap()
        {
            crate::metadata::explicit_memory::MemoryCandidateCreation::Created(mut records) => {
                assert_eq!(records.len(), 1);
                records.remove(0)
            }
            crate::metadata::explicit_memory::MemoryCandidateCreation::Stale => {
                panic!("fresh candidate epoch must be accepted")
            }
        };
        (tool_memory, sibling_memory, candidate)
    };

    let assert_scrubbed_state = |store: &MetadataStore,
                                  tool_memory_id: &str,
                                  sibling_memory_id: &str,
                                  candidate_id: &str| {
        let messages = store.get_session_messages("p1-session").unwrap();
        let by_id: std::collections::HashMap<&str, &MessageRecord> =
            messages.iter().map(|m| (m.id.as_str(), m)).collect();
        for id in ["p1-malformed-assistant", "p1-malformed-tool-1", "p1-malformed-tool-2"] {
            let row = by_id[id];
            assert!(row.scrubbed, "{id} must be scrubbed");
            assert_eq!(row.content, None, "{id} content must be scrubbed");
            assert_eq!(row.name, None, "{id} name must be scrubbed");
            assert_eq!(row.tool_calls_json, None, "{id} tool calls must be scrubbed");
            assert_eq!(row.sources_json, None, "{id} sources must be scrubbed");
            assert_eq!(row.attachments_json, None, "{id} attachments must be scrubbed");
            assert_eq!(row.tool_outcome, None, "{id} outcome must be scrubbed");
            let serialized = serde_json::to_string(row).unwrap();
            assert!(!serialized.contains(P1_MARKER), "{id} row leaked the marker");
            assert!(!serialized.contains("note.txt"), "{id} row leaked tool payload");
        }
        assert_eq!(by_id["p1-followup-assistant"].content.as_deref(), Some("done"));
        assert_eq!(by_id["p1-root"].content.as_deref(), Some("root context"));
        let sibling_tool = by_id["p1-sibling-tool"];
        assert!(!sibling_tool.scrubbed);
        assert_eq!(
            sibling_tool.content.as_deref(),
            Some(format!("Sibling wrote {P1_MARKER} independently").as_str())
        );
        assert!(store.get_summaries("p1-session", None).unwrap().is_empty());
        let memories = store
            .list_memories(MemoryFilter {
                include_forgotten: true,
                ..Default::default()
            })
            .unwrap();
        let tool_memory = memories.iter().find(|m| m.id == tool_memory_id).unwrap();
        assert_eq!(tool_memory.state, MemoryState::Forgotten);
        assert_eq!(tool_memory.text, None);
        assert_eq!(tool_memory.key, None);
        let sibling_memory = memories.iter().find(|m| m.id == sibling_memory_id).unwrap();
        assert_eq!(sibling_memory.state, MemoryState::Confirmed);
        assert_eq!(
            sibling_memory.text.as_deref(),
            Some(format!("Sibling wrote {P1_MARKER} independently").as_str())
        );
        let candidate = memories.iter().find(|m| m.id == candidate_id).unwrap();
        assert_eq!(candidate.state, MemoryState::Candidate);
        assert_eq!(candidate.text.as_deref(), Some("root context"));
    };

    let (tool_memory, sibling_memory, candidate) = {
        let store = MetadataStore::open(&path).unwrap();
        let ids = build(&store);
        let before = store
            .search_episodic_history("p1-session", Some("p1-followup-assistant"), P1_MARKER, None, 10)
            .unwrap();
        assert!(
            before.iter().any(|hit| hit.message_id.starts_with("p1-malformed")),
            "precondition: marker must be searchable before forget: {before:?}"
        );
        assert!(store.forget_message("p1-malformed-assistant").unwrap());
        assert_scrubbed_state(&store, &ids.0.id, &ids.1.id, &ids.2.id);
        let after = store
            .search_episodic_history("p1-session", Some("p1-followup-assistant"), P1_MARKER, None, 10)
            .unwrap();
        assert!(after.is_empty(), "forgotten branch leaked after forget: {after:?}");
        let sibling_hits = store
            .search_episodic_history("p1-session", Some("p1-sibling-tool"), P1_MARKER, None, 10)
            .unwrap();
        assert!(
            sibling_hits.iter().any(|hit| hit.message_id == "p1-sibling-tool"),
            "sibling control must remain searchable: {sibling_hits:?}"
        );
        assert!(
            sibling_hits.iter().all(|hit| !hit.message_id.starts_with("p1-malformed")),
            "search leaked a scrubbed row: {sibling_hits:?}"
        );
        ids
    };
    let reopened = MetadataStore::open(&path).unwrap();
    assert_scrubbed_state(&reopened, &tool_memory.id, &sibling_memory.id, &candidate.id);
    let rebuilt = reopened
        .rebuild_episodic_index(Some("p1-session"), |_| {
            Some((vec![1.0, 0.0], "p1-test-model".to_string()))
        })
        .unwrap();
    assert_eq!(rebuilt, 5, "only the five retained turns may be re-indexed");
    let after_rebuild = reopened
        .search_episodic_history("p1-session", Some("p1-followup-assistant"), P1_MARKER, None, 10)
        .unwrap();
    assert!(after_rebuild.is_empty(), "marker resurfaced after rebuild: {after_rebuild:?}");
    let sibling_after_rebuild = reopened
        .search_episodic_history("p1-session", Some("p1-sibling-tool"), P1_MARKER, None, 10)
        .unwrap();
    assert!(sibling_after_rebuild
        .iter()
        .any(|hit| hit.message_id == "p1-sibling-tool"));
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn forget_malformed_tool_calls_with_orphan_tool_rolls_back_visibly() {
    let store = MetadataStore::open_in_memory().unwrap();
    store
        .create_session("p1-ambig-session", None, "P1 Ambiguous", None)
        .unwrap();
    let mut root = p1_message("p1-ambig-root", None, "user", "root context", 1);
    root.session_id = "p1-ambig-session".to_string();
    let mut assistant = p1_message(
        "p1-ambig-assistant",
        Some("p1-ambig-root"),
        "assistant",
        &format!("Calling writer for {P1_MARKER}"),
        2,
    );
    assistant.session_id = "p1-ambig-session".to_string();
    assistant.tool_calls_json = Some(
        "[{\"id\":\"p1-ambig-call\",\"type\":\"function\",\"function\":{\"name\":\"write_file\",\"arguments\":\"unterminated"
            .to_string(),
    );
    let mut orphan = p1_message(
        "p1-ambig-orphan-tool",
        Some("p1-missing-parent"),
        "tool",
        &format!("Wrote {P1_MARKER}"),
        3,
    );
    orphan.session_id = "p1-ambig-session".to_string();
    orphan.name = Some("write_file".to_string());
    orphan.tool_call_id = Some("p1-ambig-call".to_string());
    orphan.tool_outcome = Some(ToolOutcomeStatus::VerifiedSuccess);
    for msg in [root, assistant, orphan] {
        store.add_session_message(&msg).unwrap();
    }
    store
        .save_summary(&SummaryRecord {
            id: "p1-ambig-summary".to_string(),
            session_id: "p1-ambig-session".to_string(),
            level: 1,
            start_message_id: Some("p1-ambig-root".to_string()),
            end_message_id: Some("p1-ambig-assistant".to_string()),
            summary_text: format!("summary {P1_MARKER}"),
            token_count: 4,
            created_at: 4,
            method: "llm".to_string(),
            degraded: false,
            failure_reason: None,
        })
        .unwrap();

    let error = store
        .forget_message("p1-ambig-assistant")
        .expect_err("ambiguous malformed linkage must fail visibly");
    assert!(
        error.to_string().contains("cannot determine paired tool ownership"),
        "unexpected error: {error:#}"
    );

    // Rollback: nothing was scrubbed.
    let messages = store.get_session_messages("p1-ambig-session").unwrap();
    let assistant = messages.iter().find(|m| m.id == "p1-ambig-assistant").unwrap();
    assert!(!assistant.scrubbed);
    assert_eq!(
        assistant.content.as_deref(),
        Some(format!("Calling writer for {P1_MARKER}").as_str())
    );
    assert!(assistant.tool_calls_json.is_some());
    let orphan = messages.iter().find(|m| m.id == "p1-ambig-orphan-tool").unwrap();
    assert!(!orphan.scrubbed);
    assert_eq!(orphan.content.as_deref(), Some(format!("Wrote {P1_MARKER}").as_str()));
    assert_eq!(store.get_summaries("p1-ambig-session", None).unwrap().len(), 1);
}
