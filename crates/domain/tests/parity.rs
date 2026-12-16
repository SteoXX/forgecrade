use forgecrade_domain::{
    AttemptId, Branch, CheckOutcome, CheckResult, CommandScope, Digest, IntakeRequest, OperationId,
    PlanningVersion, Priority, Profile, ProjectAction, ProjectEvent, ProjectId,
    ProjectRegistration, Reservation, RunId, SuggestionFiles, TextOperation, WorkMode,
    format_example, planner_context, planner_input, project_state, ready_tasks,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest as HashDigest, Sha256};

const HISTORIES: &str = include_str!("fixtures/project-histories.ndjson");
const REJECTIONS: &str = include_str!("fixtures/project-rejections.ndjson");
const FORMATTING: &str = include_str!("fixtures/text-formatting.ndjson");
const PLANNER_INPUTS: &str = include_str!("fixtures/planner-inputs.ndjson");

#[derive(Deserialize)]
struct Header {
    baseline: String,
    entry: FixtureEntry,
}

#[derive(Deserialize)]
struct FixtureEntry {
    id: ProjectId,
    name: String,
    at: u64,
    root: Digest,
    identity: Digest,
}

#[derive(Deserialize)]
struct History {
    name: String,
    events: Vec<ProjectEvent>,
    hashes: Vec<Digest>,
    schedules: Vec<Schedule>,
}

#[derive(Deserialize)]
struct Schedule {
    prefix: usize,
    jobs: Value,
}

fn corpus() -> (ProjectRegistration, impl Iterator<Item = History>) {
    let mut lines = HISTORIES.lines();
    let Some(baseline) = lines.next() else {
        panic!("baseline header missing")
    };
    let header: Header = serde_json::from_str(baseline)
        .unwrap_or_else(|error| panic!("invalid baseline header: {error}"));
    assert_eq!(header.baseline, "204c451cc65299db1721692c6fab1f063d06cfd9");
    (
        ProjectRegistration {
            id: header.entry.id,
            name: header.entry.name,
            at: header.entry.at,
            root: Some(header.entry.root),
            identity: Some(header.entry.identity),
        },
        lines.map(|line| {
            serde_json::from_str(line)
                .unwrap_or_else(|error| panic!("history could not decode: {error}: {line}"))
        }),
    )
}

#[test]
fn project_history_and_candidate_dispatch_match_legacy() {
    let (entry, histories) = corpus();
    let (mut prefixes, mut schedules) = (0, 0);
    for h in histories {
        assert_eq!(h.hashes.len(), h.events.len() + 1);
        for (prefix, expected) in h.hashes.iter().enumerate() {
            let state = project_state(&entry, &h.events[..prefix])
                .unwrap_or_else(|error| panic!("{} event {prefix}: {error}", h.name));
            let mut projected = serde_json::to_value(&state).unwrap();
            projected.sort_all_objects();
            let bytes = serde_json::to_vec(&projected).unwrap();
            let digest = Digest::from_bytes(Sha256::digest(bytes).into());
            assert_eq!(digest, *expected, "{} event {prefix}: {projected}", h.name);
            prefixes += 1;
            if let Some(schedule) = h.schedules.iter().find(|s| s.prefix == prefix) {
                let jobs: Vec<_> = ready_tasks(&state.runs[0]).unwrap().into_iter()
                    .map(|job| json!({"task": job.task, "number": job.number, "parents": job.parents}))
                    .collect();
                assert_eq!(json!(jobs), schedule.jobs, "{} event {prefix}", h.name);
                schedules += 1;
            }
        }
    }
    assert_eq!((prefixes, schedules), (79, 40));
}

#[derive(Deserialize)]
struct Rejection {
    label: String,
    history: String,
    prefix: usize,
    event: Value,
    status: String,
}

#[test]
fn malformed_or_unauthorized_history_is_rejected() {
    let (entry, histories) = corpus();
    let histories: Vec<_> = histories.collect();
    let mut checked = 0;
    for line in REJECTIONS.lines() {
        let case: Rejection = serde_json::from_str(line).unwrap();
        let base = histories.iter().find(|h| h.name == case.history).unwrap();
        let mut events = base.events[..case.prefix].to_vec();
        // Validate the reject outcome across decoding and replay. Bounded integers
        // may pass JSON decoding and fail the domain contract within replay.
        match serde_json::from_value(case.event) {
            Ok(event) => {
                events.push(event);
                assert!(
                    project_state(&entry, &events).is_err(),
                    "{} ({})",
                    case.label,
                    case.status
                );
            }
            Err(error) => assert_eq!(case.status, "wire", "{}: {error}", case.label),
        }
        checked += 1;
    }
    assert_eq!(checked, 43);
}

#[derive(Deserialize)]
struct Formatting {
    operations: Vec<TextOperation>,
    input: String,
    expected: String,
}

#[test]
fn text_transformations_preserve_ecmascript_whitespace_and_unicode() {
    let mut checked = 0;
    for line in FORMATTING.lines() {
        let case: Formatting = serde_json::from_str(line).unwrap();
        assert_eq!(
            format_example(&case.operations, &case.input),
            case.expected,
            "{line}"
        );
        checked += 1;
    }
    assert_eq!(checked, 48);
}

fn operation(suffix: &str) -> OperationId {
    format!("00000000-0000-4000-8000-{suffix:0>12}")
        .parse()
        .unwrap_or_else(|error| panic!("invalid operation fixture: {error}"))
}

fn run_events(entry: &ProjectRegistration, mut request: IntakeRequest) -> Vec<ProjectEvent> {
    let event = |version, data| ProjectEvent {
        version,
        at: version,
        data,
    };
    request.profile = Profile::Test;
    vec![
        event(
            2,
            ProjectAction::Configure {
                scope: CommandScope {
                    key: operation("3"),
                    project: entry.id,
                    version: 1,
                },
                profile: Profile::Test,
            },
        ),
        event(
            3,
            ProjectAction::Start {
                scope: CommandScope {
                    key: operation("4"),
                    project: entry.id,
                    version: 2,
                },
                request,
            },
        ),
    ]
}

#[derive(Deserialize)]
struct PlannerCase {
    version: PlanningVersion,
    request: String,
    criteria: String,
    expected: Value,
}

#[test]
fn planner_grammar_and_clarifications_match_legacy() {
    let (entry, _) = corpus();
    let mut checked = 0;
    for line in PLANNER_INPUTS.lines() {
        let case: PlannerCase = serde_json::from_str(line).unwrap();
        let sha = "a".repeat(40).parse().unwrap();
        let mut events = run_events(
            &entry,
            IntakeRequest {
                branch: "main".parse().unwrap(),
                sha,
                profile: Profile::Test,
                request: case.request,
                criteria: case.criteria,
                question: String::new(),
                priority: Priority::Normal,
                seconds: 5,
            },
        );
        let state = project_state(&entry, &events).unwrap();
        let run = &state.runs[0];
        let mut action = ProjectAction::Suggest {
            scope: CommandScope {
                key: operation("5"),
                project: entry.id,
                version: 3,
            },
            run: run.id,
            sha,
            files: SuggestionFiles,
            mode: WorkMode::Local,
            reservation: None,
        };
        let context = planner_context(&entry, run, &action, case.version).unwrap();
        let ProjectAction::Suggest { reservation, .. } = &mut action else {
            unreachable!()
        };
        let id = "00000000-0000-4000-8000-000000000006"
            .parse::<AttemptId>()
            .unwrap();
        *reservation = Some(Reservation::new(id, 17, context, case.version));
        events.push(ProjectEvent {
            version: 4,
            at: 4,
            data: action,
        });
        let state = project_state(&entry, &events).unwrap();
        let actual = match planner_input(&state.runs[0]) {
            Ok(input) => json!({"text": input.text, "selection": input.selection}),
            Err(issue) => json!({"issue": issue}),
        };
        assert_eq!(actual, case.expected, "{line}");
        checked += 1;
    }
    assert_eq!(checked, 368);
}

#[test]
fn canonical_peer_reply_refuses_duplicate_extra_and_noncanonical_keys() {
    use forgecrade_domain::{SuggestionOutput, parse_suggestion};
    for reply in [
        r#"{"ops":["trim"],"files":"index","files":"index"}"#,
        r#"{"ops":["trim"],"files":"index","extra":true}"#,
        r#"{"files":"index","ops":["trim"]}"#,
        r#"{"ops":["trim","lower","upper"],"files":"index"}"#,
        r#"{"ops":["tri\u006d"],"files":"index"}"#,
        r#"{"ops":[],"files":"index"}"#,
        r#"{"issue":"mismatch"}"#,
    ] {
        assert!(parse_suggestion(reply).is_err(), "{reply}");
    }
    assert!(matches!(
        parse_suggestion(" { \"ops\": [ \"trim\" ],\n \"files\": \"index\" } ").unwrap(),
        SuggestionOutput::Suggestion(_)
    ));
    assert!(matches!(
        parse_suggestion(r#"{"issue":"unclear"}"#).unwrap(),
        SuggestionOutput::Unclear { .. }
    ));
}

#[test]
fn branch_and_identifiers_keep_legacy_validation_and_spelling() {
    assert!("test branch".parse::<Branch>().is_err());
    assert!("test\u{feff}branch".parse::<Branch>().is_err());
    assert!("test\\branch".parse::<Branch>().is_err());
    assert!("test\u{85}branch".parse::<Branch>().is_ok());
    let id = "00000000-0000-4000-A000-0000000000AB";
    assert_eq!(id.parse::<ProjectId>().unwrap().as_str(), id);
    for invalid in [
        "00000000-0000-9000-A000-0000000000AB",
        "00000000-0000-4000-C000-0000000000AB",
        "0000000000004000A0000000000000AB",
        "urn:uuid:00000000-0000-4000-A000-0000000000AB",
    ] {
        assert!(invalid.parse::<ProjectId>().is_err(), "{invalid}");
    }
}

#[test]
fn projected_check_state_requires_exact_reservation_for_all_clock_values() {
    use proptest::{prelude::*, test_runner::RngSeed};
    let (entry, _) = corpus();
    let id: RunId = operation("4").into();
    let authorize = operation("5");
    let sha = "c".repeat(40).parse().unwrap();
    let mut events = run_events(
        &entry,
        IntakeRequest {
            branch: "main".parse().unwrap(),
            sha,
            profile: Profile::Test,
            request: "Fixture check".into(),
            criteria: "Tests pass".into(),
            question: String::new(),
            priority: Priority::Normal,
            seconds: 5,
        },
    );
    events.push(ProjectEvent {
        version: 4,
        at: 12,
        data: ProjectAction::Authorize {
            scope: CommandScope {
                key: authorize,
                project: entry.id,
                version: 3,
            },
            run: id,
            sha,
            profile: forgecrade_domain::CheckProfile::Test,
        },
    });
    let config = ProptestConfig {
        cases: 128,
        rng_seed: RngSeed::Fixed(0x464f524745),
        ..Default::default()
    };
    let mut runner = proptest::test_runner::TestRunner::new(config);
    let inputs = (0..10_000u64, 0..10_000u64, any::<bool>(), any::<bool>());
    runner
        .run(&inputs, |(at, elapsed, matching, passed)| {
            let data = ProjectAction::Result {
                project: entry.id,
                run: id,
                authorization: if matching { authorize } else { operation("6") },
                result: CheckResult {
                    exit: if passed { 0 } else { 1 },
                    duration_ms: elapsed,
                    outcome: if passed {
                        CheckOutcome::Passed
                    } else {
                        CheckOutcome::Failed
                    },
                },
            };
            let mut events = events.clone();
            events.push(ProjectEvent {
                version: 5,
                at,
                data,
            });
            prop_assert_eq!(
                project_state(&entry, &events).is_ok(),
                matching && elapsed <= 5000
            );
            Ok(())
        })
        .unwrap();
}
