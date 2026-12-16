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
    let original = scope(&ready);
    let result = client
        .execute_intent(original, Command::Authorize(run))
        .await;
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
        assert_eq!(
            client
                .execute_intent(original, Command::Authorize(run))
                .await
                .unwrap()
                .selected,
            Some(checked)
        );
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
    assert_eq!(client.atlas_workspace().await.unwrap(), empty);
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

struct PlanningFixture {
    _scratch: TempDir,
    root: PathBuf,
    source: PathBuf,
    client: Client,
    request: ProjectView,
}

impl PlanningFixture {
    async fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap_or_else(|error| panic!("scratch: {error}"));
        let source = repository(&scratch, "Planner");
        let root = scratch.path().join("private");
        let client = Client::open_at(root.clone())
            .await
            .unwrap_or_else(|error| panic!("open fixture: {error}"));
        let registered = client
            .execute(Command::Register(source.clone()))
            .await
            .unwrap_or_else(|error| panic!("register fixture: {error}"));
        let Some(view) = registered.selected else {
            panic!("registration must select its project");
        };
        let configured = client
            .execute_for(&view, Command::Configure(Profile::Test))
            .await
            .unwrap_or_else(|error| panic!("configure fixture: {error}"));
        let mut request = intake(&configured, r#""  LuNa  BLU " → "luna  blu""#);
        request.request =
            "Per le etichette della biblioteca togli gli spazi esterni e converti il testo in minuscolo."
                .to_owned();
        let Some(view) = configured.selected else {
            panic!("configuration must preserve project selection");
        };
        let started = client
            .execute_for(&view, Command::Start(request))
            .await
            .unwrap_or_else(|error| panic!("submit fixture request: {error}"));
        let Some(request) = started.selected else {
            panic!("intake must preserve project selection");
        };
        Self {
            _scratch: scratch,
            root,
            source,
            client,
            request,
        }
    }

    async fn view(&self) -> ProjectView {
        let snapshot = self
            .client
            .execute(Command::Refresh)
            .await
            .unwrap_or_else(|error| panic!("read planner state: {error}"));
        snapshot
            .selected
            .unwrap_or_else(|| panic!("expected selected project"))
    }

    fn journal(&self) -> Vec<ProjectEvent> {
        planning_journal(&self.root)
    }

    fn receipt(&self, attempt: AttemptId) -> PathBuf {
        self.root
            .join(format!("forgecrade.sqlite.suggest-{attempt}.json"))
    }

    fn assert_no_delivery(&self) {
        assert!(git(&self.source, &["for-each-ref", "refs/forgecrade"]).is_empty());
    }
}

fn planning_journal(root: &Path) -> Vec<ProjectEvent> {
    let mut store = forgecrade_persistence::Store::open(&root.join("forgecrade.sqlite"))
        .unwrap_or_else(|error| panic!("open disposable journal: {error}"));
    let entry = store
        .projects()
        .unwrap_or_else(|error| panic!("read registrations: {error}"))
        .remove(0);
    store
        .project_events(
            entry.root.unwrap_or_else(|| panic!("missing scoped root")),
            entry.id,
        )
        .unwrap_or_else(|error| panic!("read disposable journal: {error}"))
}

fn future_confirmation(view: &ProjectView, run: &IntakeRun, planning: &Planning) -> Confirmation {
    let input = planner_input(run).unwrap_or_else(|issue| panic!("fixture input: {issue:?}"));
    let WorkResolution::Proposal { proposal, .. } =
        propose_work(view.id, run, &input.selection, Some(PlanSource::Standard))
    else {
        panic!("fixture must reach a proposal for a positive control");
    };
    Confirmation {
        attempt: planning.id,
        digest: suggestion_digest(planning, &proposal)
            .unwrap_or_else(|error| panic!("fixture digest: {error}")),
        selection: input.selection,
    }
}

async fn planner_reserved(
    fixture: &PlanningFixture,
    changes: &mut tokio::sync::watch::Receiver<u64>,
    planning: std::pin::Pin<&mut impl std::future::Future<Output = Result<Snapshot, AppError>>>,
) -> ProjectView {
    // Poll the real command until it publishes its reservation. Leave the
    // worker continuation pending while acting on the visible reservation.
    tokio::select! {
        biased;
        notification = changes.changed() => notification.unwrap_or_else(|error| panic!("watch planner: {error}")),
        result = planning => panic!("worker finished before we observed its reservation: {result:?}"),
    }
    let pending = fixture.view().await;
    assert_eq!(pending.runs[0].status, IntakeStatus::Planning);
    pending
}

#[tokio::test]
async fn cancelling_the_exact_planner_waiting_for_its_result_fences_confirmation() {
    let fixture = PlanningFixture::new().await;
    let run = fixture.request.runs[0].id;
    let mut changes = fixture.client.subscribe();

    let planning = fixture
        .client
        .execute_for(&fixture.request, Command::Suggest(run));
    tokio::pin!(planning);
    let pending = planner_reserved(&fixture, &mut changes, planning.as_mut()).await;
    let active = &pending.runs[0];
    assert_eq!(active.status, IntakeStatus::Planning);
    let intent = active.planning.as_ref().unwrap();
    let confirmation = future_confirmation(&pending, active, intent);
    assert!(!fixture.receipt(intent.id).exists());

    assert!(matches!(
        fixture
            .client
            .execute_for(&pending, Command::CancelPlanner(run, AttemptId::new()))
            .await,
        Err(AppError::Stale)
    ));
    assert!(matches!(
        fixture
            .client
            .execute_for(&pending, Command::Suggest(run))
            .await,
        Err(AppError::Stale)
    ));
    let cancelled = fixture
        .client
        .execute_for(&pending, Command::CancelPlanner(run, intent.id))
        .await
        .unwrap()
        .selected
        .unwrap();
    assert_eq!(cancelled.version, pending.version + 1);
    assert_eq!(
        cancelled.runs[0].planning.as_ref().unwrap().issue,
        Some(PlanningIssue::Cancelled)
    );
    assert_eq!(planning.await.unwrap().selected.as_ref(), Some(&cancelled));
    assert!(!fixture.receipt(intent.id).exists());
    assert!(
        fixture
            .client
            .execute_for(&cancelled, Command::ConfirmLaunch(run, confirmation))
            .await
            .is_err()
    );
    assert_eq!(fixture.view().await, cancelled);
    let journal = fixture.journal();
    assert_eq!(
        journal
            .iter()
            .filter(|row| matches!(row.data, ProjectAction::Suggest { .. }))
            .count(),
        1
    );
    assert!(!journal.iter().any(|row| matches!(
        row.data,
        ProjectAction::Suggested { .. } | ProjectAction::Launch { .. }
    )));
    fixture.assert_no_delivery();
}

async fn hold_planner_writer(
    root: PathBuf,
) -> (std::sync::mpsc::Sender<()>, tokio::task::JoinHandle<()>) {
    use forgecrade_persistence::{Store, StoreError, TaskCommand};
    let (release, locked) = std::sync::mpsc::channel();
    let (ready, acquired) = tokio::sync::oneshot::channel();
    let worker = tokio::task::spawn_blocking(move || {
        let mut store = Store::open(&root.join("forgecrade.sqlite"))
            .unwrap_or_else(|error| panic!("open writer: {error}"));
        // The task transaction acquires SQLite's reserved writer lock before
        // evaluating this closure. Refuse the task without writing any state.
        let result = store.task_command(
            &TaskCommand::Register {
                key: "test-writer-lock",
            },
            1,
            |_| {
                ready
                    .send(())
                    .map_err(|_| StoreError::Conflict("test reader dropped"))?;
                locked
                    .recv_timeout(std::time::Duration::from_secs(15))
                    .map_err(|_| StoreError::Conflict("test writer timed out"))?;
                Err(StoreError::Conflict("test writer released"))
            },
        );
        assert!(matches!(
            result,
            Err(StoreError::Conflict("test writer released"))
        ));
    });
    acquired
        .await
        .unwrap_or_else(|error| panic!("acquire test writer: {error}"));
    (release, worker)
}

async fn planner_with_retained_receipt(fixture: &PlanningFixture) -> (ProjectView, ProjectAction) {
    let mut changes = fixture.client.subscribe();
    let planning = fixture.client.execute_for(
        &fixture.request,
        Command::Suggest(fixture.request.runs[0].id),
    );
    tokio::pin!(planning);
    let pending = planner_reserved(fixture, &mut changes, planning.as_mut()).await;
    let active = &pending.runs[0];
    assert_eq!(active.status, IntakeStatus::Planning);
    let attempt = active
        .planning
        .as_ref()
        .unwrap_or_else(|| panic!("expected active planner"))
        .id;
    let (release, holder) = hold_planner_writer(fixture.root.clone()).await;
    // Keep the lock through all bounded acknowledgement retries.
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(10), planning).await;
    release
        .send(())
        .unwrap_or_else(|error| panic!("release test writer: {error}"));
    holder
        .await
        .unwrap_or_else(|error| panic!("join test writer: {error}"));
    assert!(
        matches!(outcome, Ok(Err(AppError::Uncertain))),
        "{outcome:?}"
    );
    let payload = fs::read(fixture.receipt(attempt))
        .unwrap_or_else(|error| panic!("durable proposal was not retained: {error}"));
    let receipt: ProjectAction = serde_json::from_slice(&payload)
        .unwrap_or_else(|error| panic!("retained receipt must decode: {error}"));
    assert!(matches!(
        &receipt,
        ProjectAction::Suggested {
            observation: SuggestionObservation {
                result: SuggestionResult::Proposal(_),
                ..
            },
            ..
        }
    ));
    assert_eq!(fixture.view().await, pending);
    (pending, receipt)
}

#[tokio::test]
async fn planner_acknowledges_the_retained_proposal_after_the_writer_releases() {
    let fixture = PlanningFixture::new().await;
    let mut changes = fixture.client.subscribe();
    let planning = fixture.client.execute_for(
        &fixture.request,
        Command::Suggest(fixture.request.runs[0].id),
    );
    tokio::pin!(planning);
    let pending = planner_reserved(&fixture, &mut changes, planning.as_mut()).await;
    let active = pending.runs[0].planning.as_ref().unwrap();
    let path = fixture.receipt(active.id);
    let (release, holder) = hold_planner_writer(fixture.root.clone()).await;
    let observe_receipt = async {
        let captured = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                match fs::read(&path) {
                    Ok(body) => break body,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    }
                    Err(error) => panic!("read durable response: {error}"),
                }
            }
        })
        .await;
        release.send(()).unwrap();
        holder.await.unwrap();
        serde_json::from_slice::<ProjectAction>(&captured.unwrap()).unwrap()
    };
    let (after, retained) = tokio::join!(planning, observe_receipt);
    let after = after.unwrap().selected.unwrap();
    assert_eq!(after.version, pending.version + 1);
    assert_eq!(after.runs[0].status, IntakeStatus::Ready);
    assert!(matches!(retained, ProjectAction::Suggested { .. }));
    assert_eq!(fixture.journal().last().unwrap().data, retained);
    assert!(!path.exists());
    fixture.assert_no_delivery();
}

#[tokio::test]
async fn planner_sqlite_contention_preserves_one_verified_proposal_for_restart() {
    let fixture = PlanningFixture::new().await;
    let (pending, receipt) = planner_with_retained_receipt(&fixture).await;
    let ProjectAction::Suggested { observation, .. } = &receipt else {
        unreachable!()
    };
    let SuggestionResult::Proposal(proposal) = &observation.result else {
        unreachable!()
    };
    let root = fixture.root.clone();
    let PlanningFixture {
        _scratch, client, ..
    } = fixture;
    drop(client);
    let reopened = Client::open_at(root.clone()).await.unwrap();
    let after = reopened
        .execute(Command::Select(pending.id))
        .await
        .unwrap()
        .selected
        .unwrap();
    assert_eq!(after.version, pending.version + 1);
    assert_eq!(after.runs[0].status, IntakeStatus::Ready);
    assert_eq!(after.runs[0].proposal.as_ref(), Some(&proposal.plan));
    assert_eq!(
        after.runs[0].planning.as_ref().unwrap().digest,
        Some(proposal.digest)
    );
    assert!(
        !root
            .join(format!("forgecrade.sqlite.suggest-{}.json", observation.id))
            .exists()
    );
    let journal = planning_journal(&root);
    assert_eq!(
        journal
            .iter()
            .filter(|row| matches!(row.data, ProjectAction::Suggested { .. }))
            .count(),
        1
    );
    assert_eq!(journal.last().unwrap().data, receipt);
    drop(reopened);
    let again = Client::open_at(root).await.unwrap();
    assert_eq!(
        again
            .execute(Command::Select(pending.id))
            .await
            .unwrap()
            .selected,
        Some(after)
    );
}

#[tokio::test]
async fn cancelling_after_planner_contention_keeps_the_cancelled_request_readable_on_restart() {
    for reset_profile in [false, true] {
        let fixture = PlanningFixture::new().await;
        let (pending, receipt) = planner_with_retained_receipt(&fixture).await;
        let ProjectAction::Suggested {
            observation, run, ..
        } = &receipt
        else {
            unreachable!()
        };
        let SuggestionResult::Proposal(proposal) = &observation.result else {
            unreachable!()
        };
        let cancelled = fixture
            .client
            .execute_for(&pending, Command::CancelPlanner(*run, observation.id))
            .await
            .unwrap()
            .selected
            .unwrap();
        assert_eq!(
            cancelled.runs[0].planning.as_ref().unwrap().issue,
            Some(PlanningIssue::Cancelled)
        );
        assert!(cancelled.runs[0].proposal.is_none());
        let expected = if reset_profile {
            let reset = fixture
                .client
                .execute_for(&cancelled, Command::Reset)
                .await
                .unwrap()
                .selected
                .unwrap();
            assert_eq!(reset.runs[0].status, IntakeStatus::Superseded);
            reset
        } else {
            cancelled
        };
        let root = fixture.root.clone();
        let receipt_path = fixture.receipt(observation.id);
        fixture.assert_no_delivery();
        let PlanningFixture {
            _scratch, client, ..
        } = fixture;
        drop(client);

        // A sidecar with the same filename but a changed token is a separate
        // integrity failure. Closing the true intent does not authorize discarding it.
        let mut mismatch = receipt.clone();
        if let ProjectAction::Suggested { observation, .. } = &mut mismatch {
            observation.token += 1;
        }
        fs::write(&receipt_path, serde_json::to_vec(&mismatch).unwrap()).unwrap();
        assert!(matches!(
            Client::open_at(root.clone()).await,
            Err(AppError::Uncertain)
        ));
        assert!(receipt_path.exists());
        fs::write(&receipt_path, serde_json::to_vec(&receipt).unwrap()).unwrap();

        let reopened = Client::open_at(root).await.unwrap();
        assert!(!receipt_path.exists());
        assert_eq!(
            reopened
                .execute(Command::Select(pending.id))
                .await
                .unwrap()
                .selected
                .as_ref(),
            Some(&expected)
        );
        let stale = Confirmation {
            attempt: observation.id,
            digest: proposal.digest,
            selection: proposal.selection.clone(),
        };
        assert!(
            reopened
                .execute_for(&expected, Command::ConfirmLaunch(*run, stale))
                .await
                .is_err()
        );
        assert_eq!(
            reopened.execute(Command::Refresh).await.unwrap().selected,
            Some(expected)
        );
    }
}

#[tokio::test]
async fn lost_intake_response_replays_original_scope_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("app");
    let client = Client::open_at(root.clone()).await.unwrap();
    let initial = client
        .execute(Command::Register(repository(&dir, "Testo")))
        .await
        .unwrap();
    let intent = scope(initial.selected.as_ref().unwrap());
    let request = intake(&initial, "criterio");
    drop(
        client
            .execute_intent(intent, Command::Start(request.clone()))
            .await
            .unwrap(),
    );
    drop(client);
    let reopened = Client::open_at(root).await.unwrap();
    reopened
        .execute(Command::Select(intent.project))
        .await
        .unwrap();
    let view = reopened
        .execute_intent(intent, Command::Start(request.clone()))
        .await
        .unwrap()
        .selected
        .unwrap();
    assert_eq!(view.version, intent.version + 1);
    assert_eq!(view.runs.len(), 1);
    let mut changed = request;
    changed.question = "Altra domanda".into();
    assert!(matches!(
        reopened
            .execute_intent(intent, Command::Start(changed))
            .await,
        Err(AppError::Stale)
    ));
    assert_eq!(
        reopened.execute(Command::Refresh).await.unwrap().selected,
        Some(view)
    );
}

#[tokio::test]
async fn window_reopens_its_own_intent_and_retries_without_a_second_start() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("app");
    let repo = repository(&dir, "Testo");
    let client = Client::open_at(root.clone()).await.unwrap();
    let initial = client
        .execute(Command::Register(repo.clone()))
        .await
        .unwrap();
    assert_eq!(client.register_or_select(repo).await.unwrap(), initial);
    let id = initial.selected.as_ref().unwrap().id;
    let version = initial.selected.as_ref().unwrap().version;
    {
        let intent = scope(initial.selected.as_ref().unwrap());
        client
            .execute_window(intent, Command::Start(intake(&initial, "criterio")))
            .await
            .unwrap();
        // Window disappeared before acknowledge_window.
        assert!(
            client
                .execute_window(intent, Command::Start(intake(&initial, "altro")))
                .await
                .is_err()
        );
    }
    drop(client);
    let reopened = Client::open_at(root).await.unwrap();
    let selected = reopened.execute(Command::Select(id)).await.unwrap();
    let [pending] = selected.pending.as_slice() else {
        panic!("missing window intent")
    };
    let recovered = reopened.recover_window(*pending).await.unwrap();
    let view = recovered.selected.unwrap();
    assert_eq!(view.version, version + 1);
    assert_eq!(view.runs.len(), 1);
    reopened.acknowledge_window(*pending).await.unwrap();
    let done = reopened.execute(Command::Refresh).await.unwrap();
    assert!(done.pending.is_empty());
    assert_eq!(done.selected, Some(view));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
#[ignore = "requires pinned T3 bundle, sibling sidecar and networkless Bubblewrap"]
async fn one_networkless_suggestion_survives_lost_window_reply() {
    networkless_proposal_path(false, false).await
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
#[ignore = "requires pinned T3 bundle, sibling sidecar and networkless Bubblewrap"]
async fn three_scoped_text_roles_survive_delivery_restart() {
    networkless_proposal_path(true, false).await
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
#[ignore = "requires confined T3 and sibling sidecar"]
async fn unicode_operations_repair_and_review_the_original_graph() {
    networkless_proposal_path(true, true).await
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
async fn networkless_proposal_path(offline: bool, combined: bool) {
    let bundle = PathBuf::from(std::env::var_os("FORGECRADE_TEST_T3_BUNDLE").unwrap());
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("state");
    let source = repository(&dir, "Planner");
    let client = Client::open_at(root.clone()).await.unwrap();
    let initial = client
        .execute(Command::Register(source.clone()))
        .await
        .unwrap();
    let configured = client
        .execute_for(
            initial.selected.as_ref().unwrap(),
            Command::Configure(Profile::Test),
        )
        .await
        .unwrap();
    let mut request = intake(&configured, r#""  LuNa  BLU " → "LuNa  BLU""#);
    request.request = "Per le etichette della biblioteca togli gli spazi esterni.".into();
    if combined {
        request.criteria = r#""  Caffè   blu " → "CAFFÈ BLU""#.into();
        request.request =
            "Togli gli spazi esterni e compatta quelli interni e converti in maiuscolo.".into();
    }
    let view = client
        .execute_for(
            configured.selected.as_ref().unwrap(),
            Command::Start(request),
        )
        .await
        .unwrap()
        .selected
        .unwrap();
    let intent = scope(&view);
    let id = view.runs[0].id;
    let before = planning_journal(&root);
    assert!(view.runs[0].planning.is_none());
    let result = client
        .execute_window(intent, Command::SuggestOffline(id, bundle))
        .await
        .unwrap()
        .selected
        .unwrap();
    let plan = result.runs[0].planning.as_ref().unwrap();
    assert_eq!(plan.mode, WorkMode::T3);
    assert_eq!(plan.issue, None);
    let turn = plan.turn.as_ref().unwrap();
    assert!(turn.valid());
    assert_eq!(turn.input_sha, view.runs[0].sha);
    drop(client);
    let client = Client::open_at(root.clone()).await.unwrap();
    client.execute(Command::Select(view.id)).await.unwrap();
    let after = client
        .recover_window(intent)
        .await
        .unwrap()
        .selected
        .unwrap();
    assert_eq!(after, result);
    assert_eq!(planning_journal(&root).len(), before.len() + 2);
    assert!(git(&source, &["for-each-ref", "refs/forgecrade"]).is_empty());
    client.acknowledge_window(intent).await.unwrap();
    let confirm = Confirmation {
        attempt: plan.id,
        digest: plan.digest.unwrap(),
        selection: result.runs[0].selection.clone().unwrap(),
    };
    let proof = forgecrade_text::planner_proof(&root, plan.id);
    let original = fs::read(&proof).unwrap();
    let snapshot = client.archive_capture().await.unwrap();
    let copy = client.archive_restore(snapshot.digest).await.unwrap();
    assert_eq!(copy.receipts, 1);
    assert!(matches!(
        Client::open_at(root.join("restored").join(copy.folder)).await,
        Err(AppError::HistoricalState)
    ));
    fs::write(&proof, b"{}").unwrap();
    assert!(client.archive_capture().await.is_err());
    assert!(
        client
            .execute_for(&after, Command::ConfirmLaunch(id, confirm.clone()))
            .await
            .is_err()
    );
    fs::write(&proof, original).unwrap();
    assert_eq!(planning_journal(&root).len(), before.len() + 2);
    let initial_journal = if offline && !combined {
        let mut original =
            forgecrade_persistence::Store::open(&root.join("forgecrade.sqlite")).unwrap();
        Some(original.backup().unwrap().restore_in(dir.path()).unwrap())
    } else {
        None
    };
    let launch = if offline {
        Command::LaunchOffline(
            id,
            confirm,
            PathBuf::from(std::env::var_os("FORGECRADE_TEST_T3_BUNDLE").unwrap()),
        )
    } else {
        Command::ConfirmLaunch(id, confirm)
    };
    let gated = client
        .execute_for(&after, launch)
        .await
        .unwrap()
        .selected
        .unwrap();
    let flow = gated.runs[0].workflow.as_ref().unwrap();
    if offline {
        assert_eq!(flow.mode, WorkMode::Offline);
        assert_eq!(
            flow.attempts.len(),
            if combined { 7 } else { 4 },
            "phase {:?}",
            flow.phase
        );
        let turns: Vec<_> = flow
            .attempts
            .iter()
            .filter_map(|a| a.outcome.as_ref()?.turn.as_ref())
            .collect();
        assert_eq!(turns.len(), if combined { 5 } else { 3 });
        if combined {
            assert_eq!(flow.attempts.iter().filter(|a| a.number == 2).count(), 2);
        }
        assert_eq!(
            turns.last().unwrap().input_sha,
            flow.gate().unwrap().candidate
        );
        assert!(
            turns[0].started_at < turns[1].completed_at
                && turns[1].started_at < turns[0].completed_at
        );
        assert_ne!(turns[0].thread_id, turns[1].thread_id);
        assert_ne!(turns[0].worktree, turns[1].worktree);
        let proofs = root.join("workflows").join(id.as_str()).join("t3-receipts");
        let records: Vec<_> = fs::read_dir(proofs)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|s| s == "attestation"))
            .collect();
        assert_eq!(records.len(), turns.len());
        if let Some(prefix) = initial_journal {
            let mut store = forgecrade_persistence::Store::open(prefix.path()).unwrap();
            let scope = store.projects().unwrap()[0].root.unwrap();
            let start = store.project_events(scope, view.id).unwrap().len();
            let mut cuts = 0;
            for ev in planning_journal(&root).into_iter().skip(start) {
                if let ProjectAction::Step {
                    step: forgecrade_domain::WorkStep::Finish { ref outcome },
                    ..
                } = ev.data
                    && outcome.turn.is_some()
                {
                    let area = root.join("workflows").join(id.as_str());
                    let record = records
                        .iter()
                        .find(|p| {
                            p.file_stem()
                                .unwrap()
                                .to_string_lossy()
                                .starts_with(outcome.id.as_str())
                        })
                        .unwrap();
                    let intent =
                        serde_json::from_slice(&fs::read(record.with_extension("intent")).unwrap())
                            .unwrap();
                    let proof = forgecrade_t3::RoleProof::retained(&area, intent).unwrap();
                    let request = proof.attestation.as_ref().unwrap().request();
                    let files = ["intent", "attestation", "receipt"]
                        .map(|suffix| record.with_extension(suffix));
                    for checkpoint in [0, 2, 3] {
                        // Model each retained prefix using the real confined response,
                        // original role output and reservation, never another dispatch.
                        let pending = area
                            .join(format!("pending-{}", outcome.id))
                            .join("role-test");
                        let private = pending.join("t3-receipts");
                        fs::create_dir_all(&private).unwrap();
                        fs::create_dir(pending.join("t3-runtime")).unwrap();
                        fs::write(pending.join("t3-runtime/forgecrade.lock"), []).unwrap();
                        for (i, file) in files.iter().enumerate() {
                            fs::copy(file, private.join(file.file_name().unwrap())).unwrap();
                            if i >= checkpoint {
                                fs::remove_file(file).unwrap();
                            }
                        }
                        let write = |name: &str, value: serde_json::Value| {
                            fs::write(private.join(name), serde_json::to_vec(&value).unwrap())
                                .unwrap();
                        };
                        write(
                            "epoch-v1",
                            serde_json::json!({"session": outcome.id, "contract": request, "stopped": true}),
                        );
                        let key = proof.intent.key();
                        write(&format!("{key}.contract"), serde_json::json!(request));
                        let mut preflight = serde_json::json!(proof.intent);
                        preflight["branch"] = proof.intent.branch().into();
                        write(&format!("{key}.preflight"), preflight);
                        write(&format!("{key}.answer"), serde_json::json!(proof));
                        use sha2::Digest as _;
                        let digest = sha2::Sha256::digest(serde_json::to_vec(&proof).unwrap());
                        write(
                            &format!("{key}.result-digest"),
                            serde_json::json!({"sha256":forgecrade_domain::Digest::from_bytes(digest.into()).to_string()}),
                        );
                        if proof.intent.role() != "audit" {
                            let name = if proof.intent.role() == "module" {
                                "index.mjs"
                            } else {
                                "index.test.mjs"
                            };
                            let data = forgecrade_git::Repository::inspect(&area.join("repo"))
                                .unwrap()
                                .read_blob(outcome.commit.as_str(), name)
                                .unwrap();
                            fs::create_dir(pending.join("role-output")).unwrap();
                            fs::write(pending.join("role-output").join(name), data).unwrap();
                        }
                        let archive = forgecrade_archive::capture(&root, &mut store).unwrap();
                        let inert =
                            forgecrade_archive::restore(&root, archive.digest, None).unwrap();
                        assert_eq!(inert.receipts, if cuts < 2 { 3 } else { 4 });
                        assert!(matches!(
                            Client::open_at(root.join("restored").join(&inert.folder)).await,
                            Err(AppError::HistoricalState)
                        ));
                        fs::remove_dir_all(root.join("restored").join(inert.folder)).unwrap();
                        let interrupted = store.backup().unwrap().restore_in(dir.path()).unwrap();
                        let worker = forgecrade_text::TextWorkflow::new(
                            interrupted.path().to_owned(),
                            root.clone(),
                        );
                        worker.reconcile(scope, view.id, id).await.unwrap();
                        worker.reconcile(scope, view.id, id).await.unwrap();
                        assert!(!pending.exists());
                        assert_eq!(
                            forgecrade_t3::RoleProof::retained(&area, proof.intent.clone())
                                .unwrap(),
                            proof
                        );
                    }
                    let backup = forgecrade_archive::capture(&root, &mut store).unwrap();
                    let copy = forgecrade_archive::restore(&root, backup.digest, None).unwrap();
                    assert_eq!(copy.receipts, if cuts < 2 { 3 } else { 4 });
                    assert_eq!(copy.unresolved, 1);
                    assert!(matches!(
                        Client::open_at(root.join("restored").join(copy.folder)).await,
                        Err(AppError::HistoricalState)
                    ));
                }
                if matches!(&ev.data,ProjectAction::Step{step:forgecrade_domain::WorkStep::Finish{outcome},..} if outcome.turn.is_some())
                {
                    cuts += 1;
                }
                store.append_project_event(scope, &ev.data, ev.at).unwrap();
            }
            assert_eq!(cuts, 3);
        }
        for (i, path) in records.iter().enumerate() {
            let bytes = fs::read(path).unwrap();
            fs::remove_file(path).unwrap();
            assert!(client.archive_capture().await.is_err());
            assert!(
                client
                    .execute_for(
                        &gated,
                        Command::Decide(id, flow.gate().unwrap(), Choice::Approve)
                    )
                    .await
                    .is_err()
            );
            fs::copy(&records[(i + 1) % records.len()], path).unwrap();
            assert!(client.archive_capture().await.is_err());
            assert!(
                client
                    .execute_for(
                        &gated,
                        Command::Decide(id, flow.gate().unwrap(), Choice::Approve)
                    )
                    .await
                    .is_err()
            );
            fs::write(path, bytes).unwrap();
        }
    } else {
        assert_eq!(flow.mode, WorkMode::Local);
    }
    let gate = flow.gate().unwrap();
    let delivered = client
        .execute_for(&gated, Command::Decide(id, gate, Choice::Approve))
        .await
        .unwrap()
        .selected
        .unwrap();
    assert_eq!(
        delivered.runs[0].workflow.as_ref().unwrap().status(),
        WorkflowStatus::Delivered
    );
    drop(client);
    let reopened = Client::open_at(root.clone()).await.unwrap();
    let snapshot = reopened.archive_capture().await.unwrap();
    assert_eq!(
        reopened
            .archive_restore(snapshot.digest)
            .await
            .unwrap()
            .receipts,
        if combined {
            6
        } else if offline {
            4
        } else {
            1
        }
    );
    assert_eq!(
        reopened
            .execute(Command::Select(view.id))
            .await
            .unwrap()
            .selected,
        Some(delivered)
    );
    assert_eq!(
        planning_journal(&root)
            .iter()
            .filter(|event| matches!(event.data, ProjectAction::Suggest { .. }))
            .count(),
        1
    );
    assert!(git(&source, &["status", "--porcelain"]).is_empty());
    assert_eq!(
        git(
            &source,
            &["for-each-ref", "--format=%(objectname)", "refs/forgecrade"]
        ),
        gate.candidate.as_str()
    );
}

async fn reserved_t3(dir: &TempDir, at: Option<u64>) -> (PathBuf, ProjectView, ProjectAction) {
    let (root, view) = interrupted_request(dir).await;
    let mut store = forgecrade_persistence::Store::open(&root.join("forgecrade.sqlite")).unwrap();
    let entry = store.projects().unwrap().remove(0);
    let run = &view.runs[0];
    let id = AttemptId::new();
    let mut request = ProjectAction::Suggest {
        scope: scope(&view),
        run: run.id,
        sha: run.sha,
        files: SuggestionFiles,
        mode: WorkMode::T3,
        reservation: None,
    };
    let version = PlanningVersion::Two;
    let context = planner_context(&entry, run, &request, version).unwrap();
    if let ProjectAction::Suggest { reservation, .. } = &mut request {
        *reservation = Some(Reservation::new(id, 123, context, version));
    }
    let at = at.unwrap_or_else(now_ms);
    let pending = store
        .append_project_event(entry.root.unwrap(), &request, at)
        .unwrap()
        .into_value();
    (
        root,
        pending,
        ProjectAction::Suggested {
            project: entry.id,
            run: run.id,
            observation: SuggestionObservation {
                id,
                token: 123,
                context,
                verified_at: Some(at),
                result: SuggestionResult::Issue {
                    issue: PlanningIssue::Quota,
                },
            },
        },
    )
}

#[tokio::test]
async fn archive_retains_bound_proposal_and_refuses_mismatched_claim() {
    let dir = tempfile::tempdir().unwrap();
    let (root, view, mut receipt) = reserved_t3(&dir, None).await;
    let run = &view.runs[0];
    let p = run.planning.as_ref().unwrap();
    let selection = planner_input(run).unwrap().selection;
    let WorkResolution::Proposal { proposal: plan, .. } =
        propose_work(view.id, run, &selection, Some(PlanSource::Standard))
    else {
        panic!("proposal")
    };
    let ProjectAction::Suggested { observation, .. } = &mut receipt else {
        panic!("receipt")
    };
    observation.result = SuggestionResult::Proposal(Box::new(SuggestionProposal {
        suggestion: Suggestion::new(selection.operations.clone()).unwrap(),
        selection,
        digest: suggestion_digest(p, &plan).unwrap(),
        plan,
        turn: Some(PlanTurn {
            project_id: "project".into(),
            thread_id: "thread".into(),
            run_id: "turn".into(),
            worktree: "candidate".into(),
            input_sha: run.sha(),
            started_at: p.started_at,
            completed_at: p.started_at,
        }),
    }));
    let mut store = forgecrade_persistence::Store::open(&root.join("forgecrade.sqlite")).unwrap();
    let digest = store.projects().unwrap()[0].root.unwrap();
    store
        .append_project_event(digest, &receipt, now_ms())
        .unwrap();
    drop(store);
    let mut claim = DispatchClaim(digest, view.id, run.id, p.reservation);
    let path = root.join(format!("t3-claim-{}.json", p.id));
    fs::write(&path, serde_json::to_vec(&claim).unwrap()).unwrap();
    fs::write(
        forgecrade_text::planner_proof(&root, p.id),
        serde_json::to_vec(&receipt).unwrap(),
    )
    .unwrap();
    let client = Client::open_at(root.clone()).await.unwrap();
    let snapshot = client.archive_capture().await.unwrap();
    let copy = client.archive_restore(snapshot.digest).await.unwrap();
    assert_eq!(copy.receipts, 1);
    assert!(matches!(
        Client::open_at(root.join("restored").join(copy.folder)).await,
        Err(AppError::HistoricalState)
    ));
    let mut discordant = receipt.clone();
    if let ProjectAction::Suggested { observation, .. } = &mut discordant {
        observation.verified_at = Some(observation.verified_at.unwrap() + 1);
    }
    let proof = forgecrade_text::planner_proof(&root, p.id);
    fs::write(&proof, serde_json::to_vec(&discordant).unwrap()).unwrap();
    assert!(matches!(
        client.archive_capture().await,
        Err(AppError::InvalidArchiveEvidence)
    ));
    fs::write(&proof, serde_json::to_vec(&receipt).unwrap()).unwrap();
    claim.0 = Digest::from_bytes([0; 32]);
    fs::write(path, serde_json::to_vec(&claim).unwrap()).unwrap();
    assert!(matches!(
        client.archive_capture().await,
        Err(AppError::InvalidArchiveEvidence)
    ));
}

#[tokio::test]
async fn cancelled_t3_accepts_only_its_late_receipt_across_two_reopens() {
    let dir = tempfile::tempdir().unwrap();
    let (root, pending, receipt) = reserved_t3(&dir, None).await;
    let client = Client::open_at(root.clone()).await.unwrap();
    client.execute(Command::Select(pending.id)).await.unwrap();
    let run = &pending.runs[0];
    let attempt = run.planning.as_ref().unwrap().id;
    fs::rename(
        dir.path().join("Città di prova/Receipt"),
        dir.path().join("moved-receipt"),
    )
    .unwrap();
    let cancelled = client
        .execute_for(&pending, Command::CancelPlanner(run.id, attempt))
        .await
        .unwrap()
        .selected
        .unwrap();
    drop(client);
    let events = planning_journal(&root);
    let path = root.join(format!("forgecrade.sqlite.suggest-{attempt}.json"));
    let mut other = receipt.clone();
    if let ProjectAction::Suggested { observation, .. } = &mut other {
        observation.token += 1;
    }
    fs::write(&path, serde_json::to_vec(&other).unwrap()).unwrap();
    assert!(matches!(
        Client::open_at(root.clone()).await,
        Err(AppError::Uncertain)
    ));
    assert!(path.exists());
    fs::write(&path, serde_json::to_vec(&receipt).unwrap()).unwrap();
    for _ in 0..2 {
        let client = Client::open_at(root.clone()).await.unwrap();
        assert_eq!(
            client
                .execute(Command::Select(pending.id))
                .await
                .unwrap()
                .selected
                .as_ref(),
            Some(&cancelled)
        );
        assert!(!path.exists());
        assert_eq!(events, planning_journal(&root));
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
async fn offline_replay_checks_bundle_choice_before_reopening_moved_checkout() {
    let fixture = PlanningFixture::new().await;
    let intent = scope(&fixture.request);
    let id = fixture.request.runs[0].id;
    let original = Command::SuggestOffline(id, fixture.root.join("unavailable-bundle"));
    let response = fixture
        .client
        .execute_intent(intent, original.clone())
        .await
        .unwrap();
    let before = fixture.journal();
    fs::rename(&fixture.source, fixture.source.with_file_name("Moved")).unwrap();
    let replayed = fixture
        .client
        .execute_intent(intent, original)
        .await
        .unwrap();
    assert_eq!(response.selected, replayed.selected);
    assert!(matches!(
        fixture
            .client
            .execute_intent(
                intent,
                Command::SuggestOffline(id, fixture.root.join("different"))
            )
            .await,
        Err(AppError::Stale)
    ));
    assert_eq!(before, fixture.journal());
}

#[tokio::test]
async fn moved_checkout_does_not_block_stop_recovery() {
    let fixture = PlanningFixture::new().await;
    let id = fixture.request.runs[0].id;
    let ready = fixture
        .client
        .execute_for(&fixture.request, Command::Suggest(id))
        .await
        .unwrap()
        .selected
        .unwrap();
    let run = &ready.runs[0];
    let p = run.planning.as_ref().unwrap();
    let launch = ProjectAction::Launch {
        scope: scope(&ready),
        run: id,
        sha: run.sha,
        mode: WorkMode::Local,
        plan: run.proposal.clone().unwrap(),
        confirmation: Some(Confirmation {
            attempt: p.id,
            digest: p.digest.unwrap(),
            selection: run.selection.clone().unwrap(),
        }),
    };
    let mut store =
        forgecrade_persistence::Store::open(&fixture.root.join("forgecrade.sqlite")).unwrap();
    let root = store.projects().unwrap()[0].root.unwrap();
    let running = store
        .append_project_event(root, &launch, now_ms())
        .unwrap()
        .into_value();
    drop(store);
    fs::rename(&fixture.source, fixture.source.with_file_name("Moved")).unwrap();
    let stopped = fixture
        .client
        .execute_for(&running, Command::Pause(id))
        .await
        .unwrap()
        .selected
        .unwrap();
    assert_eq!(
        stopped.runs[0].workflow.as_ref().unwrap().reason(),
        Some(WorkHold::Stopped)
    );
    assert_eq!(running.version + 2, stopped.version);
    drop(fixture.client);
    let reopened = Client::open_at(fixture.root).await.unwrap();
    assert_eq!(
        reopened
            .execute(Command::Select(ready.id))
            .await
            .unwrap()
            .selected,
        Some(stopped)
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires pinned T3 0.1.16, adjacent sidecar and Linux sandbox"]
async fn offline_invoice_runs_the_reserved_dag_and_reviews_exact_candidate()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let client = Client::open_at(dir.path().join("state")).await?;
    let control = client.t3_diagnostic();
    let bundle = std::env::var_os("FORGECRADE_TEST_T3_BUNDLE").ok_or("bundle")?;
    let profile = control
        .invoice(bundle.into(), forgecrade_invoice::Limits::default())
        .await
        .map_err(|e| e.code)?;
    tokio::task::spawn_blocking(move || {
        let rt = tokio::runtime::Handle::current();
        use forgecrade_invoice::{Choice, Control, ControlAction, Decision};
        let seed = profile.snapshot()?;
        assert_eq!(seed.turns, 0);
        let pause = Control::new(seed.seed.run, ControlAction::Pause);
        assert!(profile.control(pause)?.paused);
        assert!(profile.drive(&rt)?.paused);
        assert_eq!(profile.control(pause)?.turns, 0);
        profile.control(Control::new(seed.seed.run, ControlAction::Resume))?;
        let gate = profile.drive(&rt)?;
        assert_eq!(gate.status, forgecrade_invoice::Status::AwaitingApproval);
        assert_eq!(gate.turns, 4);
        assert_eq!(gate.reviews.len(), 3);
        assert!(gate.reviews.iter().all(|r| r.turn.is_some()));
        let review = gate.candidate.as_ref().unwrap();
        assert!(review.pass);
        assert_eq!(
            review.sha,
            gate.gate.as_ref().unwrap().candidate_sha.unwrap()
        );
        assert_eq!(review.turn.input_sha, review.sha);
        let diff = profile.diff()?.unwrap();
        assert!(diff.contains("+122"));
        assert_eq!(profile.drive(&rt)?, gate);
        assert_eq!(profile.diff()?.as_ref(), Some(&diff));
        let decision = Decision {
            gate: gate.gate.clone().unwrap(),
            choice: Choice::Approve,
        };
        let done = profile.decide(&rt, decision.clone())?;
        assert_eq!(done.integrated_sha, Some(review.sha));
        assert_eq!(done.turns, 4);
        assert_eq!(profile.decide(&rt, decision.clone())?, done);
        assert!(
            profile
                .decide(
                    &rt,
                    Decision {
                        choice: Choice::Reject,
                        ..decision
                    }
                )
                .is_err()
        );
        assert_eq!(profile.diff()?.as_ref(), Some(&diff));
        Ok::<_, forgecrade_invoice::InvoiceError>(())
    })
    .await??;
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires pinned T3 0.1.16, adjacent sidecar and Linux sandbox"]
async fn offline_invoice_fences_cancel_and_exhaustion_before_the_second_wave()
-> Result<(), Box<dyn std::error::Error>> {
    use forgecrade_invoice::{Control, ControlAction, Limits, Status};
    let dir = tempfile::tempdir()?;
    let client = Client::open_at(dir.path().join("state")).await?;
    let bundle = std::env::var_os("FORGECRADE_TEST_T3_BUNDLE").ok_or("bundle")?;
    for cancel in [true, false] {
        let control = client.t3_diagnostic();
        let profile = control
            .invoice(
                bundle.clone().into(),
                Limits {
                    turns: 2,
                    ..Default::default()
                },
            )
            .await?;
        let worker = profile.clone();
        let driving =
            tokio::task::spawn_blocking(move || worker.drive(&tokio::runtime::Handle::current()));
        if cancel {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                let plan = profile.snapshot()?;
                if plan.status == Status::Reserved {
                    let stopped =
                        profile.control(Control::new(plan.seed.run, ControlAction::Cancel))?;
                    assert_eq!(stopped.status, Status::Cancelling);
                    break;
                }
                assert!(std::time::Instant::now() < until && !driving.is_finished());
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }
        let done = driving.await??;
        assert_eq!(
            done.status,
            if cancel {
                Status::Cancelled
            } else {
                Status::BudgetExhausted
            }
        );
        assert_eq!(done.turns, 2);
        assert!(done.gate.is_none() && done.lease.is_none());
        assert_eq!(profile.snapshot()?, done);
    }
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires pinned T3 0.1.16, adjacent sidecar and Linux sandbox"]
async fn desktop_invoice_reopens_exact_offline_consent_and_gate()
-> Result<(), Box<dyn std::error::Error>> {
    desktop_invoice_recovery(false).await
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires pinned T3 0.1.16, adjacent sidecar and Linux sandbox"]
async fn desktop_invoice_reject_recovers_archive_before_and_after_decision()
-> Result<(), Box<dyn std::error::Error>> {
    desktop_invoice_recovery(true).await
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires pinned T3 0.1.16, adjacent sidecar and Linux sandbox"]
async fn desktop_invoice_archive_preserves_first_commit_and_both_receipts()
-> Result<(), Box<dyn std::error::Error>> {
    use forgecrade_invoice::{Control, ControlAction, Limits, Status};
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("state");
    let client = Client::open_at(root.clone()).await?;
    let area = root.join("invoice");
    let checkpoint = area.join("net-1.verified");
    fs::create_dir_all(&checkpoint)?;
    let bundle = std::env::var_os("FORGECRADE_TEST_T3_BUNDLE").ok_or("bundle")?;
    let held = client
        .invoice_offline(
            bundle.into(),
            Limits {
                concurrency: 2,
                turns: 4,
                ..Default::default()
            },
        )
        .await?
        .ok_or("plan")?;
    assert_eq!(held.status, Status::Reserved);
    assert_eq!(
        (held.turns, held.reviews.len(), held.pending.len()),
        (2, 0, 2)
    );
    assert!(held.lease.is_none() && held.gate.is_none());
    fs::remove_dir(checkpoint)?;
    let commit = git(&area.join("net-1"), &["rev-parse", "HEAD"]);
    assert_ne!(commit, held.seed.base_sha.to_string());
    client
        .invoice_control(Control::new(held.seed.run, ControlAction::Cancel))
        .await?;
    drop(client);
    let owner = Client::open_at(root.clone()).await?;
    let stopped = owner.invoice_snapshot().await?.ok_or("plan")?;
    assert_eq!(stopped.status, Status::Cancelled);
    let snapshot = owner.archive_capture().await?;
    let copy = owner.archive_restore(snapshot.digest).await?;
    assert_eq!((copy.receipts, copy.unresolved), (2, 1));
    let restored = root.join("restored").join(copy.folder);
    let records: serde_json::Value =
        serde_json::from_slice(&fs::read(restored.join("records.json"))?)?;
    assert_eq!(
        records["partialInvoice"][0]["outcome"]["confirmed"]["revision"]["sha"],
        commit
    );
    assert!(matches!(
        Client::open_at(restored).await,
        Err(AppError::HistoricalState)
    ));
    assert_eq!(owner.invoice_snapshot().await?, Some(stopped));
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires pinned T3 0.1.16, adjacent sidecar and Linux sandbox"]
async fn desktop_invoice_terminal_and_partial_evidence() -> Result<(), Box<dyn std::error::Error>> {
    use forgecrade_invoice::{Control, ControlAction, Limits, Status};
    let bundle = std::env::var_os("FORGECRADE_TEST_T3_BUNDLE").ok_or("bundle")?;
    for partial in [false, true] {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("state");
        let client = Client::open_at(root.clone()).await?;
        let receipts = root.join("invoice/t3-receipts");
        let run = client.invoice_offline_inputs(
            bundle.clone().into(),
            Limits {
                concurrency: 1,
                turns: 1,
                ..Default::default()
            },
            Some(forgecrade_invoice::InvoiceInputs { net: 284, tax: 57 }),
        );
        let control = async {
            if partial {
                let until = tokio::time::Instant::now() + std::time::Duration::from_secs(90);
                loop {
                    if let Some(plan) = client.invoice_snapshot().await? {
                        let grant = receipts.join(format!("{}-net-1.invoice", plan.seed.run));
                        if fs::read(grant)
                            .ok()
                            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                            .is_some_and(|v| v["granted"] == true)
                        {
                            client
                                .invoice_control(Control::new(plan.seed.run, ControlAction::Pause))
                                .await?;
                            break;
                        }
                    }
                    assert!(tokio::time::Instant::now() < until);
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            }
            Ok::<_, AppError>(())
        };
        let (done, control) = tokio::join!(run, control);
        control?;
        let done = done?.ok_or("missing Invoice plan")?;
        assert_eq!(done.turns, 1);
        assert!(done.candidate.is_none());
        let lost = receipts.join(format!("{}-net-1.receipt", done.seed.run));
        let original = fs::read(&lost)?;
        if partial {
            assert!(done.paused && done.reviews.is_empty());
            let attestation = lost.with_extension("attestation");
            let saved = fs::read(&attestation)?;
            fs::remove_file(&attestation)?;
            assert!(matches!(
                client.archive_capture().await,
                Err(AppError::InvalidArchiveEvidence)
            ));
            // The grant alone is unresolved. A copy may retain it as history
            // but must never promote it to a completed turn.
            fs::remove_file(&lost)?;
            let uncertain = client.archive_capture().await?;
            let copy = client.archive_restore(uncertain.digest).await?;
            assert_eq!((copy.receipts, copy.unresolved), (0, 1));
            let folder = root.join("restored").join(copy.folder);
            let records: serde_json::Value =
                serde_json::from_slice(&fs::read(folder.join("records.json"))?)?;
            assert_eq!(records["partialInvoice"][0]["outcome"], "unconfirmed");
            assert!(matches!(
                Client::open_at(folder).await,
                Err(AppError::HistoricalState)
            ));
            fs::write(&lost, &original)?;
            fs::write(attestation, saved)?;
            let backup = client.archive_capture().await?;
            let copy = client.archive_restore(backup.digest).await?;
            assert_eq!((copy.receipts, copy.unresolved), (1, 1));
            assert!(matches!(
                Client::open_at(root.join("restored").join(copy.folder)).await,
                Err(AppError::HistoricalState)
            ));
        } else {
            assert_eq!(done.status, Status::BudgetExhausted);
            assert_eq!(done.reviews.len(), 1);
        }
        let audit = client.invoice_audit().await?;
        drop(client);
        fs::remove_file(&lost)?;
        let reopened = Client::open_at(root.clone()).await?;
        assert_eq!(fs::read(&lost)?, original);
        assert_eq!(reopened.invoice_snapshot().await?, Some(done));
        assert_eq!(reopened.invoice_audit().await?, audit);
        assert_eq!(
            fs::read_dir(&receipts)?
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|ext| ext == "intent"))
                .count(),
            1
        );
        let owner = if partial {
            let run = reopened.invoice_snapshot().await?.ok_or("plan")?.seed.run;
            reopened
                .invoice_control(Control::new(run, ControlAction::Cancel))
                .await?;
            drop(reopened);
            let owner = Client::open_at(root.clone()).await?;
            let stopped = owner.invoice_snapshot().await?.ok_or("plan")?;
            assert_eq!(stopped.status, Status::Cancelled);
            assert_eq!(stopped.turns, 1);
            assert!(stopped.lease.is_none());
            owner
        } else {
            reopened
        };
        let backup = owner.archive_capture().await?;
        let copy = owner.archive_restore(backup.digest).await?;
        assert_eq!(copy.receipts, 1);
        assert_eq!(copy.unresolved, usize::from(partial));
        assert_eq!(fs::read(&lost)?, original);
        assert!(matches!(
            Client::open_at(root.join("restored").join(copy.folder)).await,
            Err(AppError::HistoricalState)
        ));
    }
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
async fn desktop_invoice_recovery(reject: bool) -> Result<(), Box<dyn std::error::Error>> {
    use forgecrade_invoice::{Choice, Decision, Limits, Status};
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("state");
    let bundle = std::env::var_os("FORGECRADE_TEST_T3_BUNDLE").ok_or("bundle")?;
    let bundle_dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?;
    let copy = bundle_dir.path().join("copy");
    let missing = bundle_dir.path().join("removed");
    let bundle = if reject {
        assert!(
            std::process::Command::new("/usr/bin/cp")
                .args(["-a", "--reflink=auto", "--"])
                .arg(bundle)
                .arg(&copy)
                .status()?
                .success()
        );
        copy.clone().into_os_string()
    } else {
        bundle
    };
    let client = Client::open_at(root.clone()).await?;
    let inputs = reject.then_some(forgecrade_invoice::InvoiceInputs { net: 284, tax: 57 });
    let gate = client
        .invoice_offline_inputs(
            bundle.into(),
            Limits {
                turns: 4,
                ..Default::default()
            },
            inputs,
        )
        .await?
        .ok_or("plan")?;
    assert_eq!(gate.status, Status::AwaitingApproval);
    assert_eq!(gate.turns, 4);
    assert_eq!(gate.seed.inputs, inputs);
    let one = gate.reviews[0].turn.as_ref().unwrap();
    if reject {
        assert!(client.invoice_diff().await?.unwrap().contains("341"));
        if cfg!(debug_assertions) {
            assert!(one.completed_at - one.started_at > 8_000);
        }
    }
    let two = gate.reviews[1].turn.as_ref().unwrap();
    assert!(
        one.started_at < two.completed_at && two.started_at < one.completed_at,
        "duration {} / {} ms, start difference {} ms",
        one.completed_at - one.started_at,
        two.completed_at - two.started_at,
        one.started_at.abs_diff(two.started_at)
    );
    let before = client.invoice_audit().await?;
    drop(client);
    let client = Client::open_at(root.clone()).await?;
    assert_eq!(client.invoice_snapshot().await?, Some(gate.clone()));
    assert_eq!(client.invoice_audit().await?, before);
    assert!(client.invoice_authorized(gate.seed.clone()).await);
    let mut other = gate.seed.clone();
    other.limits = Some(Limits::default());
    assert!(!client.invoice_authorized(other).await);
    let decision = Decision {
        gate: gate.gate.clone().unwrap(),
        choice: if reject {
            Choice::Reject
        } else {
            Choice::Approve
        },
    };
    let receipts = root.join("invoice/t3-receipts");
    let records = |ext: &str| -> std::io::Result<Vec<std::path::PathBuf>> {
        let mut files = Vec::new();
        for entry in fs::read_dir(&receipts)? {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == ext) {
                files.push(path);
            }
        }
        files.sort();
        Ok(files)
    };
    let intents = records("intent")?;
    let originals = records("receipt")?;
    assert_eq!((intents.len(), originals.len()), (4, 4));
    let bytes = originals
        .iter()
        .map(fs::read)
        .collect::<std::io::Result<Vec<_>>>()?;
    for path in &originals {
        fs::remove_file(path)?;
    }
    assert!(client.archive_capture().await.is_err());
    assert!(records("receipt")?.is_empty());
    let client = if reject {
        drop(client);
        let reopened = Client::open_at(root.clone()).await?;
        assert_eq!(reopened.invoice_snapshot().await?, Some(gate.clone()));
        let archive = reopened.archive_capture().await?;
        let copy = reopened.archive_restore(archive.digest).await?;
        assert_eq!(copy.receipts, 4);
        assert!(matches!(
            Client::open_at(root.join("restored").join(copy.folder)).await,
            Err(AppError::HistoricalState)
        ));
        reopened
    } else {
        client
    };
    if reject {
        fs::rename(&copy, &missing)?;
    }
    let done = client
        .invoice_decide(decision.clone())
        .await
        .expect("verify all four original turns before delivery")
        .unwrap();
    let client = if reject {
        let audit = client.invoice_audit().await?;
        drop(client);
        let reopened = Client::open_at(root.clone()).await?;
        assert_eq!(reopened.invoice_decide(decision).await?, Some(done.clone()));
        assert_eq!(reopened.invoice_audit().await?, audit);
        fs::rename(&missing, &copy)?;
        reopened
    } else {
        client
    };
    assert_eq!(records("intent")?, intents);
    assert_eq!(records("receipt")?, originals);
    assert_eq!(
        originals
            .iter()
            .map(fs::read)
            .collect::<std::io::Result<Vec<_>>>()?,
        bytes
    );
    let backup = client
        .archive_capture()
        .await
        .expect("archive after receipt recovery");
    let copy = client.archive_restore(backup.digest).await?;
    assert_eq!(copy.receipts, 4);
    assert!(matches!(
        Client::open_at(root.join("restored").join(copy.folder)).await,
        Err(AppError::HistoricalState)
    ));
    if reject {
        assert_eq!(done.status, Status::Rejected);
        assert_eq!(done.integrated_sha, None);
        fs::remove_file(&originals[0])?;
    } else {
        assert_eq!(done.integrated_sha, gate.candidate.map(|c| c.sha));
    }
    assert_eq!(done.turns, 4);
    assert_eq!(done.reviews, gate.reviews);
    drop(client);
    let reopened = Client::open_at(root).await?;
    assert_eq!(reopened.invoice_snapshot().await?, Some(done));
    assert_eq!(records("intent")?, intents);
    assert_eq!(fs::read(&originals[0])?, bytes[0]);
    reopened.archive_capture().await?;
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires pinned T3 0.1.16, adjacent sidecar and Linux sandbox"]
async fn minutes_offline_reopens_review_and_archives_two_roles()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("state");
    let bundle = std::env::var_os("FORGECRADE_TEST_T3_BUNDLE").ok_or("bundle")?;
    let client = Client::open_at(root.clone()).await?;
    let project = client.minutes_register().await?.project.ok_or("project")?;
    let blocked = root.join("minutes/author-changes-v1.json");
    fs::create_dir(&blocked)?;
    assert!(
        client
            .minutes_offline(project, bundle.clone().into())
            .await
            .is_err()
    );
    fs::remove_dir(blocked)?;
    assert!(client.minutes_view().await?.offline_recovery);
    let minutes = root.join("minutes");
    let pending = fs::read_dir(&minutes)?
        .flatten()
        .find(|e| e.file_name().to_string_lossy().starts_with("pending-"))
        .ok_or("pending")?
        .path();
    let private = fs::read_dir(&pending)?.next().ok_or("role")??.path();
    let record = fs::read_dir(private.join("t3-receipts"))?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|s| s == "attestation"))
        .ok_or("attestation")?;
    let saved = fs::read(&record)?;
    fs::remove_file(&record)?;
    let digest = record.with_extension("result-digest");
    let original = fs::read(&digest)?;
    fs::remove_file(&digest)?;
    assert!(matches!(
        client.archive_capture().await,
        Err(AppError::InvalidArchiveEvidence)
    ));
    fs::write(digest, original)?;
    let backup = client.archive_capture().await?;
    assert!(!record.exists());
    fs::write(&record, saved)?;
    let copy = client.archive_restore(backup.digest).await?;
    assert_eq!((copy.receipts, copy.unresolved), (1, 1));
    let restored = root.join("restored").join(copy.folder);
    assert!(
        pending.is_dir()
            && !restored
                .join("minutes")
                .join(pending.file_name().unwrap())
                .exists()
    );
    assert!(matches!(
        Client::open_at(restored).await,
        Err(AppError::HistoricalState)
    ));
    drop(client);
    let client = Client::open_at(root.clone()).await?;
    let view = client.minutes_offline(project, bundle.into()).await?;
    let gate = view.gate.ok_or("review")?;
    let ledger = root.join("minutes/rust-journal-v1.json");
    let bytes = fs::read(&ledger)?;
    let document: serde_json::Value = serde_json::from_slice(&bytes)?;
    let roles = &document["events"][1]["roles"];
    assert_eq!(roles["author"]["receipt"]["output"], "DONE");
    assert_eq!(
        roles["review"]["receipt"]["output"],
        format!("APPROVE {}", gate.candidate)
    );
    drop(client);
    let client = Client::open_at(root.clone()).await?;
    assert_eq!(client.minutes_view().await?, view);
    assert_eq!(fs::read(&ledger)?, bytes);
    // Reconstruct two interrupted synthetic journal prefixes from the same
    // verified role results. The attempt ref already exists in both cases.
    let mut cut = document.clone();
    cut["events"].as_array_mut().unwrap().truncate(1);
    let evaluated = &document["events"][1];
    let gate_backup = client.archive_capture().await?;
    assert_eq!(
        client.archive_restore(gate_backup.digest).await?.receipts,
        2
    );
    let proof: forgecrade_t3::RoleProof = serde_json::from_value(roles["author"].clone())?;
    for reviewed in [false, true] {
        cut["checkpoint"] = serde_json::json!({
            "run":project.run,"author":roles["author"],
            "changes":proof.attestation.as_ref().unwrap().changes(),
            "candidate":reviewed.then_some(gate.candidate),"qa":reviewed.then_some(&evaluated["evidence"]),
            "qualified":reviewed,"claimed":reviewed,"review":reviewed.then_some(&roles["review"]),
            "at":evaluated["at"]
        });
        if reviewed {
            let mut prep = cut.clone();
            prep["checkpoint"]["review"] = serde_json::Value::Null;
            let pending = minutes.join(format!(
                "pending-{}",
                cut["events"][0]["reviewer"].as_str().unwrap()
            ));
            fs::create_dir_all(pending.join("role-prepare/repo"))?;
            fs::write(&ledger, serde_json::to_vec(&prep)?)?;
            let snapshot = client.archive_capture().await?;
            let restored = client.archive_restore(snapshot.digest).await?;
            assert_eq!((restored.receipts, restored.unresolved), (1, 1));
            assert!(matches!(
                Client::open_at(root.join("restored").join(restored.folder)).await,
                Err(AppError::HistoricalState)
            ));
            fs::remove_dir_all(&pending)?;
        }
        fs::write(&ledger, serde_json::to_vec(&cut)?)?;
        let backup = client
            .archive_capture()
            .await
            .unwrap_or_else(|e| panic!("Minutes cut reviewed={reviewed} capture {e:?}"));
        let copy = client.archive_restore(backup.digest).await?;
        assert_eq!(
            (copy.receipts, copy.unresolved),
            (1 + usize::from(reviewed), 1)
        );
        let folder = root.join("restored").join(copy.folder);
        let reference = format!(
            "refs/forgecrade/attempts/{}",
            cut["events"][0]["implementer"].as_str().unwrap()
        );
        assert_eq!(
            git(&folder.join("minutes/repo.git"), &["rev-parse", &reference]),
            gate.candidate.as_str()
        );
        assert!(matches!(
            Client::open_at(folder).await,
            Err(AppError::HistoricalState)
        ));
    }
    fs::write(&ledger, &bytes)?;
    assert_eq!(
        client.minutes_decide(gate, Choice::Approve).await?.status,
        MinutesStatus::Delivered
    );
    let snapshot = client.archive_capture().await?;
    let copy = client.archive_restore(snapshot.digest).await?;
    assert!(matches!(
        Client::open_at(root.join("restored").join(copy.folder)).await,
        Err(AppError::HistoricalState)
    ));
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires pinned T3 0.1.16, adjacent sidecar and Linux sandbox"]
async fn minutes_offline_parameterized_suite_and_independent_veto()
-> Result<(), Box<dyn std::error::Error>> {
    use forgecrade_t3::MinutesWriter;
    let bundle = std::env::var_os("FORGECRADE_TEST_T3_BUNDLE").ok_or("bundle")?;
    for writer in [MinutesWriter::Composition, MinutesWriter::Sparse] {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("state");
        let client = Client::open_at(root.clone()).await?;
        let project = client.minutes_register().await?.project.ok_or("project")?;
        let view = client
            .minutes_offline_writer(project, bundle.clone().into(), writer)
            .await?;
        let evidence = view.evidence.as_ref().ok_or("evidence")?;
        assert_eq!(evidence.exit, 0);
        let ledger = root.join("minutes/rust-journal-v1.json");
        let bytes = fs::read(&ledger)?;
        let document: serde_json::Value = serde_json::from_slice(&bytes)?;
        let answer = &document["events"][1]["roles"]["review"]["receipt"]["output"];
        if writer == MinutesWriter::Sparse {
            assert_eq!(answer, &format!("REJECT {} TESTS", evidence.candidate));
            assert!(view.gate.is_none());
            assert_eq!(view.status, MinutesStatus::Failed);
            assert!(view.veto.is_some());
        } else {
            assert_eq!(answer, &format!("APPROVE {}", evidence.candidate));
            assert_eq!(view.gate.ok_or("review")?.candidate, evidence.candidate);
        }
        drop(client);
        let client = Client::open_at(root.clone()).await?;
        assert_eq!(client.minutes_view().await?, view);
        assert_eq!(fs::read(&ledger)?, bytes);
        let archive = client.archive_capture().await?;
        let copy = client.archive_restore(archive.digest).await?;
        assert!(matches!(
            Client::open_at(root.join("restored").join(copy.folder)).await,
            Err(AppError::HistoricalState)
        ));
    }
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires verified T3 0.1.16, adjacent sidecar and Linux sandbox"]
async fn unavailable_resume_is_paused_visible_and_cancellable()
-> Result<(), Box<dyn std::error::Error>> {
    use forgecrade_application::InvoiceActivity;
    use forgecrade_invoice::{Control, ControlAction, Invoice, Limits, OfflineInvoice, Status};
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("state");
    let bundle_dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?;
    let copy = bundle_dir.path().join("copy");
    let source = std::env::var_os("FORGECRADE_TEST_T3_BUNDLE").ok_or("bundle")?;
    assert!(
        std::process::Command::new("/usr/bin/cp")
            .args(["-a", "--reflink=auto", "--"])
            .arg(source)
            .arg(&copy)
            .status()?
            .success()
    );
    let client = Client::open_at(root.clone()).await?;
    let engine = Invoice::open(&root.join("forgecrade.sqlite"), &root.join("invoice"))?;
    let staged = copy.clone();
    let run = tokio::task::spawn_blocking(move || {
        let rt = tokio::runtime::Handle::current();
        let profile = OfflineInvoice::authorize(engine, staged, Limits::default(), &rt)?;
        let run = profile.snapshot()?.seed.run;
        profile.control(Control::new(run, ControlAction::Pause))?;
        Ok::<_, forgecrade_invoice::InvoiceError>(run)
    })
    .await??;
    let missing = bundle_dir.path().join("removed");
    fs::rename(&copy, &missing)?;
    let mut changes = client.subscribe();
    client
        .invoice_control(Control::new(run, ControlAction::Resume))
        .await?;
    tokio::time::timeout(std::time::Duration::from_secs(30), changes.changed()).await??;
    assert_eq!(
        client.invoice_activity(),
        InvoiceActivity::RuntimeUnavailable
    );
    let held = client.invoice_snapshot().await?.ok_or("plan")?;
    assert!(held.paused && held.lease.is_none());
    assert_eq!(held.turns, 0);
    drop(client);
    fs::rename(missing, &copy)?;
    let reopened = Client::open_at(root).await?;
    assert_eq!(reopened.invoice_snapshot().await?, Some(held));
    let cancelled = reopened
        .invoice_control(Control::new(run, ControlAction::Cancel))
        .await?
        .ok_or("cancelled")?;
    assert_eq!(cancelled.status, Status::Cancelled);
    assert_eq!(cancelled.turns, 0);
    Ok(())
}
