use forgecrade_invoice::{PlanEvent, replay};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct Capture {
    name: String,
    events: Vec<PlanEvent>,
    plan: Value,
}

#[test]
fn legacy_synthetic_journals_match_visible_projection_and_gate_digest() {
    // Captured by running the baseline Planner against temporary repositories
    // and a fixed clock. Time, IDs and SHA remain unmodified in both streams.
    let cases: Vec<Capture> =
        serde_json::from_str(include_str!("fixtures/legacy-plans.json")).unwrap();
    assert_eq!(cases.len(), 11);
    for case in cases {
        let plan = replay(&case.events).unwrap_or_else(|error| panic!("{}: {error}", case.name));
        assert_eq!(
            serde_json::to_value(plan).unwrap(),
            case.plan,
            "{}",
            case.name
        );
    }
}

#[test]
fn refuses_a_changed_gate_digest_and_invalid_event_order() {
    let cases: Vec<Capture> =
        serde_json::from_str(include_str!("fixtures/legacy-plans.json")).unwrap();
    let mut changed = cases[0].events.clone();
    if let Some(PlanEvent::Requested { gate, .. }) = changed.last_mut() {
        gate.command_hash = "0".repeat(64);
    } else {
        panic!("fixture should reach approval");
    }
    assert!(replay(&changed).is_err());
    let mut reordered = cases[0].events.clone();
    reordered.swap(1, 2);
    assert!(replay(&reordered).is_err());
}
