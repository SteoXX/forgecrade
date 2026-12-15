//! Exercise the same public commands as the native window against real, disposable Git and SQLite.
#![cfg(test)]
use forgecrade_application::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as Process;
use tempfile::TempDir;

fn git(folder: &Path, args: &[&str]) -> String {
    let output = Process::new("git")
        .current_dir(folder)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn repository(parent: &TempDir, name: &str) -> PathBuf {
    let path = parent.path().join("Città di prova").join(name);
    fs::create_dir_all(&path).unwrap();
    let path = path.canonicalize().unwrap();
    git(&path, &["init", "--object-format=sha1", "-b", "main"]);
    fs::write(
        path.join("index.mjs"),
        "export function format(value) { return value }\n",
    )
    .unwrap();
    fs::write(
        path.join("index.test.mjs"),
        "// Add regression tests here.\n",
    )
    .unwrap();
    git(&path, &["add", "index.mjs", "index.test.mjs"]);
    git(&path, &["commit", "-m", "fixture"]);
    path
}

fn intake(snapshot: &Snapshot, criteria: &str) -> IntakeRequest {
    let head = &snapshot.branches[0];
    IntakeRequest {
        branch: head.branch.clone(),
        sha: head.sha,
        profile: snapshot.selected.as_ref().unwrap().profile,
        request: "Mantieni gli accenti nel titolo".into(),
        criteria: criteria.into(),
        question: String::new(),
        priority: Priority::Normal,
        seconds: 10,
    }
}

#[tokio::test]
async fn registered_intake_survives_restart_and_a_verified_scratch_restore() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("app");
    let path = repository(&dir, "Testo");
    let client = Client::open_at(root.clone()).await.unwrap();
    assert!(matches!(
        Client::open_at(root.clone()).await,
        Err(AppError::Locked)
    ));
    let mut changes = client.subscribe();
    let snapshot = client
        .execute(Command::Register(path.clone()))
        .await
        .unwrap();
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();
    let view = snapshot.selected.as_ref().unwrap();
    let id = view.id;
    assert_eq!(view.version, 1);
    assert_eq!(
        snapshot.branches[0].sha.as_str(),
        git(&path, &["rev-parse", "HEAD"])
    );
    assert!(
        client
            .execute(Command::Register(path.clone()))
            .await
            .is_err()
    );
    let mut request = intake(&snapshot, "");
    request.question = "Quale lingua?".into();
    let once = client
        .execute_for(view, Command::Start(request))
        .await
        .unwrap();
    let p = once.selected.as_ref().unwrap();
    assert_eq!(p.runs[0].status, IntakeStatus::NeedsInput);
    let run = p.runs[0].id;
    let stale = client.execute_for(view, Command::Reset).await;
    assert!(matches!(stale, Err(AppError::Stale)));
    let second = client
        .execute_for(
            p,
            Command::Clarify(run, "Titolo senza spazi esterni".into()),
        )
        .await
        .unwrap();
    let second = second.selected.unwrap();
    assert_eq!(second.runs[0].pending, "Quale lingua?");
    let ready = client
        .execute_for(&second, Command::Clarify(run, "Italiano".into()))
        .await
        .unwrap()
        .selected
        .unwrap();
    assert_eq!(ready.runs[0].status, IntakeStatus::Ready);
    assert_eq!(ready.runs[0].answers.len(), 2);
    assert_eq!(ready.audit.len(), 4);
    let backups = dir.path().join("copies");
    fs::create_dir(&backups).unwrap();
    let digest = client
        .execute(Command::Backup(backups.clone()))
        .await
        .unwrap()
        .last_backup
        .unwrap();
    let source = backups.join(format!("forgecrade-{digest}.sqlite"));
    assert!(
        client
            .execute(Command::Restore {
                source: source.clone(),
                digest: "0".repeat(64)
            })
            .await
            .is_err()
    );
    let result = client
        .execute(Command::Restore {
            source,
            digest: digest.clone(),
        })
        .await
        .unwrap();
    let summary = result.last_restore.unwrap();
    assert_eq!(summary.sha256, digest);
    assert_eq!(summary.projects, 1);
    assert_eq!(result.selected.unwrap(), ready);
    drop(client);
    let reopened = Client::open_at(root).await.unwrap();
    assert_eq!(
        reopened
            .execute(Command::Select(id))
            .await
            .unwrap()
            .selected
            .unwrap(),
        ready
    );
}

#[tokio::test]
async fn stale_heads_and_cross_project_actions_have_zero_effects() {
    let dir = tempfile::tempdir().unwrap();
    let client = Client::open_at(dir.path().join("private")).await.unwrap();
    let first = repository(&dir, "First");
    let second = repository(&dir, "Second");
    let registered = client
        .execute(Command::Register(first.clone()))
        .await
        .unwrap();
    let view = registered.selected.as_ref().unwrap();
    let cmd = Command::Start(intake(&registered, "Verifica l’output"));
    git(&first, &["commit", "--allow-empty", "-m", "drift"]);
    assert!(matches!(
        client.execute_for(view, cmd).await,
        Err(AppError::Stale)
    ));
    client.execute(Command::Register(second)).await.unwrap();
    assert!(matches!(
        client
            .execute_for(view, Command::Configure(Profile::Build))
            .await,
        Err(AppError::Stale)
    ));
    let snapshot = client.execute(Command::Select(view.id)).await.unwrap();
    assert_eq!(snapshot.selected.as_ref().unwrap(), view);
    let (a, b) = tokio::join!(
        client.execute_for(view, Command::Start(intake(&snapshot, "Primo"))),
        client.execute_for(view, Command::Start(intake(&snapshot, "Secondo"))),
    );
    assert_ne!(a.is_ok(), b.is_ok());
    let current = client
        .execute(Command::Refresh)
        .await
        .unwrap()
        .selected
        .unwrap();
    assert_eq!(current.version, 2);
    assert_eq!(current.runs.len(), 1);
}

#[tokio::test]
async fn project_check_reads_only_the_requested_commit_and_refuses_duplicate_authorization() {
    let dir = tempfile::tempdir().unwrap();
    let path = repository(&dir, "Text");
    let client = Client::open_at(dir.path().join("state")).await.unwrap();
    let view = client
        .execute(Command::Register(path.clone()))
        .await
        .unwrap()
        .selected
        .unwrap();
    let configured = client
        .execute_for(&view, Command::Configure(Profile::Test))
        .await
        .unwrap();
    let view = configured.selected.as_ref().unwrap();
    let ready = client
        .execute_for(view, Command::Start(intake(&configured, "Esegui i test")))
        .await
        .unwrap()
        .selected
        .unwrap();
    let run = ready.runs[0].id;
    let dirty = path.join("index.test.mjs");
    fs::write(&dirty, "throw new Error('dirty');\n").unwrap();
    let result = client.execute_for(&ready, Command::Authorize(run)).await;
    if configured.checks_available {
        let checked = result.unwrap().selected.unwrap();
        assert_eq!(checked.runs[0].status, IntakeStatus::Passed);
        assert!(
            client
                .execute_for(&checked, Command::Authorize(run))
                .await
                .is_err()
        );
        assert_eq!(checked.version, 5);
    } else {
        assert!(matches!(result, Err(AppError::Unavailable)));
        assert_eq!(
            client
                .execute(Command::Refresh)
                .await
                .unwrap()
                .selected
                .unwrap(),
            ready
        );
    }
    assert_eq!(
        fs::read_to_string(dirty).unwrap(),
        "throw new Error('dirty');\n"
    );
    assert_eq!(git(&path, &["diff", "--name-only"]), "index.test.mjs");
}

#[tokio::test]
async fn local_planner_requires_bound_confirmation_and_a_separate_delivery_decision() {
    let dir = tempfile::tempdir().unwrap();
    let path = repository(&dir, "Books");
    let root = dir.path().join("state");
    let client = Client::open_at(root.clone()).await.unwrap();
    let view = client
        .execute(Command::Register(path.clone()))
        .await
        .unwrap()
        .selected
        .unwrap();
    let configured = client
        .execute_for(&view, Command::Configure(Profile::Test))
        .await
        .unwrap();
    let mut request = intake(&configured, r#""  LuNa  BLU " → "luna  blu""#);
    request.request="Per le etichette della biblioteca togli gli spazi esterni e converti il testo in minuscolo.".into();
    let project = client
        .execute_for(
            configured.selected.as_ref().unwrap(),
            Command::Start(request),
        )
        .await
        .unwrap()
        .selected
        .unwrap();
    let id = project.runs[0].id;
    let ready = client
        .execute_for(&project, Command::Suggest(id))
        .await
        .unwrap()
        .selected
        .unwrap();
    let run = &ready.runs[0];
    assert_eq!(run.status, IntakeStatus::Ready);
    assert_eq!(ready.version, project.version + 2);
    let planning = run.planning.as_ref().unwrap();
    let confirmation = Confirmation {
        attempt: planning.id,
        digest: planning.digest.unwrap(),
        selection: run.selection.clone().unwrap(),
    };
    assert_eq!(
        confirmation.selection.operations,
        [TextOperation::Trim, TextOperation::Lower]
    );
    drop(client);
    let client = Client::open_at(root).await.unwrap();
    let current = client.execute(Command::Select(ready.id)).await.unwrap();
    assert_eq!(current.selected.as_ref(), Some(&ready));
    assert!(
        client
            .execute_for(&ready, Command::Launch(id))
            .await
            .is_err()
    );
    let wrong = Confirmation {
        digest: Digest::from_bytes([0; 32]),
        ..confirmation.clone()
    };
    assert!(
        client
            .execute_for(&ready, Command::ConfirmLaunch(id, wrong))
            .await
            .is_err()
    );
    assert_eq!(
        client
            .execute(Command::Refresh)
            .await
            .unwrap()
            .selected
            .as_ref(),
        Some(&ready)
    );
    if current.checks_available {
        let gated = client
            .execute_for(&ready, Command::ConfirmLaunch(id, confirmation))
            .await
            .unwrap()
            .selected
            .unwrap();
        let flow = gated.runs[0].workflow.as_ref().unwrap();
        assert_eq!(flow.status(), WorkflowStatus::Gate);
        let gate = flow.gate().unwrap();
        let diff = client.candidate_diff(gated.id, id).await.unwrap().unwrap();
        assert!(diff.contains("index.mjs"));
        let wrong = WorkGate {
            candidate: run.sha,
            ..gate
        };
        assert!(
            client
                .execute_for(&gated, Command::Decide(id, wrong, Choice::Approve))
                .await
                .is_err()
        );
        let approved = client
            .execute_for(&gated, Command::Decide(id, gate, Choice::Approve))
            .await
            .unwrap()
            .selected
            .unwrap();
        assert_eq!(
            approved.runs[0].workflow.as_ref().unwrap().status(),
            WorkflowStatus::Delivered
        );
        assert!(
            client
                .execute_for(&gated, Command::Decide(id, gate, Choice::Approve))
                .await
                .is_err()
        );
        assert_eq!(git(&path, &["rev-parse", "HEAD"]), run.sha.as_str());
        assert!(git(&path, &["status", "--porcelain"]).is_empty());
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn invoice_fixture_remains_separate_from_projects_and_decisions_are_durable() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("app");
    let client = Client::open_at(root.clone()).await.unwrap();
    assert!(client.invoice_snapshot().await.unwrap().is_none());
    let plan = client
        .invoice_run(invoice::Scenario::Standard)
        .await
        .unwrap()
        .unwrap();
    let gate = plan.gate.unwrap();
    let choice = invoice::Decision {
        gate,
        choice: invoice::Choice::Reject,
    };
    let rejected = client.invoice_decide(choice).await.unwrap().unwrap();
    assert_eq!(rejected.status, invoice::Status::Rejected);
    assert!(
        client
            .execute(Command::Refresh)
            .await
            .unwrap()
            .projects
            .is_empty()
    );
    drop(client);
    let reopened = Client::open_at(root).await.unwrap();
    assert_eq!(
        reopened.invoice_snapshot().await.unwrap().unwrap(),
        rejected
    );
}

#[tokio::test]
async fn state_never_overlaps_a_registered_project_or_a_backup() {
    let dir = tempfile::tempdir().unwrap();
    let path = repository(&dir, "Working Tree");
    let root = path.join("private");
    let client = Client::open_at(root.clone()).await.unwrap();
    assert!(matches!(
        client.execute(Command::Register(path)).await,
        Err(AppError::Git)
    ));
    assert!(matches!(
        client.execute(Command::Backup(root)).await,
        Err(AppError::Storage)
    ));
}

#[tokio::test]
async fn read_unbound_history_and_attach_only_the_verified_registration() {
    use forgecrade_persistence::Store;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("state");
    let path = repository(&dir, "ReadOnly");
    let repo = forgecrade_git::Repository::inspect(&path).unwrap();
    let instance = forgecrade_platform::Instance::acquire(&root).unwrap();
    let mut store = Store::open(&root.join("forgecrade.sqlite")).unwrap();
    let id = store
        .register_project(
            repo.scope().parse().unwrap(),
            "ReadOnly",
            repo.identity().parse().unwrap(),
            OperationId::new(),
            1,
            None,
        )
        .unwrap()
        .id;
    drop(store);
    drop(instance);
    let client = Client::open_at(root).await.unwrap();
    let history = client.execute(Command::Select(id)).await.unwrap();
    assert!(history.branches.is_empty());
    assert!(
        client
            .execute_for(
                history.selected.as_ref().unwrap(),
                Command::Configure(Profile::Build)
            )
            .await
            .is_err()
    );
    let bound = client
        .execute(Command::Register(path.clone()))
        .await
        .unwrap();
    assert_eq!(bound.selected, history.selected);
    assert_eq!(bound.branches.len(), 1);
    fs::rename(&path, dir.path().join("Moved")).unwrap();
    let offline = client.execute(Command::Refresh).await.unwrap();
    assert_eq!(offline.selected, history.selected);
    assert!(offline.branches.is_empty());
}

#[tokio::test]
async fn atlas_reconciles_partial_and_missing_responses_without_new_effects() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("state");
    let client = Client::open_at(root.clone()).await.unwrap();
    let empty = client.atlas_workspace().await.unwrap();
    assert!(empty.runs.is_empty() && empty.events.is_empty());
    assert!(!root.join("atlas-demo-run-048.json").exists());
    let first = client.atlas().await.unwrap();
    assert_eq!(client.atlas_workspace().await.unwrap(), first);
    assert_eq!(
        first.runs.iter().map(|r| r.status).collect::<Vec<_>>(),
        [
            FixtureStatus::AwaitingApproval,
            FixtureStatus::Paused,
            FixtureStatus::Failed
        ]
    );
    let path = root.join("atlas-demo-run-047.json");
    fs::remove_file(&path).unwrap();
    drop(client);
    let reopened = Client::open_at(root).await.unwrap();
    assert_eq!(reopened.atlas_workspace().await.unwrap(), first);
    assert_eq!(reopened.atlas().await.unwrap(), first);
    assert!(!path.exists());
}

#[tokio::test]
async fn archive_restore_retains_history_but_never_activates_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("state");
    let client = Client::open_at(root.clone()).await.unwrap();
    let before = client
        .execute(Command::Register(repository(&dir, "Backup")))
        .await
        .unwrap();
    let receipt = client.archive_capture().await.unwrap();
    let report = client.archive_restore(receipt.digest).await.unwrap();
    assert_eq!(report.projects, 1);
    let restored = root.join("restored").join(report.folder);
    assert!(restored.is_dir());
    assert_eq!(before, client.execute(Command::Refresh).await.unwrap());
    drop(client);
    assert!(restored.is_dir());
}

async fn interrupted_request(dir: &TempDir) -> (PathBuf, ProjectView) {
    let root = dir.path().join("state");
    let client = Client::open_at(root.clone()).await.unwrap();
    let view = client
        .execute(Command::Register(repository(dir, "Receipt")))
        .await
        .unwrap()
        .selected
        .unwrap();
    let configured = client
        .execute_for(&view, Command::Configure(Profile::Test))
        .await
        .unwrap();
    let mut request = intake(&configured, r#""  LuNa  BLU " → "luna  blu""#);
    request.request = "Per le etichette della biblioteca togli gli spazi esterni e converti il testo in minuscolo.".into();
    let view = client
        .execute_for(
            configured.selected.as_ref().unwrap(),
            Command::Start(request),
        )
        .await
        .unwrap()
        .selected
        .unwrap();
    (root, view)
}

fn scope(view: &ProjectView) -> CommandScope {
    CommandScope {
        project: view.id,
        key: OperationId::new(),
        version: view.version,
    }
}

#[tokio::test]
async fn restart_consumes_only_a_matching_check_receipt_and_never_redispatches() {
    for confirmed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (root, view) = interrupted_request(&dir).await;
        fs::rename(root.join("forgecrade.sqlite"), root.join("state.sqlite")).unwrap();
        let mut store = forgecrade_persistence::Store::open(&root.join("state.sqlite")).unwrap();
        let digest = store.projects().unwrap()[0].root.unwrap();
        let scope = scope(&view);
        let run = &view.runs[0];
        let event = ProjectAction::Authorize {
            scope,
            run: run.id,
            sha: run.sha,
            profile: CheckProfile::Test,
        };
        store
            .append_project_event(digest, &event, now_ms())
            .unwrap();
        drop(store);
        let path = root.join(format!("state.sqlite.check-{}.json", scope.key));
        if confirmed {
            let mut receipt = serde_json::json!({"action":"result","project":view.id,"run":run.id,
                "authorization":scope.key, "root":digest,"sha":"a".repeat(40),
                "result":{"exit":0,"durationMs":7,"outcome":"passed"}});
            fs::write(&path, receipt.to_string()).unwrap();
            assert!(matches!(
                Client::open_at(root.clone()).await,
                Err(AppError::Uncertain)
            ));
            assert!(path.is_file());
            receipt["sha"] = serde_json::json!(run.sha);
            fs::write(&path, receipt.to_string()).unwrap();
        }
        let client = Client::open_at(root).await.unwrap();
        let after = client
            .execute(Command::Select(view.id))
            .await
            .unwrap()
            .selected
            .unwrap();
        assert_eq!(after.version, view.version + 2);
        let expected = if confirmed {
            CheckOutcome::Passed
        } else {
            CheckOutcome::Interrupted
        };
        assert_eq!(after.runs[0].result.unwrap().outcome, expected);
        assert!(!path.exists());
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        .try_into()
        .unwrap()
}

#[tokio::test]
async fn restart_fences_planning_receipts_and_never_resubmits_a_missing_turn() {
    for confirmed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (root, view) = interrupted_request(&dir).await;
        let mut store =
            forgecrade_persistence::Store::open(&root.join("forgecrade.sqlite")).unwrap();
        let entry = store.projects().unwrap().remove(0);
        let run = &view.runs[0];
        let id = AttemptId::new();
        let mut suggest = ProjectAction::Suggest {
            scope: scope(&view),
            run: run.id,
            sha: run.sha,
            files: SuggestionFiles,
            mode: WorkMode::Local,
            reservation: None,
        };
        let version = PlanningVersion::Two;
        let context = planner_context(&entry, run, &suggest, version).unwrap();
        if let ProjectAction::Suggest { reservation, .. } = &mut suggest {
            *reservation = Some(Reservation::new(id, 123, context, version));
        }
        store
            .append_project_event(entry.root.unwrap(), &suggest, now_ms())
            .unwrap();
        drop(store);
        let path = root.join(format!("forgecrade.sqlite.suggest-{id}.json"));
        if confirmed {
            let event = ProjectAction::Suggested {
                project: entry.id,
                run: run.id,
                observation: SuggestionObservation {
                    id,
                    token: 123,
                    context,
                    verified_at: Some(now_ms()),
                    result: SuggestionResult::Issue {
                        issue: PlanningIssue::Scope,
                    },
                },
            };
            let mut receipt = serde_json::to_value(event).unwrap();
            receipt["token"] = serde_json::json!(321);
            fs::write(&path, receipt.to_string()).unwrap();
            assert!(matches!(
                Client::open_at(root.clone()).await,
                Err(AppError::Uncertain)
            ));
            receipt["token"] = serde_json::json!(123);
            fs::write(&path, receipt.to_string()).unwrap();
        }
        let client = Client::open_at(root.clone()).await.unwrap();
        let after = client
            .execute(Command::Select(view.id))
            .await
            .unwrap()
            .selected
            .unwrap();
        assert_eq!(after.version, view.version + 2);
        let expected = if confirmed {
            PlanningIssue::Scope
        } else {
            PlanningIssue::Unconfirmed
        };
        assert_eq!(
            after.runs[0].planning.as_ref().unwrap().issue,
            Some(expected)
        );
        assert!(!path.exists());
        drop(client);
        let reopened = Client::open_at(root).await.unwrap();
        assert_eq!(
            reopened
                .execute(Command::Select(view.id))
                .await
                .unwrap()
                .selected,
            Some(after)
        );
    }
}

#[tokio::test]
async fn mixed_legacy_and_native_journals_are_refused_before_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("private");
    drop(Client::open_at(root.clone()).await.unwrap());
    let sidecar = root.join("state.sqlite.suggest-unknown.json");
    fs::write(&sidecar, b"{}").unwrap();
    assert!(matches!(
        Client::open_at(root.clone()).await,
        Err(AppError::Uncertain)
    ));
    assert!(sidecar.is_file());
    fs::copy(root.join("forgecrade.sqlite"), root.join("state.sqlite")).unwrap();
    assert!(matches!(
        Client::open_at(root).await,
        Err(AppError::Storage)
    ));
}
