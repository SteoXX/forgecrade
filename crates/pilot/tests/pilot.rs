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
    let wrong = "1".repeat(40).parse().unwrap();
    assert!(reopened.decide(wrong, Choice::Approve).await.is_err());
    let result = reopened
        .decide(gate.candidate, Choice::Reject)
        .await
        .unwrap();
    assert_eq!(result.selected.unwrap().runs.len(), 1);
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
