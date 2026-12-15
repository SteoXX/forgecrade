#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use forgecrade_domain::Sha;
use forgecrade_persistence::{
    Append, FixtureChoice, Store, TaskCommand, TaskFailure, TaskGate, TaskRuntime, TaskState,
    TaskTransition,
};
use forgecrade_task::{TaskError, TaskService};
use tempfile::TempDir;

struct Toy {
    _temporary: TempDir,
    database: PathBuf,
    root: PathBuf,
    service: TaskService,
}

impl Toy {
    fn new() -> Self {
        let temporary =
            tempfile::tempdir().unwrap_or_else(|error| panic!("temporary state: {error}"));
        let path = temporary
            .path()
            .canonicalize()
            .unwrap_or_else(|error| panic!("canonical state: {error}"));
        let root = path.join("toy");
        let service = TaskService::new(&root);
        Self {
            _temporary: temporary,
            database: path.join("local.sqlite"),
            root,
            service,
        }
    }

    fn queued(&self, store: &mut Store) -> Sha {
        let state = self
            .service
            .command(
                store,
                &TaskCommand::Register {
                    key: "register-toy",
                },
            )
            .unwrap_or_else(|error| panic!("register Atlas Toy: {error:?}"))
            .into_value();
        let TaskTransition::Registered { base_sha, .. } = state.events[0].transition else {
            panic!("registration event missing")
        };
        self.service
            .command(
                store,
                &TaskCommand::Start {
                    key: "start-toy",
                    base_sha,
                },
            )
            .unwrap_or_else(|error| panic!("queue Atlas Toy: {error:?}"));
        base_sha
    }

    fn evidence(&self) -> PathBuf {
        let mut trees = fs::read_dir(self.root.join("state/worktrees/repo"))
            .unwrap_or_else(|error| panic!("worktree root: {error}"));
        let path = trees
            .next()
            .and_then(std::result::Result::ok)
            .map(|row| row.path())
            .unwrap_or_else(|| panic!("expected exactly one worktree"));
        assert!(
            trees.next().is_none(),
            "one durable dispatch can create only one worktree"
        );
        path.join("evidence.txt")
    }
}

fn last(state: &TaskState) -> &TaskTransition {
    match state.events.last() {
        Some(event) => &event.transition,
        None => panic!("missing task event"),
    }
}

fn gate(state: &TaskState) -> TaskGate {
    match last(state) {
        TaskTransition::AwaitingApproval { gate, .. } => gate.clone(),
        other => panic!("expected approval, found {other:?}"),
    }
}

fn original(path: &Path) -> Vec<Vec<u8>> {
    [".git/HEAD", ".git/index", "README.md"]
        .into_iter()
        .map(|name| {
            fs::read(path.join(name))
                .unwrap_or_else(|error| panic!("original checkout {name}: {error}"))
        })
        .collect()
}

#[test]
fn restart_confirms_one_exact_diff_and_decision_without_changing_original() {
    let toy = Toy::new();
    let mut store = Store::open(&toy.database).unwrap();
    let base = toy.queued(&mut store);
    let unchanged = original(&toy.root.join("repo"));
    toy.service.dispatch(&mut store).unwrap();
    let dispatched = toy.service.read(&store).unwrap();
    assert!(matches!(last(&dispatched), TaskTransition::Dispatched));
    let evidence = toy.evidence();
    let before = fs::metadata(&evidence).unwrap();
    drop(store);

    let mut reopened = Store::open(&toy.database).unwrap();
    let current = toy.service.recover(&mut reopened).unwrap();
    let gate = gate(&current);
    assert_eq!(gate.base_sha, base);
    let TaskTransition::AwaitingApproval { diff, .. } = last(&current) else {
        unreachable!()
    };
    assert_eq!(diff, include_str!("fixtures/atlas-legacy.diff"));
    assert_eq!(
        before.modified().unwrap(),
        fs::metadata(&evidence).unwrap().modified().unwrap()
    );
    assert_eq!(toy.service.recover(&mut reopened).unwrap(), current);
    assert_eq!(original(&toy.root.join("repo")), unchanged);
    assert!(matches!(
        toy.service
            .command(
                &mut reopened,
                &TaskCommand::Start {
                    key: "start-toy",
                    base_sha: base
                }
            )
            .unwrap(),
        Append::Replayed(_)
    ));

    let mut wrong = gate.clone();
    wrong.diff_hash = "b".repeat(64);
    assert!(matches!(
        toy.service.command(
            &mut reopened,
            &TaskCommand::Decide {
                key: "wrong-gate",
                gate: &wrong,
                choice: FixtureChoice::Approve
            }
        ),
        Err(TaskError::Stale)
    ));
    assert_eq!(toy.service.read(&reopened).unwrap(), current);
    let decide = TaskCommand::Decide {
        key: "review",
        gate: &gate,
        choice: FixtureChoice::Approve,
    };
    let approved = toy
        .service
        .command(&mut reopened, &decide)
        .unwrap()
        .into_value();
    assert!(
        matches!(last(&approved), TaskTransition::Approved { approval_id, .. } if *approval_id == gate.id)
    );
    assert_eq!(original(&toy.root.join("repo")), unchanged);

    fs::write(&evidence, b"post-approval replacement").unwrap();
    assert_eq!(
        toy.service.command(&mut reopened, &decide).unwrap(),
        Append::Replayed(approved.clone())
    );
    assert_eq!(toy.service.recover(&mut reopened).unwrap(), approved);
    assert!(matches!(
        toy.service.command(
            &mut reopened,
            &TaskCommand::Decide {
                key: "review",
                gate: &gate,
                choice: FixtureChoice::Reject,
            }
        ),
        Err(TaskError::Store(
            forgecrade_persistence::StoreError::Conflict(_)
        ))
    ));
}

#[test]
fn crash_after_durable_claim_and_before_git_stays_paused_without_resubmission() {
    let toy = Toy::new();
    let mut store = Store::open(&toy.database).unwrap();
    toy.queued(&mut store);
    let queued = toy.service.read(&store).unwrap();
    let event = queued.events.last().unwrap();
    store
        .advance_task(event.sequence, event.at, TaskTransition::Dispatched)
        .unwrap()
        .unwrap();
    drop(store);

    let mut reopened = Store::open(&toy.database).unwrap();
    let paused = toy.service.recover(&mut reopened).unwrap();
    assert!(matches!(last(&paused), TaskTransition::Paused));
    assert_eq!(toy.service.recover(&mut reopened).unwrap(), paused);
    assert!(!toy.root.join("state").exists());
    assert!(!toy.root.join("receipt.json").exists());
}

#[test]
fn changes_before_verification_never_issue_approval_or_expose_artifact_bytes() {
    let toy = Toy::new();
    let mut store = Store::open(&toy.database).unwrap();
    toy.queued(&mut store);
    toy.service.dispatch(&mut store).unwrap();
    fs::write(toy.evidence(), "unverified synthetic artifact").unwrap();
    let failed = toy.service.recover(&mut store).unwrap();
    assert!(matches!(
        last(&failed),
        TaskTransition::Failed {
            reason: TaskFailure::Tests
        }
    ));
    assert!(
        !failed
            .events
            .iter()
            .any(|e| matches!(e.transition, TaskTransition::AwaitingApproval { .. }))
    );
}

#[test]
fn review_rejects_replaced_worktree_evidence_after_restart() {
    let toy = Toy::new();
    let mut store = Store::open(&toy.database).unwrap();
    toy.queued(&mut store);
    let pending = toy.service.recover(&mut store).unwrap();
    let gate = gate(&pending);
    let file = toy.evidence();
    let same_contents = toy.root.join("ordinary-file");
    fs::copy(&file, &same_contents).unwrap();
    fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(&same_contents, &file).unwrap();
    drop(store);
    let mut store = Store::open(&toy.database).unwrap();
    let invalidated = toy
        .service
        .command(
            &mut store,
            &TaskCommand::Decide {
                key: "approve-after-change",
                gate: &gate,
                choice: FixtureChoice::Approve,
            },
        )
        .unwrap()
        .into_value();
    assert!(matches!(last(&invalidated), TaskTransition::Invalidated));
    assert!(file.is_symlink());
}

fn legacy_git(path: &Path, args: &[&str]) {
    let output = Command::new("/usr/bin/git")
        .current_dir(path)
        .env_clear()
        .envs([
            ("PATH", "/usr/bin:/bin"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_AUTHOR_DATE", "2001-02-01T00:00:00Z"),
            ("GIT_COMMITTER_DATE", "2001-02-01T00:00:00Z"),
        ])
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("legacy Git fixture: {error}"));
    assert!(
        output.status.success(),
        "Git fixture command failed: {args:?}"
    );
}

#[test]
fn opens_the_legacy_fixture_and_receipt_without_a_rust_repository_marker() {
    let toy = Toy::new();
    let mut store = Store::open(&toy.database).unwrap();
    let repo = toy.root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    legacy_git(
        &repo,
        &[
            "init",
            "--template=",
            "-q",
            "--object-format=sha1",
            "-b",
            "main",
        ],
    );
    fs::write(
        repo.join("README.md"),
        "Synthetic project for Forgecrade.\n",
    )
    .unwrap();
    legacy_git(&repo, &["add", "README.md"]);
    legacy_git(
        &repo,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "seed",
        ],
    );
    let base: Sha = forgecrade_git::Repository::inspect(&repo)
        .unwrap()
        .head("main")
        .unwrap()
        .parse()
        .unwrap();
    let root = toy.root.join("state/worktrees/repo");
    fs::create_dir_all(&root).unwrap();
    let name = "factory-m2-task-a5";
    let tree = root.join(name);
    legacy_git(
        &repo,
        &[
            "worktree",
            "add",
            "-qb",
            "factory/m2/task",
            tree.to_str().unwrap(),
            base.as_str(),
        ],
    );
    fs::write(
        tree.join("evidence.txt"),
        "forgecrade · synthetic M2 fixture\n",
    )
    .unwrap();
    fs::write(
        toy.root.join("receipt.json"),
        serde_json::to_string(&serde_json::json!({
            "sha": base, "binding": {
                "threadId": "mcp:00000000-0000-4000-8000-000000000001",
                "runtimeRunId": "00000000-0000-4000-8000-000000000002",
                "runtimeProject": "atlas-toy", "worktree": name,
            },
        }))
        .unwrap(),
    )
    .unwrap();
    store
        .task_command(
            &TaskCommand::Register {
                key: "register-toy",
            },
            1,
            |_| {
                Ok(TaskTransition::Registered {
                    base_sha: base,
                    runtime: TaskRuntime::Fixture,
                })
            },
        )
        .unwrap();
    store
        .task_command(
            &TaskCommand::Start {
                key: "start-toy",
                base_sha: base,
            },
            2,
            |_| Ok(TaskTransition::Queued),
        )
        .unwrap();
    store
        .advance_task(2, 3, TaskTransition::Dispatched)
        .unwrap()
        .unwrap();
    assert_eq!(
        gate(&toy.service.recover(&mut store).unwrap()).base_sha,
        base
    );
}
