#![cfg(target_os = "linux")]

use std::fs;
use std::path::Path;
use std::process::Command;

use forgecrade_invoice::{
    Choice, Control, ControlAction, Decision, Destination, Invoice, Limits, Scenario, Status,
};
use tempfile::tempdir;

fn git(root: &Path, args: &[&str]) -> std::result::Result<String, Box<dyn std::error::Error>> {
    let out = Command::new("/usr/bin/git")
        .current_dir(root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(args)
        .output()?;
    assert!(out.status.success());
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

fn fixture(root: &Path) -> Result<Invoice, forgecrade_invoice::InvoiceError> {
    Invoice::open(&root.join("state.sqlite"), &root.join("invoice"))
}

#[test]
fn approved_wave_publishes_exactly_one_private_ref_and_replays() {
    assert!(Invoice::execution_supported());
    let root = tempdir().unwrap();
    let invoice = fixture(root.path()).unwrap();
    let plan = invoice.run(Scenario::Standard, None).unwrap();
    assert_eq!(plan.status, Status::AwaitingApproval);
    assert_eq!(plan.turns, 5);
    assert_eq!(plan.reviews.len(), 5);
    let diff = invoice.diff().unwrap().unwrap();
    assert!(diff.contains("tax-2"));
    assert!(diff.contains("+22"));
    assert!(diff.contains("+122"));
    let response = Decision {
        gate: plan.gate.unwrap(),
        choice: Choice::Approve,
    };
    let other = fixture(root.path()).unwrap();
    let completed = other.decide(response.clone()).unwrap();
    assert_eq!(completed.status, Status::Integrated);
    let audit = invoice.audit().unwrap();
    assert_eq!(
        fixture(root.path()).unwrap().diff().unwrap().as_ref(),
        Some(&diff)
    );
    assert_eq!(invoice.audit().unwrap(), audit);
    let repo = root.path().join("invoice/repo");
    assert_eq!(
        git(&repo, &["show", &format!("{}:total.txt", Destination::REF)]).unwrap(),
        "122"
    );
    assert_eq!(
        git(&repo, &["rev-parse", "HEAD"]).unwrap(),
        plan.seed.base_sha.to_string()
    );
    assert_eq!(
        git(&repo, &["rev-parse", Destination::REF]).unwrap(),
        completed.integrated_sha.unwrap().to_string()
    );
    assert_eq!(invoice.decide(response).unwrap(), completed);
    assert_eq!(
        invoice
            .audit()
            .unwrap()
            .iter()
            .filter(|e| matches!(e.kind, forgecrade_invoice::EventKind::Integrated))
            .count(),
        1
    );
}

#[test]
fn conflicting_leaves_are_preserved_and_exhaustion_blocks_approval() {
    let root = tempdir().unwrap();
    let invoice = fixture(root.path()).unwrap();
    let waiting = invoice.run(Scenario::Conflict, None).unwrap();
    let decision = Decision {
        gate: waiting.gate.unwrap(),
        choice: Choice::Approve,
    };
    assert_eq!(invoice.decide(decision).unwrap().status, Status::Conflict);
    let invoice_root = root.path().join("invoice");
    assert_eq!(
        fs::read_to_string(invoice_root.join("total-1/total.txt")).unwrap(),
        "122\n"
    );
    assert_eq!(
        fs::read_to_string(invoice_root.join("summary-1/total.txt")).unwrap(),
        "200\n"
    );
    assert!(
        !invoice_root
            .join("repo/.git")
            .join(Destination::REF)
            .exists()
    );

    let other_root = tempdir().unwrap();
    let other = fixture(other_root.path()).unwrap();
    let exhausted = other.run(Scenario::Exhausted, None).unwrap();
    assert_eq!(exhausted.status, Status::Exhausted);
    assert!(exhausted.gate.is_none());
    assert!(other.diff().unwrap().unwrap().contains("tax-2"));
    assert!(
        exhausted
            .reviews
            .iter()
            .all(|review| review.task != forgecrade_invoice::Module::Total)
    );
}

#[test]
fn pause_resumes_by_explicit_control_and_turn_limits_stay_durable() {
    let root = tempdir().unwrap();
    let invoice = fixture(root.path()).unwrap();
    let ready = invoice.run(Scenario::Standard, None).unwrap();
    let pause = Control::new(ready.seed.run, ControlAction::Pause);
    assert!(invoice.control(pause).unwrap().paused);
    assert!(fixture(root.path()).unwrap().control(pause).unwrap().paused);
    let decision = Decision {
        gate: ready.gate.unwrap(),
        choice: Choice::Approve,
    };
    assert!(invoice.decide(decision).is_err());
    assert!(
        !invoice
            .control(Control::new(ready.seed.run, ControlAction::Resume))
            .unwrap()
            .paused
    );
    assert_eq!(
        invoice
            .control(Control::new(ready.seed.run, ControlAction::Cancel))
            .unwrap()
            .status,
        Status::Cancelled
    );

    let other_root = tempdir().unwrap();
    let limited = fixture(other_root.path())
        .unwrap()
        .run(
            Scenario::Standard,
            Some(Limits {
                concurrency: 1,
                turns: 2,
                duration_ms: 300_000,
            }),
        )
        .unwrap();
    assert_eq!(limited.status, Status::BudgetExhausted);
    assert_eq!(limited.turns, 2);
    assert!(limited.gate.is_none());
}

#[test]
fn changed_predecessor_and_symbolic_destination_prevent_publication() {
    let root = tempdir().unwrap();
    let invoice = fixture(root.path()).unwrap();
    let plan = invoice.run(Scenario::Standard, None).unwrap();
    let decision = Decision {
        gate: plan.gate.unwrap(),
        choice: Choice::Approve,
    };
    let invoice_root = root.path().join("invoice");
    fs::write(invoice_root.join("net-1").join("net.txt"), "101\n").unwrap();
    let persisted = invoice.decide(decision).unwrap();
    assert_eq!(persisted.status, Status::Invalidated);
    assert!(
        !invoice_root
            .join("repo/.git")
            .join(Destination::REF)
            .exists()
    );

    let second = tempdir().unwrap();
    let invoice = fixture(second.path()).unwrap();
    let plan = invoice.run(Scenario::Standard, None).unwrap();
    let repo = second.path().join("invoice/repo");
    git(
        &repo,
        &["symbolic-ref", Destination::REF, "refs/heads/main"],
    )
    .unwrap();
    assert_eq!(
        invoice
            .decide(Decision {
                gate: plan.gate.unwrap(),
                choice: Choice::Approve
            })
            .unwrap()
            .status,
        Status::Invalidated
    );
    assert_eq!(
        git(&repo, &["symbolic-ref", Destination::REF]).unwrap(),
        "refs/heads/main"
    );
}

#[test]
fn gate_controls_preserve_candidate_and_cancel_without_delivery() {
    let root = tempdir().unwrap();
    let invoice = fixture(root.path()).unwrap();
    let plan = invoice.run(Scenario::Standard, None).unwrap();
    assert_eq!(plan.status, Status::AwaitingApproval);
    let control = |action| {
        invoice
            .control(Control::new(plan.seed.run, action))
            .unwrap()
    };
    assert!(control(ControlAction::Pause).paused);
    let resumed = control(ControlAction::Resume);
    assert!(!resumed.paused);
    assert_eq!(resumed.gate, plan.gate);
    assert_eq!(control(ControlAction::Cancel).status, Status::Cancelled);
    assert!(
        git(
            &root.path().join("invoice/repo"),
            &["for-each-ref", Destination::REF]
        )
        .unwrap()
        .is_empty()
    );
    let details: Vec<_> = invoice
        .audit()
        .unwrap()
        .into_iter()
        .filter_map(|event| event.detail)
        .collect();
    assert!(details.ends_with(&["pause".into(), "resume".into(), "cancel".into()]));
}

#[test]
fn rejected_reviews_remain_readable_without_publication() {
    let dir = tempdir().unwrap();
    let engine = fixture(dir.path()).unwrap();
    let active = engine.run(Scenario::Standard, None).unwrap();
    let before = engine.diff().unwrap().unwrap();
    let rejected = engine
        .decide(Decision {
            gate: active.gate.unwrap(),
            choice: Choice::Reject,
        })
        .unwrap();
    assert_eq!(rejected.status, Status::Rejected);
    assert_eq!(rejected.reviews.len(), 5);
    let audit = engine.audit().unwrap();
    assert_eq!(fixture(dir.path()).unwrap().diff().unwrap(), Some(before));
    assert_eq!(engine.audit().unwrap(), audit);
    assert!(
        !dir.path()
            .join("invoice/repo/.git")
            .join(Destination::REF)
            .exists()
    );
}
