use std::error::Error;
use std::fs;
use std::process::Command;

use forgecrade_archive::{ArchiveError, capture, restore};
use forgecrade_domain::Digest;
use forgecrade_git::IsolatedRepository;
use forgecrade_persistence::{Store, TaskCommand, TaskRuntime, TaskTransition};

type TestResult = Result<(), Box<dyn Error>>;

#[test]
fn captures_task_git_objects_and_sqlite_and_restores_without_checkout() -> TestResult {
    let source = tempfile::tempdir()?;
    let root = fs::canonicalize(source.path())?;
    let state = root.join("forgecrade.sqlite");
    let toy = root.join("toy");
    fs::create_dir(&toy)?;
    let isolated = IsolatedRepository::create(&toy.join("repo"))?;
    let base = isolated.seed(
        &[("README.md", b"Synthetic fixture\n")],
        "archive test base",
    )?;
    let head_before = isolated.repository().head("main")?;
    let mut store = Store::open(&state)?;
    store.task_command(
        &TaskCommand::Register {
            key: "archive-task",
        },
        1_000,
        |_| {
            Ok(TaskTransition::Registered {
                base_sha: base
                    .parse()
                    .map_err(|_| forgecrade_persistence::StoreError::Invalid("fixture SHA"))?,
                runtime: TaskRuntime::Fixture,
            })
        },
    )?;

    let snapshot = capture(&root, &mut store)?;
    assert_eq!(snapshot.repositories, 1);
    let restored = restore(&root, snapshot.digest, None)?;
    assert_eq!(restored.repositories, 1);
    assert_eq!(restored.receipts, 0);
    assert_eq!(restored.unresolved, 0);
    let directory = root.join("restored").join(restored.folder);
    assert!(directory.join("HISTORY.json").is_file());
    assert!(directory.join("toy/repo.git/objects").is_dir());
    assert!(!directory.join("toy/repo.git/README.md").exists());
    // Set the bare repository as the process working directory through the OS.
    // Git for Windows need not interpret a verbatim Windows path as an argument.
    let tip = Command::new("git")
        .current_dir(directory.join("toy/repo.git"))
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .args(["rev-parse", "--verify", "refs/heads/main^{commit}"])
        .output()?;
    assert!(tip.status.success(), "git rev-parse exited {}", tip.status);
    assert_eq!(String::from_utf8(tip.stdout)?.trim(), base);
    assert_eq!(isolated.repository().head("main")?, head_before);
    assert_eq!(store.task_state()?.events.len(), 1);
    Ok(())
}

#[test]
fn rejects_scope_and_corrupt_pack_without_creating_a_restored_tree() -> TestResult {
    let source = tempfile::tempdir()?;
    let root = fs::canonicalize(source.path())?;
    let mut store = Store::open(&root.join("forgecrade.sqlite"))?;
    let scope = "b".repeat(64).parse::<Digest>()?;
    let different = "c".repeat(64).parse::<Digest>()?;
    store.register_project(
        scope,
        "synthetic",
        "d".repeat(64).parse()?,
        "00000000-0000-4000-8000-000000000001".parse()?,
        1_000,
        None,
    )?;
    let toy = root.join("toy");
    fs::create_dir(&toy)?;
    let repo = IsolatedRepository::create(&toy.join("repo"))?;
    let base = repo.seed(
        &[("README.md", b"Synthetic fixture\n")],
        "archive tamper test",
    )?;
    store.task_command(
        &TaskCommand::Register {
            key: "archive-task",
        },
        1_000,
        |_| {
            Ok(TaskTransition::Registered {
                base_sha: base
                    .parse()
                    .map_err(|_| forgecrade_persistence::StoreError::Invalid("fixture SHA"))?,
                runtime: TaskRuntime::Fixture,
            })
        },
    )?;
    let snapshot = capture(&root, &mut store)?;
    assert!(matches!(
        restore(&root, snapshot.digest, Some(different)),
        Err(ArchiveError::Invalid(_))
    ));
    assert_eq!(fs::read_dir(root.join("restored"))?.count(), 0);

    let pack_path = root
        .join("snapshots")
        .join(snapshot.digest.as_str())
        .join("objects-0.pack");
    let mut pack = fs::read(&pack_path)?;
    pack[16] ^= 0x20;
    fs::write(pack_path, pack)?;
    assert!(matches!(
        restore(&root, snapshot.digest, Some(scope)),
        Err(ArchiveError::Invalid(_))
    ));
    assert_eq!(fs::read_dir(root.join("restored"))?.count(), 0);
    assert_eq!(repo.repository().head("main")?, base);
    Ok(())
}

#[test]
fn refuses_pending_sidecar_and_retains_independent_invoice_database() -> TestResult {
    let source = tempfile::tempdir()?;
    let root = fs::canonicalize(source.path())?;
    let mut store = Store::open(&root.join("forgecrade.sqlite"))?;
    let invoice = Store::open(&root.join("invoice.sqlite"))?;
    drop(invoice);
    let pending = root.join("forgecrade.sqlite.check-synthetic");
    fs::write(&pending, "pending fixture")?;
    assert!(matches!(
        capture(&root, &mut store),
        Err(ArchiveError::Busy)
    ));
    fs::remove_file(pending)?;
    let snapshot = capture(&root, &mut store)?;
    let restored = restore(&root, snapshot.digest, None)?;
    assert!(
        root.join("restored")
            .join(restored.folder)
            .join("invoice.sqlite")
            .is_file()
    );
    assert_eq!(restored.repositories, 0);
    Ok(())
}

#[test]
fn keeps_native_minutes_ledger_with_its_git_history() -> TestResult {
    let source = tempfile::tempdir()?;
    let root = fs::canonicalize(source.path())?;
    let minutes = root.join("minutes");
    fs::create_dir(&minutes)?;
    let isolated = IsolatedRepository::create(&minutes.join("repo"))?;
    let base = isolated.seed(
        &[("format.mjs", b"export const format = (n) => n;\n")],
        "native minutes base",
    )?;
    let info = serde_json::json!({
        "version": 1,
        "project": { "run": "00000000-0000-4000-8000-000000000001" , "base": base },
        "identity": isolated.repository().identity(),
        "index_hash": "1".repeat(64),
        "events": [{
            "kind": "started",
            "at": 1000,
            "implementer": "00000000-0000-4000-8000-000000000002",
            "reviewer": "00000000-0000-4000-8000-000000000003"
        }]
    });
    fs::write(
        minutes.join("rust-journal-v1.json"),
        serde_json::to_vec(&info)?,
    )?;
    let mut store = Store::open(&root.join("forgecrade.sqlite"))?;
    for (field, role) in [("implementer", "minutes"), ("reviewer", "inspect")] {
        let id = info["events"][0][field].as_str().unwrap();
        let pending = minutes.join(format!("pending-{id}"));
        let receipts = pending.join("role-private/t3-receipts");
        fs::create_dir_all(&receipts)?;
        for ext in ["receipt", "attestation"] {
            let path = receipts.join(format!("{id}-{role}.{ext}"));
            fs::write(&path, b"synthetic durable evidence")?;
            assert!(matches!(
                capture(&root, &mut store),
                Err(ArchiveError::Invalid("unconsolidated Minutes role"))
            ));
            assert_eq!(fs::read(&path)?, b"synthetic durable evidence");
        }
        fs::remove_dir_all(pending)?;
    }
    let mut started = info.clone();
    started["events"][0]["offline"] = true.into();
    let ledger = minutes.join("rust-journal-v1.json");
    fs::write(&ledger, serde_json::to_vec(&started)?)?;
    let pending = minutes.join(format!(
        "pending-{}",
        started["events"][0]["implementer"].as_str().unwrap()
    ));
    let role = pending.join("role-private");
    fs::create_dir_all(role.join("repo"))?;
    let prep = capture(&root, &mut store)?;
    let copy = restore(&root, prep.digest, None)?;
    assert_eq!((copy.unresolved, copy.receipts), (1, 0));
    assert!(
        !root
            .join("restored")
            .join(copy.folder)
            .join("minutes")
            .join(pending.file_name().unwrap())
            .exists()
    );
    fs::create_dir(role.join("t3-receipts"))?;
    fs::write(role.join("t3-receipts/unmatched.receipt"), b"incomplete")?;
    assert!(capture(&root, &mut store).is_err());
    fs::remove_dir_all(pending)?;
    fs::write(ledger, serde_json::to_vec(&info)?)?;
    let snapshot = capture(&root, &mut store)?;
    assert_eq!(snapshot.repositories, 1);
    let restored = restore(&root, snapshot.digest, None)?;
    assert_eq!(restored.unresolved, 1);
    let directory = root.join("restored").join(restored.folder);
    assert!(directory.join("minutes/repo.git/objects").is_dir());
    let bytes = fs::read(directory.join("records.json"))?;
    let recovered: serde_json::Value = serde_json::from_slice(&bytes)?;
    assert_eq!(recovered["nativeMinutes"]["journal"], info);
    Ok(())
}

#[cfg(unix)]
#[test]
fn captures_when_the_system_temporary_directory_uses_an_alias() -> TestResult {
    use std::os::unix::fs::symlink;

    let source = tempfile::tempdir()?;
    let root = fs::canonicalize(source.path())?;
    let actual = root.join("system-temp");
    let alias = root.join("temporary-path-alias");
    fs::create_dir(&actual)?;
    symlink(&actual, &alias)?;

    // The test subprocess receives the alias as its system temporary directory.
    // The private state root within it is canonicalized as in Client::open_at.
    let result = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "captures_task_git_objects_and_sqlite_and_restores_without_checkout",
        ])
        .env("TMPDIR", &alias)
        .output()?;
    assert!(
        result.status.success(),
        "archive under aliased temporary directory failed: {}",
        String::from_utf8_lossy(&result.stdout)
    );
    assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
    Ok(())
}

#[test]
#[ignore = "requires three synthetic v1 snapshots generated by the original local application"]
fn restores_original_text_workflows_without_operational_authority() -> TestResult {
    let inputs =
        std::env::var_os("FORGECRADE_V1_TEXT_SNAPSHOTS").ok_or("missing synthetic snapshots")?;
    let paths: Vec<_> = std::env::split_paths(&inputs).collect();
    assert_eq!(paths.len(), 3);
    for (phase, path) in ["paused", "gate", "delivered"].into_iter().zip(paths) {
        let root = tempfile::tempdir()?;
        let root_path = root.path().canonicalize()?;
        let digest: Digest = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("digest")?
            .parse()?;
        let copy = root_path.join("snapshots").join(digest.as_str());
        forgecrade_platform::private_directory()
            .recursive(true)
            .create(&copy)?;
        for entry in fs::read_dir(path)? {
            let item = entry?;
            assert!(item.file_type()?.is_file());
            fs::copy(item.path(), copy.join(item.file_name()))?;
        }
        let restored =
            restore(&root_path, digest, None).map_err(|error| format!("{phase}: {error}"))?;
        assert_eq!(restored.projects, 1);
        assert_eq!(restored.version, 1);
        assert!(
            forgecrade_platform::require_operational(
                &root_path.join("restored").join(restored.folder)
            )
            .is_err()
        );
    }
    Ok(())
}
