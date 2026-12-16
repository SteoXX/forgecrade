use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::Command;

use forgecrade_domain::{Digest, IntakeStatus, ProjectAction};
use forgecrade_persistence::{
    Append, AuditActor, FixtureAction, FixtureChoice, FixtureDecision, FixtureObservation,
    FixtureProject, FixtureStart, FixtureStatus, Store, StoreError, TaskCommand, TaskTransition,
    restore_snapshot,
};
use rusqlite::Connection;

type TestResult = Result<(), Box<dyn Error>>;
const MIGRATIONS: [&str; 5] = [
    include_str!("../src/migrations/01.sql"),
    include_str!("../src/migrations/02.sql"),
    include_str!("../src/migrations/03.sql"),
    include_str!("../src/migrations/04.sql"),
    include_str!("../src/migrations/05.sql"),
];
const LEGACY_V5: &str = include_str!("fixtures/legacy-v5.sql");

fn fixture_start() -> Result<FixtureStart, serde_json::Error> {
    serde_json::from_str(
        r#"{"projectId":"atlas-demo","runId":"run-048","baseSha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","key":"start-048","task":"export-orders"}"#,
    )
}

fn legacy(path: &Path, version: u32) -> TestResult {
    let source = Connection::open(path)?;
    for ddl in MIGRATIONS.iter().take(usize::try_from(version)?) {
        source.execute_batch(ddl)?;
    }
    source.pragma_update(None, "user_version", version)?;
    if version == 5 {
        source.execute_batch(LEGACY_V5)?;
    }
    Ok(())
}

#[test]
fn creates_and_reopens_each_legacy_version_without_losing_v1_receipts() -> TestResult {
    let dir = tempfile::tempdir()?;
    // Each legacy version opens and runs outstanding DDL once.
    for version in 0..=5 {
        let path = dir.path().join(format!("v{version}.sqlite"));
        legacy(&path, version)?;
        if (1..5).contains(&version) {
            let corpus = LEGACY_V5
                .lines()
                .filter(|line| {
                    line.starts_with("INSERT INTO runs")
                        || line.starts_with("INSERT INTO operations")
                        || line.starts_with("INSERT INTO audit")
                })
                .collect::<Vec<_>>()
                .join("\n");
            let db = Connection::open(&path)?;
            db.execute_batch(&corpus)?;
        }
        let mut store = Store::open(&path)?;
        assert_eq!(store.schema_version()?, 5);
        let before = store.fixture_projection(FixtureProject::AtlasDemo)?;
        assert_eq!(before.runs.len(), usize::from(version != 0));
        drop(store);

        let mut store = Store::open(&path)?;
        assert_eq!(store.schema_version()?, 5);
        assert_eq!(store.fixture_projection(FixtureProject::AtlasDemo)?, before);
    }
    Ok(())
}

#[test]
fn preserves_unknown_schema_and_undoes_partial_ddl() -> TestResult {
    let dir = tempfile::tempdir()?;
    let future = dir.path().join("future.sqlite");
    let db = Connection::open(&future)?;
    db.execute_batch("CREATE TABLE example(x); PRAGMA user_version=999;")?;
    drop(db);
    let bytes = fs::read(&future)?;
    assert!(matches!(
        Store::open(&future),
        Err(StoreError::UnsupportedSchema(999))
    ));
    assert_eq!(fs::read(&future)?, bytes);

    let broken = dir.path().join("broken.sqlite");
    let db = Connection::open(&broken)?;
    db.execute_batch("CREATE TABLE audit(sequence INTEGER)")?;
    assert!(Store::open(&broken).is_err());
    let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(version, 0);
    assert!(
        !db.prepare("SELECT name FROM sqlite_schema WHERE name='runs'")?
            .exists([])?
    );
    Ok(())
}

#[test]
fn a_process_exit_rolls_back_ddl_and_preserves_a_confirmed_dispatch() -> TestResult {
    let dir = tempfile::tempdir()?;
    let pending = dir.path().join("pending.sqlite");
    let result = child("child_migration_exit", &pending)?;
    assert_eq!(result, Some(93));

    let db = Connection::open(&pending)?;
    let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(version, 0);
    assert!(
        !db.prepare("SELECT name FROM sqlite_schema WHERE name='runs'")?
            .exists([])?
    );
    drop(db);

    let result = child("child_dispatch_exit", &pending)?;
    assert_eq!(result, Some(93));
    let mut store = Store::open(&pending)?;
    let queued_key = fixture_start()?;
    let durable = store.fixture_request(&queued_key, 2000)?;
    assert_eq!(durable.status, FixtureStatus::Running);
    assert!(store.fixture_claim(&durable, 2001)?.is_none());
    let uncertain = store.fixture_reconcile(&durable, FixtureObservation::Uncertain, 2002)?;
    assert_eq!(uncertain.current.status, FixtureStatus::Paused);
    assert_eq!(
        store
            .fixture_projection(FixtureProject::AtlasDemo)?
            .events
            .len(),
        3
    );
    Ok(())
}

fn child(test: &str, path: &Path) -> Result<Option<i32>, Box<dyn Error>> {
    let status = Command::new(std::env::current_exe()?)
        .args(["--exact", test, "--nocapture"])
        .env("FORGECRADE_TEST_CRASH_DB", path)
        .status()?;
    Ok(status.code())
}

#[test]
fn child_migration_exit() -> TestResult {
    if let Some(path) = std::env::var_os("FORGECRADE_TEST_CRASH_DB") {
        let db = Connection::open(path)?;
        db.execute_batch("BEGIN IMMEDIATE")?;
        db.execute_batch(MIGRATIONS[0])?;
        db.pragma_update(None, "user_version", 1)?;
        std::process::exit(93);
    }
    Ok(())
}

#[test]
fn child_dispatch_exit() -> TestResult {
    if let Some(path) = std::env::var_os("FORGECRADE_TEST_CRASH_DB") {
        let mut store = Store::open(Path::new(&path))?;
        let run = store.fixture_request(&fixture_start()?, 1000)?;
        assert!(store.fixture_claim(&run, 1001)?.is_some());
        std::process::exit(93);
    }
    Ok(())
}

#[test]
fn legacy_corpus_replays_receipts_with_identical_keys_and_pending_gates() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("old.sqlite");
    legacy(&path, 5)?;
    let mut store = Store::open(&path)?;
    let view = store.fixture_projection(FixtureProject::AtlasDemo)?;
    assert_eq!(
        view.events
            .iter()
            .map(|event| event.sequence)
            .collect::<Vec<_>>(),
        [4, 3, 2, 1]
    );
    let run = store.fixture_request(&fixture_start()?, 1020)?;
    assert_eq!(run.status, FixtureStatus::AwaitingApproval);
    assert_eq!(run.version, 4);
    let gate = run
        .approval
        .ok_or("fixture gate missing from legacy database")?;
    let decision = FixtureDecision {
        project_id: run.project_id,
        run_id: run.run_id,
        base_sha: run.base_sha,
        key: "approval-048".into(),
        approval_id: gate.id,
        actor: AuditActor::LocalReviewer,
        action: FixtureAction::RecordResult,
        choice: FixtureChoice::Approve,
    };
    assert!(matches!(
        store.fixture_decide(&decision, gate.expires_at),
        Err(StoreError::Conflict(_))
    ));
    assert_eq!(
        store.fixture_decide(&decision, gate.expires_at - 1)?.status,
        FixtureStatus::Completed
    );
    assert_eq!(store.fixture_decide(&decision, gate.expires_at)?.version, 5);

    let task = store.task_command(
        &TaskCommand::Register {
            key: "task-register",
        },
        1021,
        |_| Err(StoreError::Conflict("replayed callback must not execute")),
    )?;
    let Append::Replayed(task) = task else {
        return Err("task registration receipt failed to replay".into());
    };
    let Some(TaskTransition::AwaitingApproval { gate, diff }) =
        task.events.last().map(|event| &event.transition)
    else {
        return Err("legacy M2 gate missing".into());
    };
    assert!(diff.contains("forgecrade · synthetic M2 fixture"));
    assert_eq!(gate.expires_at, 901001);
    let command = TaskCommand::Decide {
        key: "task-decision",
        gate,
        choice: FixtureChoice::Reject,
    };
    let outcome = store.task_command(&command, 1022, |_| {
        Ok(TaskTransition::Rejected {
            approval_id: gate.id,
            actor: AuditActor::LocalReviewer,
        })
    })?;
    assert!(outcome.added());
    assert_eq!(store.task_state()?.events.len(), 6);

    let root = "b".repeat(64).parse::<Digest>()?;
    let entry = store
        .projects_in(root)?
        .pop()
        .ok_or("missing legacy project")?;
    let view = store.read_project(root, entry.id)?;
    assert_eq!(view.version, 3);
    assert_eq!(view.runs[0].status, IntakeStatus::NeedsInput);
    assert_eq!(view.runs[0].answers[0].answer, "The café fixture.");
    assert_eq!(view.runs[0].pending, "Which fixture?");
    let events = store.project_events(root, entry.id)?;
    assert!(matches!(
        store.append_project_event(root, &events[0].data, 1200)?,
        Append::Replayed(_)
    ));
    assert_eq!(store.project_events(root, entry.id)?.len(), 2);

    let backup = store.backup()?;
    assert_eq!(backup.summary().projects, 1);
    assert_eq!(backup.summary().fixture_runs, 1);
    assert_eq!(backup.summary().task_events, 6);
    let restored = backup.restore_in(dir.path())?;
    assert_eq!(backup.summary(), restored.summary());
    assert_ne!(restored.path(), path);
    Ok(())
}

#[test]
fn scoped_registration_is_idempotent_and_path_is_bound_in_same_transaction() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.sqlite");
    let mut store = Store::open(&path)?;
    let root = "d".repeat(64).parse::<Digest>()?;
    let identity = "c".repeat(64).parse::<Digest>()?;
    let key = "10000000-0000-4000-8000-000000000001".parse()?;
    let local = dir.path().join("Répertoire synthétique");
    let first = store.register_project(root, "fixture", identity, key, 1000, Some(&local))?;
    let second = store.register_project(root, "fixture", identity, key, 1200, Some(&local))?;
    assert_eq!(first, second);
    assert_eq!(store.project_directory(first.id)?, Some(local));
    assert!(matches!(
        store.register_project(root, "different", identity, key, 1001, None),
        Err(StoreError::Conflict(_))
    ));
    let different = "e".repeat(64).parse::<Digest>()?;
    assert!(store.projects_in(different)?.is_empty());
    assert!(matches!(
        store.read_project(different, first.id),
        Err(StoreError::Conflict(_))
    ));
    let event: ProjectAction = serde_json::from_value(serde_json::json!({
        "action": "configure",
        "project": first.id,
        "key": "20000000-0000-4000-8000-000000000002",
        "version": 1,
        "profile": "test"
    }))?;
    let added = store.append_project_event(root, &event, 1201)?;
    assert!(added.added());
    let mut competing = Store::open(&path)?;
    assert!(!competing.append_project_event(root, &event, 1220)?.added());
    assert_eq!(competing.read_project(root, first.id)?.version, 2);
    Ok(())
}

#[test]
fn sqlite_backup_has_wal_writes_and_never_replaces_destination_or_live_state() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("live.sqlite");
    let mut store = Store::open(&path)?;
    let intent = store.fixture_request(&fixture_start()?, 1000)?;
    let backup = store.backup()?;
    assert_eq!(backup.summary().fixture_runs, 1);
    let saved = dir.path().join("saved.sqlite");
    backup.save(&saved)?;
    assert!(backup.save(&saved).is_err());
    assert!(store.fixture_claim(&intent, 1001)?.is_some());
    let restored = restore_snapshot(&saved, &backup.summary().sha256, dir.path())?;
    let mut restored_store = Store::open(restored.path())?;
    assert_eq!(
        restored_store
            .fixture_projection(FixtureProject::AtlasDemo)?
            .runs[0]
            .status,
        FixtureStatus::Queued
    );
    assert_eq!(
        store.fixture_projection(FixtureProject::AtlasDemo)?.runs[0].status,
        FixtureStatus::Running
    );
    fs::write(&saved, b"tampered")?;
    assert!(matches!(
        restore_snapshot(&saved, &backup.summary().sha256, dir.path()),
        Err(StoreError::Invalid(_))
    ));
    Ok(())
}

#[test]
fn inconsistent_project_history_prevents_snapshot() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("legacy.sqlite");
    legacy(&path, 5)?;
    let mut store = Store::open(&path)?;
    let db = Connection::open(&path)?;
    db.execute_batch(
        "INSERT INTO project_events(project, version, at, key, body)
         SELECT project,version+4,at,NULL,body FROM project_events WHERE version=2;",
    )?;
    assert!(matches!(store.backup(), Err(StoreError::Invalid(_))));
    Ok(())
}

#[test]
fn failed_audit_insert_does_not_consume_command_receipt() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.sqlite");
    let mut store = Store::open(&path)?;
    let db = Connection::open(&path)?;
    db.execute_batch("CREATE TRIGGER blocked BEFORE INSERT ON audit BEGIN SELECT RAISE(ABORT,'fixture failure'); END;")?;
    let intent = fixture_start()?;
    assert!(store.fixture_request(&intent, 1000).is_err());
    assert!(
        store
            .fixture_projection(FixtureProject::AtlasDemo)?
            .runs
            .is_empty()
    );
    db.execute_batch("DROP TRIGGER blocked")?;
    let recorded = store.fixture_request(&intent, 1100)?;
    assert_eq!(recorded.version, 1);
    Ok(())
}

#[test]
fn attaches_legacy_project_directory_only_once_after_matching_original_scope() -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("legacy.sqlite");
    legacy(&path, 5)?;
    let mut store = Store::open(&path)?;
    let root = "b".repeat(64).parse::<Digest>()?;
    let identity = "c".repeat(64).parse::<Digest>()?;
    let mismatch = "d".repeat(64).parse::<Digest>()?;
    let entry = store
        .projects_in(root)?
        .pop()
        .ok_or("missing legacy project")?;
    let directory = dir.path().join("Raccolta di prova");
    assert_eq!(store.project_directory(entry.id)?, None);
    assert!(matches!(
        store.attach_project_directory(entry.id, mismatch, identity, &directory),
        Err(StoreError::Conflict(_))
    ));
    assert!(matches!(
        store.attach_project_directory(entry.id, root, mismatch, &directory),
        Err(StoreError::Conflict(_))
    ));
    store.attach_project_directory(entry.id, root, identity, &directory)?;
    assert!(matches!(
        store.attach_project_directory(entry.id, root, identity, &dir.path().join("other")),
        Err(StoreError::Conflict(_))
    ));
    assert_eq!(store.project_directory(entry.id)?, Some(directory));
    assert_eq!(store.read_project(root, entry.id)?.version, 3);
    Ok(())
}

#[cfg(unix)]
#[test]
fn rejects_a_different_database_reopened_during_backup() -> TestResult {
    use std::cell::Cell;

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("live.sqlite");
    let replaced = dir.path().join("replacement.sqlite");
    let displaced = dir.path().join("displaced.sqlite");

    let mut store = Store::open(&path)?;
    let intent = fixture_start()?;
    store.fixture_request(&intent, 1000)?;
    store.backup()?.save(&replaced)?;
    let connection = Connection::open(&replaced)?;
    // The alternate journal has identical rows, except for one valid operation
    // receipt. Counts and semantic replay of the run and its audit still match.
    connection.execute("UPDATE operations SET hash=?1", ["b".repeat(64)])?;
    drop(connection);

    let swapped = Cell::new(false);
    let backup = store.backup_with_invoice::<serde_json::Value>(|_| {
        if !swapped.replace(true) {
            fs::rename(&path, &displaced)?;
            // Keep the original open descriptors usable without exposing their
            // WAL to the newly opened connection for the replacement path.
            for extension in ["sqlite-wal", "sqlite-shm"] {
                let current = path.with_extension(extension);
                if current.exists() {
                    fs::rename(current, displaced.with_extension(extension))?;
                }
            }
            fs::rename(&replaced, &path)?;
        }
        Ok(())
    });
    assert!(matches!(
        backup,
        Err(StoreError::Invalid("snapshot inventory mismatch"))
    ));
    Ok(())
}

#[test]
fn concurrent_first_open_converges_on_the_migrated_wal_database() -> TestResult {
    use std::{sync::Barrier, thread};

    let area = tempfile::tempdir()?;
    for round in 0..8 {
        let path = area.path().join(format!("journal-{round}.sqlite"));
        let start = Barrier::new(4);
        thread::scope(|scope| -> TestResult {
            let peers = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        Store::open(&path)?.schema_version()
                    })
                })
                .collect::<Vec<_>>();
            for peer in peers {
                assert_eq!(peer.join().map_err(|_| "worker failed")??, 5);
            }
            Ok(())
        })?;
        let db = Connection::open(path)?;
        let mode: String = db.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
        assert_eq!(mode, "wal");
    }
    Ok(())
}

#[test]
fn current_wal_database_reopens_for_readers_during_a_write() -> TestResult {
    let area = tempfile::tempdir()?;
    let path = area.path().join("current.sqlite");
    let store = Store::open(&path)?;
    let writer = Connection::open(&path)?;
    writer.execute_batch("BEGIN IMMEDIATE")?;
    // A current schema requires neither migration nor a journal mode change.
    // Wait for this read before releasing the writer to make the race deterministic.
    let reader = Store::open(&path)?;
    assert_eq!(reader.schema_version()?, store.schema_version()?);
    writer.execute_batch("ROLLBACK")?;
    Ok(())
}
