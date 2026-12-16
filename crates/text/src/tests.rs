use std::path::PathBuf;

use forgecrade_domain::{
    CommandScope, IntakeRequest, OperationId, PlanSource, Priority, Profile, Sha, TextOperation,
    TextSelection, WorkFile, WorkTask, WorkVerdict, propose_work, work_ref,
};
use forgecrade_git::IsolatedRepository;
use tempfile::TempDir;

use super::*;
use crate::inspect_source;

struct Fixture {
    _temp: TempDir,
    worker: TextWorkflow,
    source: PathBuf,
    scope: Scope,
    sha: Sha,
    launch: ProjectAction,
}

fn prepare() -> Result<Fixture> {
    prepare_fixture(false)
}

fn prepare_fixture(catalog: bool) -> Result<Fixture> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let projects = root.join("projects with spaces Ω");
    let state = root.join("state");
    fs::create_dir(&projects)?;
    fs::create_dir(&state)?;
    let source = projects.join("Text");
    let git = IsolatedRepository::create(&source)?;
    let sha: Sha = if catalog {
        git.seed_catalog(&forgecrade_runtime::catalog_files())?;
        forgecrade_git::CATALOG_BASE.parse()?
    } else {
        git.seed(
            &[
                (
                    "index.mjs",
                    b"export function format(value) { return value }\n",
                ),
                ("index.test.mjs", b"// Add regression tests here.\n"),
            ],
            "test: seed a synthetic Text fixture",
        )?
        .parse()?
    };
    let database = state.join("forgecrade.sqlite");
    let worker = TextWorkflow::new(database.clone(), state);
    let mut store = Store::open(&database)?;
    let repo = git.repository();
    let worker = if catalog {
        worker.with_catalog(repo)?
    } else {
        worker
    };
    let root: Digest = repo.scope().parse()?;
    let entry = store.register_project(
        root,
        "Text",
        repo.identity().parse()?,
        OperationId::new(),
        now()?,
        Some(&source),
    )?;
    let project = entry.id;
    let config = CommandScope {
        key: OperationId::new(),
        project,
        version: 1,
    };
    let configured = store
        .append_project_event(
            root,
            &ProjectAction::Configure {
                scope: config,
                profile: Profile::Test,
            },
            now()?,
        )?
        .into_value();
    let intake = CommandScope {
        key: OperationId::new(),
        project,
        version: configured.version,
    };
    let run = RunId::from(intake.key);
    let scope = Scope { root, project, run };
    let request = IntakeRequest {
        branch: "main".parse()?,
        sha,
        profile: Profile::Test,
        request: "Normalizza gli spazi e converti in maiuscolo.".to_owned(),
        criteria: "Restituisci parole maiuscole separate da uno spazio.".to_owned(),
        question: String::new(),
        priority: Priority::Normal,
        seconds: 15,
    };
    let view = worker
        .append(
            scope,
            &ProjectAction::Start {
                scope: intake,
                request,
            },
        )?
        .into_value();
    let compose = CommandScope {
        key: OperationId::new(),
        project,
        version: view.version,
    };
    let (space, input, expected) = if catalog {
        (TextOperation::Trim, "  Città  Blu  ", "CITTÀ  BLU")
    } else {
        (TextOperation::Spaces, " a  b ", "A B")
    };
    let selection = TextSelection {
        operations: vec![space, TextOperation::Upper],
        files: vec![WorkFile::Index, WorkFile::IndexTest],
        input: input.to_owned(),
        expected: expected.to_owned(),
    };
    let request = scope.run(&view)?;
    if catalog {
        assert!(inspect_source(repo, request, &selection).is_err());
    }
    assert_eq!(
        worker.inspect_source(repo, request, &selection)?,
        PlanSource::Standard
    );
    let resolution = propose_work(project, request, &selection, Some(PlanSource::Standard));
    let view = worker
        .append(
            scope,
            &ProjectAction::Compose {
                scope: compose,
                run,
                sha,
                selection,
                resolution: Some(resolution),
            },
        )?
        .into_value();
    let plan = scope.run(&view)?.proposal.clone().ok_or(TextError::State)?;
    let launch = ProjectAction::Launch {
        scope: CommandScope {
            key: OperationId::new(),
            project,
            version: view.version,
        },
        run,
        sha,
        mode: WorkMode::Local,
        plan,
        confirmation: None,
    };
    Ok(Fixture {
        _temp: temp,
        worker,
        source,
        scope,
        sha,
        launch,
    })
}

#[tokio::test]
async fn running_t3_history_stays_unchanged_on_reopen_and_stop() -> Result<()> {
    let Fixture {
        _temp,
        worker,
        scope,
        mut launch,
        ..
    } = prepare()?;
    if let ProjectAction::Launch { mode, .. } = &mut launch {
        *mode = WorkMode::T3;
    }
    let before = worker.append(scope, &launch)?.into_value();
    assert_eq!(phase(scope, &before)?, ApprovalPhase::Running);
    let stop = ProjectAction::RequestStop {
        scope: CommandScope {
            key: OperationId::new(),
            project: scope.project,
            version: before.version,
        },
        run: scope.run,
    };
    assert!(matches!(
        worker
            .apply(scope.root, stop, CancellationToken::new())
            .await,
        Err(TextError::Unavailable)
    ));
    for _ in 0..2 {
        assert_eq!(
            worker
                .reconcile(scope.root, scope.project, scope.run)
                .await?,
            before
        );
    }
    assert!(!worker.workspace()?.join(scope.run.as_str()).exists());
    Ok(())
}

#[tokio::test]
async fn orphaned_reservation_is_held_without_redispatch_and_replay_stays_idempotent() -> Result<()>
{
    let Fixture {
        _temp,
        worker,
        source,
        scope,
        launch,
        ..
    } = prepare()?;
    let owner = worker.acquire()?;
    assert!(matches!(worker.acquire(), Err(TextError::Busy)));
    let view = worker.append(scope, &launch)?.into_value();
    assert_eq!(phase(scope, &view)?, ApprovalPhase::Running);
    let active = worker
        .reconcile(scope.root, scope.project, scope.run)
        .await?;
    assert_eq!(phase(scope, &active)?, ApprovalPhase::Running);
    drop(owner);

    let held = worker
        .reconcile(scope.root, scope.project, scope.run)
        .await?;
    assert_eq!(workflow(scope, &held)?.reason(), Some(WorkHold::Ambiguous));
    let replayed = worker
        .apply(scope.root, launch, CancellationToken::new())
        .await?;
    assert_eq!(held, replayed);
    assert!(!worker.workspace()?.join(scope.run.as_str()).exists());
    assert!(
        forgecrade_git::Repository::inspect(&source)?
            .exact_ref(&work_ref(scope.run))
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn local_text_executes_correction_and_delivers_only_exact_approved_candidate() -> Result<()> {
    let Fixture {
        _temp,
        worker,
        source,
        scope,
        sha,
        launch,
    } = prepare()?;
    let initial = worker.read(scope)?;
    let history = _temp.path().join("historical");
    fs::create_dir(&history)?;
    let database = history.join("state.sqlite");
    Store::open(&worker.database)?.backup()?.save(&database)?;
    let historical = TextWorkflow::new(database, history);
    let supported = forgecrade_runtime::probe_check_support().await;
    let token = CancellationToken::new();
    let result = worker.apply(scope.root, launch, token.clone()).await;
    let repo = forgecrade_git::Repository::inspect(&source)?;
    if !supported {
        assert!(
            std::env::var_os("FORGECRADE_REQUIRE_TEXT_SANDBOX").is_none(),
            "a qualified Text sandbox is required for this test run"
        );
        eprintln!("Text sandbox unavailable; exercised refusal before reservation");
        assert!(matches!(result, Err(TextError::Unavailable)));
        assert_eq!(worker.read(scope)?, initial);
        assert!(repo.exact_ref(&work_ref(scope.run)).is_err());
        return Ok(());
    }

    let view = result?;
    let ApprovalPhase::Gate(gate) = phase(scope, &view)? else {
        return Err(TextError::State);
    };
    let flow = workflow(scope, &view)?;
    historical_gate_is_inert(&worker, &historical, scope, &initial, flow, gate).await?;
    assert!(flow.attempts.iter().any(|entry| {
        entry.task == WorkTask::Qa
            && entry
                .outcome
                .as_ref()
                .is_some_and(|receipt| receipt.verdict == WorkVerdict::Logic)
    }));
    let [.., qa, audit] = flow.attempts.as_slice() else {
        return Err(TextError::State);
    };
    assert_eq!(qa.input, gate.candidate);
    assert_eq!(audit.input, gate.candidate);
    assert_eq!(
        audit.outcome.as_ref().map(|proof| proof.verdict),
        Some(WorkVerdict::Approved)
    );
    let diff = worker
        .candidate_diff(scope.root, scope.project, scope.run)
        .await?
        .ok_or(TextError::State)?;
    assert!(diff.contains(".toUpperCase()"));
    assert!(repo.exact_ref(&work_ref(scope.run)).is_err());

    let invalid_gate = WorkGate {
        candidate: sha,
        ..gate
    };
    let approve = |gate| ProjectAction::Decide {
        scope: CommandScope {
            key: OperationId::new(),
            project: scope.project,
            version: view.version,
        },
        run: scope.run,
        gate,
        choice: Choice::Approve,
    };
    assert!(matches!(
        worker
            .apply(scope.root, approve(invalid_gate), token.clone())
            .await,
        Err(TextError::State)
    ));
    assert!(repo.exact_ref(&work_ref(scope.run)).is_err());

    let action = approve(gate);
    let delivered = worker
        .apply(scope.root, action.clone(), token.clone())
        .await?;
    assert_eq!(phase(scope, &delivered)?, ApprovalPhase::Delivered(gate));
    assert_eq!(repo.head("main")?, sha.as_str());
    assert_eq!(
        repo.exact_ref(&work_ref(scope.run))?,
        gate.candidate.as_str()
    );
    assert_eq!(worker.apply(scope.root, action, token).await?, delivered);
    Ok(())
}

#[tokio::test]
async fn durable_pause_is_scoped_to_the_launched_run() -> Result<()> {
    let Fixture {
        _temp,
        worker,
        scope,
        launch,
        ..
    } = prepare()?;
    let _owner = worker.acquire()?;
    let view = worker.append(scope, &launch)?.into_value();
    let valid = CommandScope {
        key: OperationId::new(),
        project: scope.project,
        version: view.version,
    };
    let token = CancellationToken::new();
    let wrong = ProjectAction::RequestStop {
        scope: valid,
        run: RunId::new(),
    };
    assert!(
        worker
            .apply(scope.root, wrong, token.clone())
            .await
            .is_err()
    );
    let pause = ProjectAction::RequestStop {
        scope: valid,
        run: scope.run,
    };
    let paused = worker.apply(scope.root, pause, token).await?;
    assert_eq!(workflow(scope, &paused)?.reason(), Some(WorkHold::Stopping));
    assert!(matches!(worker.running(scope), Err(TextError::Stopped)));
    let control = crate::coordinator::Control {
        peer: None,
        scope,
        owner: std::sync::Arc::new(_owner),
        cancel: CancellationToken::new(),
        deadline: std::time::Instant::now() + std::time::Duration::from_secs(5),
    };
    worker.hold(&control, WorkHold::Stopped).await?;
    assert_eq!(
        workflow(scope, &worker.read(scope)?)?.reason(),
        Some(WorkHold::Stopped)
    );
    Ok(())
}

#[tokio::test]
async fn restart_observes_attributed_delivery_without_republishing() -> Result<()> {
    if !forgecrade_runtime::probe_check_support().await {
        assert!(
            std::env::var_os("FORGECRADE_REQUIRE_TEXT_SANDBOX").is_none(),
            "a qualified Text sandbox is required for this test run"
        );
        eprintln!("Text sandbox unavailable; skipped restart fixture after QA");
        return Ok(());
    }

    let Fixture {
        _temp,
        worker,
        source,
        scope,
        sha,
        launch,
    } = prepare()?;
    let token = CancellationToken::new();
    let gated = worker.apply(scope.root, launch, token).await?;
    let ApprovalPhase::Gate(gate) = phase(scope, &gated)? else {
        return Err(TextError::State);
    };
    let decision = ProjectAction::Decide {
        scope: CommandScope {
            key: OperationId::new(),
            project: scope.project,
            version: gated.version,
        },
        run: scope.run,
        gate,
        choice: Choice::Approve,
    };
    let marker = worker
        .workspace()?
        .join(scope.run.as_str())
        .join("repo/.git/forgecrade-owner-v1");
    let original_marker = std::fs::read(&marker)?;
    std::fs::remove_file(&marker)?;
    let historical = worker
        .reconcile(scope.root, scope.project, scope.run)
        .await?;
    assert_eq!(historical, gated);
    let review = worker
        .candidate_review(scope.root, scope.project, scope.run)
        .await?
        .ok_or(TextError::State)?;
    assert!(!review.can_publish);
    assert!(!review.diff.is_empty());
    assert!(matches!(
        worker.preflight(scope, &decision),
        Err(TextError::Unavailable)
    ));
    assert!(!marker.exists());
    std::fs::write(&marker, original_marker)?;
    let approved = worker.append(scope, &decision)?.into_value();
    // Simulate process loss after the private Git effect and before Finish is recorded.
    let work = worker.verify_candidate(scope, &approved)?;
    work.publish(scope.run(&approved)?, gate, || {
        worker.read(scope).is_ok_and(|view| {
            phase(scope, &view).is_ok_and(|phase| phase == ApprovalPhase::Approved(gate))
        })
    })?;
    drop(work);
    std::fs::remove_file(&marker)?;

    let reopened = TextWorkflow::new(worker.database, worker.state);
    let observed = reopened
        .reconcile(scope.root, scope.project, scope.run)
        .await?;
    assert_eq!(phase(scope, &observed)?, ApprovalPhase::Delivered(gate));
    let again = reopened
        .reconcile(scope.root, scope.project, scope.run)
        .await?;
    assert_eq!(again, observed);
    let repo = forgecrade_git::Repository::inspect(&source)?;
    assert_eq!(repo.head("main")?, sha.as_str());
    assert_eq!(
        repo.exact_ref(&work_ref(scope.run))?,
        gate.candidate.as_str()
    );
    Ok(())
}

#[tokio::test]
async fn catalog_qualification_requires_frozen_library_on_recovery() -> Result<()> {
    if !forgecrade_runtime::probe_check_support().await {
        assert!(
            std::env::var_os("FORGECRADE_REQUIRE_TEXT_SANDBOX").is_none(),
            "a qualified Text sandbox is required for Catalog QA"
        );
        eprintln!("Text sandbox unavailable; skipped Catalog fixture after QA");
        return Ok(());
    }

    let Fixture {
        _temp,
        worker,
        source,
        scope,
        sha,
        launch,
    } = prepare_fixture(true)?;
    let checkout_file = source.join("index.mjs");
    let index_file = source.join(".git/index");
    fs::write(&checkout_file, b"// untouched synthetic draft\n")?;
    let initial_index = fs::read(&index_file)?;
    let token = CancellationToken::new();
    let gated = worker
        .apply(scope.root, launch, token)
        .await
        .inspect_err(|error| eprintln!("Catalog launch: {error}"))?;
    let ApprovalPhase::Gate(gate) = phase(scope, &gated)? else {
        return Err(TextError::State);
    };
    assert_eq!(workflow(scope, &gated)?.attempts.len(), 5);
    let decision = ProjectAction::Decide {
        scope: CommandScope {
            key: OperationId::new(),
            project: scope.project,
            version: gated.version,
        },
        run: scope.run,
        gate,
        choice: Choice::Approve,
    };
    let approved = worker.append(scope, &decision)?.into_value();
    let work = worker
        .verify_candidate(scope, &approved)
        .inspect_err(|error| eprintln!("Catalog gate verification: {error}"))?;
    work.publish(scope.run(&approved)?, gate, || {
        worker.read(scope).is_ok_and(|view| {
            phase(scope, &view).is_ok_and(|phase| phase == ApprovalPhase::Approved(gate))
        })
    })
    .inspect_err(|error| eprintln!("Catalog publication: {error}"))?;
    drop(work);

    let repo = forgecrade_git::Repository::inspect(&source)?;
    let reopened = TextWorkflow::new(worker.database, worker.state).with_catalog(&repo)?;
    // The pinned blob is the first inventory in the disposable fixture.
    let missing = source.join(".git/objects/33/5879795617cd00981faff8f9af56485a13faf4");
    let held = _temp.path().join("held-library-object");
    fs::rename(&missing, &held)?;
    assert!(repo.verify_catalog(gate.candidate.as_str()).is_err());
    let uncertain = reopened
        .reconcile(scope.root, scope.project, scope.run)
        .await?;
    assert_eq!(
        phase(scope, &uncertain)?,
        ApprovalPhase::DeliveryUncertain(gate)
    );

    fs::rename(&held, &missing)?;
    let restored = reopened
        .reconcile(scope.root, scope.project, scope.run)
        .await?;
    assert_eq!(phase(scope, &restored)?, ApprovalPhase::Delivered(gate));
    let observed = reopened
        .reconcile(scope.root, scope.project, scope.run)
        .await?;
    assert_eq!(restored, observed);
    repo.confirm_catalog(
        scope.run.as_str().parse().map_err(|_| TextError::State)?,
        gate.id.as_str().parse().map_err(|_| TextError::State)?,
        gate.candidate.as_str(),
    )?;
    assert_eq!(repo.head("main")?, sha.as_str());
    assert_eq!(fs::read(checkout_file)?, b"// untouched synthetic draft\n");
    assert_eq!(fs::read(index_file)?, initial_index);
    Ok(())
}

#[cfg(unix)]
#[test]
fn catalog_import_refuses_a_missing_base_object_before_writing_the_private_ref() -> Result<()> {
    use forgecrade_git::{Attribution, CheckoutSnapshot, Delivery, Edit, Repository};
    use sha2::{Digest as _, Sha256};

    let Fixture {
        _temp,
        source,
        scope,
        ..
    } = prepare_fixture(true)?;
    let source_repo = Repository::inspect(&source)?;
    let working = IsolatedRepository::create(&_temp.path().canonicalize()?.join("private"))?;
    working.reproduce_catalog(&source_repo)?;
    let attempt = uuid::Uuid::new_v4();
    let base = forgecrade_git::CATALOG_BASE;
    let checkout = working.checkout(attempt, base)?;
    let original = source_repo.read_catalog(base)?;
    let digest = forgecrade_domain::Digest::from_bytes(Sha256::digest(original.module()).into());
    let candidate = working.record(
        &checkout,
        "test: change one permitted file",
        &[Edit {
            path: "index.mjs",
            before: digest.as_str(),
            text: "export function format(value) { return value.trim().toUpperCase() }\n",
        }],
    )?;
    let paths = working.catalog_snapshot_paths(attempt, base, &candidate.sha)?;
    let expiry = now()? + APPROVAL_LIFETIME_MS;
    let request = Delivery::new(
        "main",
        base,
        &candidate.sha,
        Attribution::Text {
            run: scope.run.as_str().parse().map_err(|_| TextError::State)?,
            gate: uuid::Uuid::new_v4(),
        },
        expiry,
        CheckoutSnapshot::capture_catalog(&paths)?,
    )?;

    let missing = source.join(".git/objects/33/5879795617cd00981faff8f9af56485a13faf4");
    let held = _temp.path().join("held-library-object");
    fs::rename(missing, held)?;
    assert!(
        working
            .publish_catalog(&source_repo, &request, || expiry - 1)
            .is_err()
    );
    assert!(source_repo.exact_ref(&work_ref(scope.run)).is_err());
    assert_eq!(source_repo.head("main")?, base);
    working.verify_evidence(&candidate)?;
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn orphan_stop_waits_for_inherited_lease_and_reconciles_once() -> Result<()> {
    let Fixture {
        _temp,
        worker,
        scope,
        launch,
        ..
    } = prepare()?;
    let owner = worker.acquire()?;
    let view = worker.append(scope, &launch)?.into_value();
    let stop = ProjectAction::RequestStop {
        scope: CommandScope {
            key: OperationId::new(),
            project: scope.project,
            version: view.version,
        },
        run: scope.run,
    };
    let pending = worker
        .apply(scope.root, stop, CancellationToken::new())
        .await?;
    let mut child = tokio::process::Command::new("/usr/bin/sleep")
        .arg("30")
        .env_clear()
        .kill_on_drop(true)
        .stdin(owner.try_clone()?)
        .spawn()?;
    drop(owner);
    let reopened = TextWorkflow::new(worker.database, worker.state);
    assert_eq!(
        reopened
            .reconcile(scope.root, scope.project, scope.run)
            .await?,
        pending
    );
    child.kill().await?;
    let done = reopened
        .reconcile(scope.root, scope.project, scope.run)
        .await?;
    assert_eq!(workflow(scope, &done)?.reason(), Some(WorkHold::Stopped));
    assert_eq!(done.version, pending.version + 1);
    let again = TextWorkflow::new(reopened.database, reopened.state);
    assert_eq!(
        again
            .reconcile(scope.root, scope.project, scope.run)
            .await?,
        done
    );
    Ok(())
}

async fn historical_gate_is_inert(
    source: &TextWorkflow,
    history: &TextWorkflow,
    scope: Scope,
    initial: &ProjectView,
    flow: &Workflow,
    gate: WorkGate,
) -> Result<()> {
    // Reuse the valid timing, graph and QA results of the local run in an
    // independent synthetic T3 journal with one distinct turn per agent.
    for event in Store::open(&source.database)?.project_events(scope.root, scope.project)? {
        if event.version <= initial.version {
            continue;
        }
        let mut action = event.data;
        match &mut action {
            ProjectAction::Launch { mode, .. } => *mode = WorkMode::T3,
            ProjectAction::Step {
                step: WorkStep::Finish { outcome },
                ..
            } => {
                let attempt = flow
                    .attempts
                    .iter()
                    .find(|a| a.id == outcome.id)
                    .ok_or(TextError::State)?;
                if attempt.task != WorkTask::Qa {
                    outcome.turn = Some(forgecrade_domain::PlanTurn {
                        project_id: "synthetic".into(),
                        thread_id: format!("thread-{}", event.version),
                        run_id: format!("run-{}", event.version),
                        worktree: format!("tree-{}", event.version),
                        input_sha: attempt.input,
                        started_at: attempt.started_at,
                        completed_at: event.at,
                    });
                }
            }
            _ => {}
        }
        history.append_at(scope, &action, event.at)?;
    }
    let before = history.read(scope)?;
    assert_eq!(phase(scope, &before)?, ApprovalPhase::Gate(gate));
    let events = Store::open(&history.database)?.project_events(scope.root, scope.project)?;
    for choice in [Choice::Approve, Choice::Reject] {
        let decision = ProjectAction::Decide {
            scope: CommandScope {
                key: OperationId::new(),
                project: scope.project,
                version: before.version,
            },
            run: scope.run,
            gate,
            choice,
        };
        assert!(matches!(
            history
                .apply(scope.root, decision, CancellationToken::new())
                .await,
            Err(TextError::Unavailable)
        ));
        assert_eq!(
            history
                .reconcile(scope.root, scope.project, scope.run)
                .await?,
            before
        );
    }
    assert_eq!(
        Store::open(&history.database)?.project_events(scope.root, scope.project)?,
        events
    );
    Ok(())
}

#[test]
fn accepted_stop_fences_install_commit_and_attempt_ref() -> Result<()> {
    use forgecrade_domain::{AttemptId, WorkAttempt, ready_tasks};

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    // One edit: install, temp index, read-tree, blob, index, tree, commit, ref.
    for boundary in [1, 7, 8] {
        let Fixture {
            _temp,
            worker,
            scope,
            launch,
            source,
            sha,
        } = prepare()?;
        let _owner = worker.acquire()?;
        let view = worker.append(scope, &launch)?.into_value();
        let run = scope.run(&view)?;
        let area = WorkRepository::create(
            &worker.workspace()?,
            forgecrade_git::Repository::inspect(&source)?,
            run,
            crate::git::Profile::Flat,
        )?;
        let job = ready_tasks(run)?.into_iter().next().unwrap();
        let attempt = WorkAttempt {
            id: AttemptId::new(),
            task: job.task,
            number: job.number,
            input: sha,
            parents: job.parents,
        };
        let reserved = worker.append_step(
            scope,
            WorkStep::Reserve {
                attempt: attempt.clone(),
            },
        )?;
        let token = CancellationToken::new();
        let deadline = Instant::now() + Duration::from_secs(30);
        let permit = || worker.admit_write(scope, &token, deadline);
        let tree = area.checkout(&attempt, &permit)?;
        let name = if attempt.task == WorkTask::Examples {
            "index.test.mjs"
        } else {
            "index.mjs"
        };
        let original = fs::read(tree.path().join(name))?;
        let count = std::cell::Cell::new(0);
        let guard = || {
            count.set(count.get() + 1);
            if count.get() == boundary {
                let stop = ProjectAction::RequestStop {
                    scope: CommandScope {
                        key: OperationId::new(),
                        project: scope.project,
                        version: reserved.version,
                    },
                    run: scope.run,
                };
                let stopped = runtime
                    .block_on(worker.apply(scope.root, stop, token.clone()))
                    .unwrap();
                assert_eq!(
                    workflow(scope, &stopped).unwrap().reason(),
                    Some(WorkHold::Stopping)
                );
            }
            permit()
        };
        let result = area.record(
            &tree,
            &attempt,
            &original,
            "// synthetic test edit\n",
            &guard,
        );
        assert!(result.is_err());
        assert_eq!(count.get(), boundary);
        assert_eq!(fs::read(tree.path().join(name))? == original, boundary == 1);
        assert!(
            forgecrade_git::read_archive_ref(
                area.owned()?.repository(),
                &format!("refs/forgecrade/attempts/{}", attempt.id)
            )?
            .is_none()
        );
        assert!(permit().is_err());
    }
    Ok(())
}
