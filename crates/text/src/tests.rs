use std::path::PathBuf;

use forgecrade_domain::{
    CommandScope, IntakeRequest, OperationId, PlanSource, Priority, Profile, Sha, TextOperation,
    TextSelection, WorkFile, WorkTask, WorkVerdict, propose_work, work_ref,
};
use forgecrade_git::IsolatedRepository;
use tempfile::TempDir;

use super::*;

struct Fixture {
    _temp: TempDir,
    worker: TextWorkflow,
    source: PathBuf,
    scope: Scope,
    sha: Sha,
    launch: ProjectAction,
}

fn prepare() -> Result<Fixture> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let projects = root.join("projects with spaces Ω");
    let state = root.join("state");
    fs::create_dir(&projects)?;
    fs::create_dir(&state)?;
    let source = projects.join("Text");
    let git = IsolatedRepository::create(&source)?;
    let sha: Sha = git
        .seed(
            &[
                (
                    "index.mjs",
                    b"export function format(value) { return value }\n",
                ),
                ("index.test.mjs", b"// Add regression tests here.\n"),
            ],
            "test: seed a synthetic Text fixture",
        )?
        .parse()?;
    let database = state.join("forgecrade.sqlite");
    let worker = TextWorkflow::new(database.clone(), state);
    let mut store = Store::open(&database)?;
    let repo = git.repository();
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
    let selection = TextSelection {
        operations: vec![TextOperation::Spaces, TextOperation::Upper],
        files: vec![WorkFile::Index, WorkFile::IndexTest],
        input: " a  b ".to_owned(),
        expected: "A B".to_owned(),
    };
    let request = scope.run(&view)?;
    assert_eq!(
        inspect_source(repo, request, &selection)?,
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
    let wrong = ProjectAction::Pause {
        scope: valid,
        run: RunId::new(),
    };
    assert!(
        worker
            .apply(scope.root, wrong, token.clone())
            .await
            .is_err()
    );
    let pause = ProjectAction::Pause {
        scope: valid,
        run: scope.run,
    };
    let paused = worker.apply(scope.root, pause, token).await?;
    assert_eq!(workflow(scope, &paused)?.reason(), Some(WorkHold::Stopped));
    assert!(matches!(worker.running(scope), Err(TextError::Stopped)));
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
    let approved = worker.append(scope, &decision)?.into_value();
    // Simulate process loss after the private Git effect and before Finish is recorded.
    let work = worker.verify_candidate(scope, &approved)?;
    work.publish(scope.run(&approved)?, gate, || {
        worker.read(scope).is_ok_and(|view| {
            phase(scope, &view).is_ok_and(|phase| phase == ApprovalPhase::Approved(gate))
        })
    })?;
    drop(work);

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
