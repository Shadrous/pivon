#[allow(unused_imports)]
use super::admission::*;
use super::*;
use rusqlite::params;
use std::fs::OpenOptions;
use std::sync::Barrier;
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
fn profile_admission_rejects_independent_owners_and_serializes_promoters() {
    let (root, path) = scheduled_test_db("profile-admission");
    let first = MetadataStore::open(&path).unwrap();
    let second = MetadataStore::open(&path).unwrap();
    let gate = Arc::new(Barrier::new(3));

    let (first_promoted, second_promoted) = std::thread::scope(|scope| {
        let first_gate = gate.clone();
        let first_store = &first;
        let first = scope.spawn(move || {
            first_gate.wait();
            first_store
                .try_exclusive_profile_admission()
                .map(|guard| guard.is_some())
        });
        let second_gate = gate.clone();
        let second_store = &second;
        let second = scope.spawn(move || {
            second_gate.wait();
            second_store
                .try_exclusive_profile_admission()
                .map(|guard| guard.is_some())
        });
        gate.wait();
        (first.join().unwrap(), second.join().unwrap())
    });
    assert!(!matches!(first_promoted, Ok(true)));
    assert!(!matches!(second_promoted, Ok(true)));

    drop(second);
    let guard = first
        .try_exclusive_profile_admission()
        .unwrap()
        .expect("the sole remaining owner can promote");
    drop(guard);
    drop(first);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn profile_admission_child_process_owner_blocks_restore_promotion() {
    const DATABASE_ENV: &str = "PIVON_PROFILE_LOCK_CHILD_DATABASE";
    const READY_ENV: &str = "PIVON_PROFILE_LOCK_CHILD_READY";
    const RELEASE_ENV: &str = "PIVON_PROFILE_LOCK_CHILD_RELEASE";

    if let (Ok(database), Ok(ready), Ok(release)) = (
        std::env::var(DATABASE_ENV),
        std::env::var(READY_ENV),
        std::env::var(RELEASE_ENV),
    ) {
        let store = MetadataStore::open(Path::new(&database)).unwrap();
        fs::write(&ready, b"ready").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !Path::new(&release).exists() {
            assert!(
                Instant::now() < deadline,
                "parent did not release child owner"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(store);
        return;
    }

    let (root, database) = scheduled_test_db("profile-admission-child");
    let ready = root.join("child.ready");
    let release = root.join("child.release");
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("metadata::tests::profile_admission_child_process_owner_blocks_restore_promotion")
        .arg("--nocapture")
        .env(DATABASE_ENV, &database)
        .env(READY_ENV, &ready)
        .env(RELEASE_ENV, &release)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready.exists() {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("profile-lock child exited before acquiring its store: {status}");
        }
        if Instant::now() >= deadline {
            let _ = fs::write(&release, b"release");
            let _ = child.wait();
            panic!("profile-lock child did not acquire its store in time");
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    let owner = MetadataStore::open(&database).unwrap();
    let blocked = owner.try_exclusive_profile_admission();
    fs::write(&release, b"release").unwrap();
    let child_status = child.wait().unwrap();
    assert!(
        child_status.success(),
        "profile-lock child failed: {child_status}"
    );
    assert!(
        blocked.is_err(),
        "a live child process must block restore admission"
    );

    let guard = owner
        .try_exclusive_profile_admission()
        .unwrap()
        .expect("promotion should succeed after the child owner exits");
    drop(guard);
    drop(owner);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn profile_admission_clones_do_not_block_their_shared_owner() {
    let (root, path) = scheduled_test_db("profile-admission-clone");
    let store = MetadataStore::open(&path).unwrap();
    let runtime_policy_clone = store.clone();
    let guard = runtime_policy_clone
        .try_exclusive_profile_admission()
        .unwrap()
        .expect("a clone shares the existing OS lock handle");
    drop(guard);
    drop(runtime_policy_clone);
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn profile_admission_shared_reacquire_failure_is_read_only_and_recoverable() {
    let (root, path) = scheduled_test_db("profile-admission-reacquire");
    let store = MetadataStore::open(&path).unwrap();
    store.fail_next_profile_admission_reacquire_for_test();
    let mut guard = store
        .try_exclusive_profile_admission()
        .unwrap()
        .expect("file-backed store has profile admission");
    let error = guard
        .finish()
        .expect_err("injected reacquisition failure must be reported");
    assert!(error.to_string().contains("admission was lost"));
    let query_only = store
        .conn
        .lock()
        .unwrap()
        .query_row("PRAGMA query_only", [], |row| row.get::<_, i64>(0))
        .unwrap();
    assert_eq!(query_only, 1, "the lost owner must remain fail-closed");

    let mut recovered = store
        .try_exclusive_profile_admission()
        .unwrap()
        .expect("a later attempt should reacquire shared ownership before promotion");
    recovered.finish().unwrap();
    let query_only = store
        .conn
        .lock()
        .unwrap()
        .query_row("PRAGMA query_only", [], |row| row.get::<_, i64>(0))
        .unwrap();
    assert_eq!(query_only, 0);
    drop(recovered);
    drop(guard);
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn failed_query_only_transition_replaces_connection_with_read_only_database() {
    let (root, path) = scheduled_test_db("profile-admission-read-only");
    let store = MetadataStore::open(&path).unwrap();
    store.fail_next_profile_query_only_enable_for_test();
    let mut guard = store
        .try_exclusive_profile_admission()
        .unwrap()
        .expect("file-backed store has profile admission");
    let error = guard
        .finish()
        .expect_err("read-only fallback must surface uncertain runtime refresh");
    assert!(error.to_string().contains("read-only"));
    assert_eq!(
        *store
            .profile_admission
            .as_ref()
            .unwrap()
            .mode
            .lock()
            .unwrap(),
        ProfileAdmissionMode::SharedReadOnly
    );
    assert!(store
        .create_session("must-not-write", None, "must remain blocked")
        .is_err());
    let reopened = MetadataStore::open(&path).unwrap();
    assert!(reopened.get_session("must-not-write").unwrap().is_none());
    drop(reopened);
    drop(guard);
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn failed_read_only_fallback_quarantines_all_sql_until_recovery() {
    let (root, path) = scheduled_test_db("profile-admission-fail-closed");
    let store = MetadataStore::open(&path).unwrap();
    store.fail_next_profile_query_only_enable_for_test();
    store.fail_next_profile_read_only_fallback_for_test();
    let mut guard = store
        .try_exclusive_profile_admission()
        .unwrap()
        .expect("file-backed store has profile admission");
    let error = guard
        .finish()
        .expect_err("failed query-only and read-only fallback must be surfaced");
    assert!(error.to_string().contains("read-only fallback failed"));
    assert_eq!(
        *store
            .profile_admission
            .as_ref()
            .unwrap()
            .mode
            .lock()
            .unwrap(),
        ProfileAdmissionMode::Exclusive,
        "do not release profile admission when the owner cannot establish read-only mode"
    );
    assert!(store
        .create_session("must-not-write", None, "must remain blocked")
        .is_err());
    assert!(store.list_sessions().is_err());
    drop(guard);
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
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
    assert!(error.to_string().contains("undergoing restore"));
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

    // Import/restore can insert rows without the normal completion-time
    // retention pass, so seed the database directly to exercise the read bound.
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

    // Check hash retrieval
    let hash = store.get_document_hash("src/main.rs").unwrap();
    assert_eq!(hash.as_deref(), Some("hash_abc_123"));

    // Hydrate chunk
    let chunk_meta = store.get_chunk("c1").unwrap().unwrap();
    assert_eq!(chunk_meta.doc_path, "src/main.rs");
    assert_eq!(chunk_meta.start_line, 1);
    assert_eq!(chunk_meta.content, "fn main() { println!(\"Hello\"); }");

    // Hydrate multiple chunks
    let hydrated = store
        .get_chunks_by_ids(&["c1".to_string(), "c2".to_string()])
        .unwrap();
    assert_eq!(hydrated.len(), 2);
    assert_eq!(hydrated[0].id, "c1");
    assert_eq!(hydrated[1].id, "c2");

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
        .create_session("sess_1", None, "First Session")
        .unwrap();
    assert_eq!(s1.id, "sess_1");
    assert_eq!(s1.title, "First Session");
    assert!(!s1.is_summarizing);

    // Toggle summarizing flag
    store.set_session_summarizing("sess_1", true).unwrap();
    let fetched = store.get_session("sess_1").unwrap().unwrap();
    assert!(fetched.is_summarizing);

    store.set_session_summarizing("sess_1", false).unwrap();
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
        .create_session("parent", None, "Parent")
        .unwrap();

    // The second database owner adds a branch after the deleting owner
    // could have performed its own list-based preflight.
    branching_owner
        .create_session("child", Some("parent"), "Child")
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
        branching_owner.create_session("late-child", Some("parent"), "Must not outlive its parent");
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
        .create_session("source-session", None, "Source leaf")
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
        .create_session("sess_tree", None, "Tree Test")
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
        .create_session("sess_sum", None, "Summary Test")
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

    let latest = store.get_latest_summary("sess_sum").unwrap().unwrap();
    assert_eq!(latest.level, 2);
    assert_eq!(latest.summary_text, s2.summary_text);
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

    // Update task1 run as completed (one-shot, next_run_at: None -> disables task)
    store
        .update_task_run("task_shutdown", None, "success")
        .unwrap();
    let fetched_task1 = store.get_scheduled_task("task_shutdown").unwrap().unwrap();
    assert!(!fetched_task1.enabled);
    assert_eq!(fetched_task1.run_count, 1);
    assert_eq!(fetched_task1.last_status.as_deref(), Some("success"));

    // Query due tasks at timestamp 2500 -> task1 is disabled, task2 is due
    let due_2500 = store.get_due_tasks(2500).unwrap();
    assert_eq!(due_2500.len(), 1);
    assert_eq!(due_2500[0].id, "task_dinner");

    // Update task2 recurring next_run_at to 3000
    store
        .update_task_run("task_dinner", Some(3000), "success")
        .unwrap();
    let fetched_task2 = store.get_scheduled_task("task_dinner").unwrap().unwrap();
    assert!(fetched_task2.enabled);
    assert_eq!(fetched_task2.run_count, 1);
    assert_eq!(fetched_task2.next_run_at, 3000);

    // Delete task
    assert!(store.delete_scheduled_task("task_shutdown").unwrap());
    assert_eq!(store.list_scheduled_tasks(false).unwrap().len(), 1);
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
        .create_session("sess_export", None, "Rust Architecture Discussion")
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

    // 6. Test Full Backup JSON
    let backup_json = store.export_full_backup_json().unwrap();
    assert!(backup_json.contains("\"version\": \"0.6.0\""));
    assert!(backup_json.contains("sess_export"));
    assert!(backup_json.contains("doc.rust-lang.org"));

    // 7. Test Clear Session History
    store.clear_session_history().unwrap();
    let stats_after_clear = store.get_storage_stats().unwrap();
    assert_eq!(stats_after_clear.session_count, 0);
    assert_eq!(stats_after_clear.message_count, 0);
    assert_eq!(stats_after_clear.summary_count, 0);
    // Trust domains should still be retained after session history clear
    assert_eq!(stats_after_clear.trust_domain_count, seed_count);
}
