#![cfg(target_os = "linux")]

use std::fs;

use forgecrade_application::{Choice, Command, Profile};
use forgecrade_pilot::{BASE, Pilot, Status, scale};
use tempfile::tempdir;

#[test]
fn fresh_pilot_is_exclusive_bound_and_auditable() {
    let area = tempdir().unwrap();
    let root = area.path().canonicalize().unwrap().join("pilot");
    let descriptor = Pilot::initialize(&root).unwrap();
    assert_eq!(descriptor.base, BASE);
    assert!(Pilot::initialize(&root).is_err());
    let audit = Pilot::audit(&root).unwrap();
    assert_eq!(audit.remaining, 8);
    assert!(audit.runs.is_empty());
    assert!(!audit.limits.provider_enabled);
    assert_eq!(audit.limits.active_plans, 1);
    fs::write(root.join("pilot.id"), "invalid").unwrap();
    assert!(Pilot::audit(&root).is_err());
}

#[tokio::test]
#[ignore = "requires a host with qualified Bubblewrap and Node project-test runtime"]
async fn pilot_persists_gate_across_reopen_and_exports_only_redacted_audit() {
    assert!(
        forgecrade_runtime::probe_check_support().await,
        "isolated pilot runtime unavailable"
    );
    let area = tempdir().unwrap();
    let root = area.path().canonicalize().unwrap().join("pilot");
    Pilot::initialize(&root).unwrap();
    let view = {
        let pilot = Pilot::open(root.clone()).await.unwrap();
        assert!(Pilot::open(root.clone()).await.is_err());
        let snapshot = pilot.run_trial().await.unwrap();
        let view = snapshot.selected.unwrap();
        let denied = pilot
            .execute_for(&view, Command::Configure(Profile::Build))
            .await;
        assert!(denied.is_err());
        view
    };
    let gate = view.runs[0].workflow.as_ref().unwrap().gate().unwrap();
    let mut intermediate = view.clone();
    let flow = intermediate.runs[0].workflow.as_mut().unwrap();
    let launched = flow.launch_version;
    flow.phase = forgecrade_application::ApprovalPhase::Running;
    let pause = Command::Pause(view.runs[0].id);
    assert!(Pilot::accepts_revision(&intermediate, launched, &pause));
    assert!(!Pilot::accepts_revision(
        &intermediate,
        launched - 1,
        &pause
    ));
    assert!(!Pilot::accepts_revision(&view, launched, &pause));
    assert!(!Pilot::accepts_revision(
        &intermediate,
        launched,
        &Command::Pause(forgecrade_application::RunId::new())
    ));
    let audit = Pilot::audit(&root).unwrap();
    assert_eq!(audit.remaining, 7);
    assert_eq!(audit.runs[0].candidate, Some(gate.candidate));
    assert_eq!(
        audit.runs[0].status,
        Status::Workflow(forgecrade_application::WorkflowStatus::Gate)
    );
    assert_eq!(audit.runs[0].planner_reservations, 1);
    assert!(audit.runs[0].decision.is_none());
    let json = serde_json::to_string(&audit).unwrap();
    assert!(!json.contains("maiuscolo"));
    assert!(!json.contains(root.to_str().unwrap()));
    assert!(!json.contains("context"));
    let reopened = Pilot::open(root.clone()).await.unwrap();
    let same = reopened.run_trial().await.unwrap().selected.unwrap();
    assert_eq!(view.id, same.id);
    assert_eq!(view.version, same.version);
    assert_eq!(same.runs[0].workflow.as_ref().unwrap().gate(), Some(gate));
    let diff = reopened
        .candidate_diff(same.id, same.runs[0].id)
        .await
        .unwrap()
        .unwrap();
    assert!(diff.contains("index.mjs") && diff.contains("index.test.mjs"));
    let wrong = "1".repeat(40).parse().unwrap();
    assert!(reopened.decide(wrong, Choice::Approve).await.is_err());
    let result = reopened
        .decide(gate.candidate, Choice::Reject)
        .await
        .unwrap();
    assert_eq!(result.selected.unwrap().runs.len(), 1);
    assert!(
        reopened
            .candidate_diff(same.id, same.runs[0].id)
            .await
            .unwrap()
            .is_none()
    );
    let rejected = Pilot::audit(&root).unwrap();
    assert_eq!(rejected.runs[0].decision, Some(Choice::Reject));
    assert!(rejected.runs[0].recorded_ref.is_none());
}

#[tokio::test]
async fn catalog_inventory_authenticates_the_sole_legacy_baseline() {
    let report = scale().await.unwrap();
    assert_eq!(
        report.base.as_str(),
        "067043b33c85fa9af8893f79bed14a6899802221"
    );
    assert_eq!(report.tracked_files, 1029);
    assert_eq!(report.inventory_rows, 32768);
    assert_eq!(report.reachable_objects, 1032);
}

#[tokio::test]
#[ignore = "requires a host with qualified Bubblewrap and Node project-test runtime"]
async fn approval_writes_only_the_exact_private_ref_and_preserves_a_dirty_original() {
    assert!(
        forgecrade_runtime::probe_check_support().await,
        "isolated pilot runtime unavailable"
    );
    let area = tempdir().unwrap();
    let root = area.path().canonicalize().unwrap().join("pilot");
    Pilot::initialize(&root).unwrap();
    let source = root.join("projects/Pilot");
    let dirty = b"// synthetic local draft\n";
    fs::write(source.join("index.mjs"), dirty).unwrap();
    fs::write(source.join("notes.txt"), "synthetic note").unwrap();
    let index = fs::read(source.join(".git/index")).unwrap();
    let pilot = Pilot::open(root.clone()).await.unwrap();
    let approval = pilot.run_trial().await.unwrap().selected.unwrap();
    let run = &approval.runs[0];
    let gate = run.workflow.as_ref().unwrap().gate().unwrap();
    let delivered = pilot.decide(gate.candidate, Choice::Approve).await.unwrap();
    assert_eq!(
        delivered.selected.unwrap().runs[0]
            .workflow
            .as_ref()
            .unwrap()
            .status(),
        forgecrade_application::WorkflowStatus::Delivered
    );
    let repo = forgecrade_git::Repository::inspect(&source).unwrap();
    let reference = forgecrade_application::work_ref(run.id);
    assert_eq!(repo.exact_ref(&reference).unwrap(), gate.candidate.as_str());
    assert_eq!(repo.head(forgecrade_pilot::BRANCH).unwrap(), BASE);
    assert_eq!(fs::read(source.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(source.join("index.mjs")).unwrap(), dirty);
    assert_eq!(
        fs::read_to_string(source.join("notes.txt")).unwrap(),
        "synthetic note"
    );
    assert!(pilot.decide(gate.candidate, Choice::Approve).await.is_err());
    let captured = pilot.snapshot_history().await.unwrap();
    assert_eq!(captured.repositories, 1);
    let restored = pilot.restore_history(captured.digest).await.unwrap();
    let another = pilot.restore_history(captured.digest).await.unwrap();
    assert_eq!(restored.projects, 1);
    assert_eq!(restored.repositories, 1);
    assert_eq!(restored.digest, captured.digest);
    assert_ne!(restored.folder, another.folder);
    assert_eq!(repo.exact_ref(&reference).unwrap(), gate.candidate.as_str());
    let audit = Pilot::audit(&root).unwrap();
    assert_eq!(
        audit.runs[0].recorded_ref.as_deref(),
        Some(reference.as_str())
    );
    assert_eq!(
        audit.runs[0]
            .audit
            .iter()
            .filter(|event| event.event == "delivered")
            .count(),
        1
    );
}

#[tokio::test]
async fn idle_drain_does_not_authorize_or_create_a_request()
-> Result<(), Box<dyn std::error::Error>> {
    let area = tempdir()?;
    let root = area.path().canonicalize()?.join("pilot");
    Pilot::initialize(&root)?;
    let before = Pilot::audit(&root)?;
    assert_eq!(Pilot::drain(root.clone()).await?, before);
    assert_eq!(Pilot::audit(&root)?, before);
    Ok(())
}

#[tokio::test]
#[ignore = "requires a host with qualified Bubblewrap and Node project-test runtime"]
async fn standalone_check_is_single_use_and_drain_waits_for_exclusive_owner()
-> Result<(), Box<dyn std::error::Error>> {
    use forgecrade_application::{CheckOutcome, IntakeStatus};
    use forgecrade_pilot::PilotError;
    use std::time::Duration;

    assert!(forgecrade_runtime::probe_check_support().await);
    let area = tempdir()?;
    let root = area.path().canonicalize()?.join("pilot");
    Pilot::initialize(&root)?;
    let pilot = Pilot::open(root.clone()).await?;
    let mut observer = tokio::spawn(Pilot::drain(root.clone()));
    assert!(
        tokio::time::timeout(Duration::from_millis(250), &mut observer)
            .await
            .is_err()
    );
    let before = Pilot::audit(&root)?;
    assert!(matches!(
        Pilot::open(root.clone()).await,
        Err(PilotError::Application(
            forgecrade_application::AppError::Locked
        ))
    ));
    assert_eq!(Pilot::audit(&root)?, before);
    pilot.check().await?;
    let first = Pilot::audit(&root)?;
    let [run] = first.runs.as_slice() else {
        return Err("expected one standalone check".into());
    };
    let result = run.standalone.ok_or("missing standalone result")?;
    assert_eq!(run.status, Status::Intake(IntakeStatus::Passed));
    assert_eq!(result.outcome, CheckOutcome::Passed);
    assert_eq!(result.exit, 0);
    assert_eq!(
        run.audit
            .iter()
            .map(|event| event.event)
            .collect::<Vec<_>>(),
        ["start", "authorize", "result"]
    );
    assert!(run.recorded_ref.is_none());
    pilot.check().await?;
    assert_eq!(Pilot::audit(&root)?, first);
    assert!(
        tokio::time::timeout(Duration::from_millis(250), &mut observer)
            .await
            .is_err()
    );

    drop(pilot);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), observer).await???,
        first
    );
    let pilot = Pilot::open(root.clone()).await?;
    pilot.run_trial().await?;
    let with_plan = Pilot::audit(&root)?;
    assert_eq!(with_plan.runs.len(), 2);
    assert!(with_plan.runs.contains(run));
    Ok(())
}

#[tokio::test]
async fn drain_reconciles_abandoned_authorization_without_dispatch()
-> Result<(), Box<dyn std::error::Error>> {
    use forgecrade_application::{
        CheckOutcome, CheckProfile, CommandScope, IntakeRequest, IntakeStatus, OperationId,
        Priority, ProjectAction,
    };
    use forgecrade_git::Repository;
    use forgecrade_persistence::Store;

    let area = tempdir()?;
    let root = area.path().canonicalize()?.join("pilot");
    Pilot::initialize(&root)?;
    let source = root.join("projects/Pilot");
    let repo = Repository::inspect(&source)?;
    let project_root = repo.scope().parse()?;
    let sha = BASE.parse()?;
    {
        let mut store = Store::open(&root.join("state/forgecrade.sqlite"))?;
        let project = store
            .register_project(
                project_root,
                "Pilot",
                repo.identity().parse()?,
                OperationId::new(),
                1,
                Some(&source),
            )?
            .id;
        let scope = |version| CommandScope {
            key: OperationId::new(),
            project,
            version,
        };
        let request_scope = scope(2);
        let run = request_scope.key.into();
        let events = [
            ProjectAction::Configure {
                scope: scope(1),
                profile: Profile::Test,
            },
            ProjectAction::Start {
                scope: request_scope,
                request: IntakeRequest {
                    branch: forgecrade_pilot::BRANCH.parse()?,
                    sha,
                    profile: Profile::Test,
                    request: "Verifica la base di prova.".to_owned(),
                    criteria: "Il controllo locale termina con successo.".to_owned(),
                    question: String::new(),
                    priority: Priority::Normal,
                    seconds: 15,
                },
            },
            ProjectAction::Authorize {
                scope: scope(3),
                run,
                sha,
                profile: CheckProfile::Test,
            },
        ];
        for (i, event) in (2..).zip(events) {
            assert!(store.append_project_event(project_root, &event, i)?.added());
        }
    }

    assert_eq!(
        Pilot::audit(&root)?.runs[0].status,
        Status::Intake(IntakeStatus::Checking)
    );
    let drained = Pilot::drain(root.clone()).await?;
    let [run] = drained.runs.as_slice() else {
        return Err("expected one recovered authorization".into());
    };
    let result = run.standalone.ok_or("missing interrupted result")?;
    assert_eq!(result.outcome, CheckOutcome::Interrupted);
    assert_eq!(result.exit, -1);
    assert_eq!(
        run.audit
            .iter()
            .map(|event| event.event)
            .collect::<Vec<_>>(),
        ["start", "authorize", "result"]
    );
    assert_eq!(Pilot::drain(root).await?, drained);
    Ok(())
}

#[tokio::test]
async fn pilot_window_retains_rendered_operation_key_across_restart() {
    use forgecrade_application::{CommandScope, OperationId};
    let area = tempdir().unwrap();
    let root = area.path().canonicalize().unwrap().join("pilot");
    Pilot::initialize(&root).unwrap();
    let pilot = Pilot::open(root.clone()).await.unwrap();
    let view = pilot
        .execute(Command::Register(root.join("projects/Pilot")))
        .await
        .unwrap()
        .selected
        .unwrap();
    let scope = CommandScope {
        key: OperationId::new(),
        project: view.id,
        version: view.version,
    };
    pilot
        .execute_window(&view, scope, Command::Configure(Profile::Test))
        .await
        .unwrap();
    drop(pilot);
    let reopened = Pilot::open(root).await.unwrap();
    let snapshot = reopened.execute(Command::Refresh).await.unwrap();
    assert_eq!(snapshot.pending, [scope]);
    let recovered = reopened.recover_window(snapshot.pending[0]).await.unwrap();
    assert_eq!(recovered.selected.unwrap().version, view.version + 1);
    reopened.acknowledge_window(scope).await.unwrap();
    let replay = reopened
        .execute_window(&view, scope, Command::Configure(Profile::Test))
        .await
        .unwrap();
    assert!(replay.pending.is_empty());
    let current = replay.selected.unwrap();
    assert_eq!(current.version, view.version + 1);
    let next = CommandScope {
        key: OperationId::new(),
        version: current.version,
        project: current.id,
    };
    reopened
        .execute_window(&current, next, Command::Reset)
        .await
        .unwrap();
    let replay = reopened
        .execute_window(&view, scope, Command::Configure(Profile::Test))
        .await
        .unwrap();
    assert_eq!(replay.pending, [next]);
    assert_eq!(replay.selected.unwrap().version, view.version + 2);
    reopened.acknowledge_window(next).await.unwrap();
    assert!(
        reopened
            .execute(Command::Refresh)
            .await
            .unwrap()
            .pending
            .is_empty()
    );
}
