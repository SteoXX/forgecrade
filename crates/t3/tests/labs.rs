#[cfg(test)]
mod cases {
    use serde_json::{Value, json};

    use forgecrade_t3::{
        ProviderError,
        labs::{FixtureKind, LabsScope, LabsState},
    };

    const THREAD: &str = "mcp:00000000-0000-4000-8000-000000000001";
    const REVIEW: &str = "00000000000000000000000000000001";
    const CANCEL: &str = "00000000000000000000000000000002";

    fn wire(value: &Value) -> Vec<u8> {
        serde_json::to_vec(value).unwrap()
    }

    fn show(run: &str, status: &str, result: Option<Value>) -> Value {
        json!({
            "run": {"runId": run, "status": status, "result": result},
            "steps": [{"name": "snapshot", "status": "completed", "attempts": 1, "completedAt": 17}],
        })
    }

    fn listing(run: &str) -> Vec<u8> {
        wire(&json!([{"runId": run}]))
    }

    fn asks(run: &str) -> Vec<u8> {
        wire(&json!([{"runId": run, "name": "review"}]))
    }

    #[test]
    fn same_key_replay_and_original_thread_evidence_are_scoped() {
        let scope = LabsScope::new(FixtureKind::Review, THREAD, REVIEW).unwrap();
        assert_eq!(scope.key(), "fixture-review");
        let started = wire(&json!({"run":{"runId":REVIEW}}));
        assert!(scope.verify_start_replay(&started, &started).is_ok());
        let wrong = wire(&json!({"run":{"runId":CANCEL}}));
        assert!(matches!(
            scope.verify_start_replay(&started, &wrong),
            Err(ProviderError::Conflict)
        ));

        let pending = show(REVIEW, "waiting", None);
        let before = scope
            .observe(&listing(REVIEW), &wire(&pending), &asks(REVIEW), None)
            .unwrap();
        assert_eq!(before.state(), LabsState::Waiting);
        let after = scope
            .observe(
                &listing(REVIEW),
                &wire(&pending),
                &asks(REVIEW),
                Some(&before),
            )
            .unwrap();
        assert_eq!(before, after);
        let success = show(
            REVIEW,
            "completed",
            Some(json!({"evidence":THREAD,"approved":true})),
        );
        let completed = scope
            .observe(&listing(REVIEW), &wire(&success), b"[]", Some(&before))
            .unwrap();
        assert_eq!(completed.state(), LabsState::Completed);
    }

    #[test]
    fn another_run_duplicate_questions_and_changed_checkpoint_are_refused() {
        let scope = LabsScope::new(FixtureKind::Review, THREAD, REVIEW).unwrap();
        let pending = show(REVIEW, "waiting", None);
        let before = scope
            .observe(&listing(REVIEW), &wire(&pending), &asks(REVIEW), None)
            .unwrap();
        let mut changed = pending.clone();
        changed["steps"][0]["completedAt"] = json!(18);
        for (detail, questions) in [
            (changed, asks(REVIEW)),
            (pending.clone(), asks(CANCEL)),
            (
                pending.clone(),
                wire(&json!([{"runId":REVIEW,"name":"review"},{"runId":REVIEW,"name":"review"}])),
            ),
            (
                pending.clone(),
                wire(&json!([{"runId":REVIEW,"name":"deployment"}])),
            ),
            (show(CANCEL, "waiting", None), asks(REVIEW)),
            (
                show(
                    REVIEW,
                    "completed",
                    Some(json!({"evidence":"unbound","approved":true})),
                ),
                b"[]".to_vec(),
            ),
        ] {
            assert!(
                scope
                    .observe(&listing(REVIEW), &wire(&detail), &questions, Some(&before))
                    .is_err()
            );
        }
        let duplicate = wire(&json!([{"runId": REVIEW},{"runId":REVIEW}]));
        assert!(
            scope
                .observe(&duplicate, &wire(&pending), &asks(REVIEW), None)
                .is_err()
        );
        assert!(LabsScope::new(FixtureKind::Review, THREAD, "--input hack").is_err());
    }

    #[test]
    fn verifies_terminal_cancellation_only_for_separate_fixture() {
        let scope = LabsScope::new(FixtureKind::Cancel, THREAD, CANCEL).unwrap();
        assert_eq!(scope.key(), "fixture-cancel");
        let before = scope
            .observe(
                &listing(CANCEL),
                &wire(&show(CANCEL, "waiting", None)),
                &asks(CANCEL),
                None,
            )
            .unwrap();
        let mut projection = show(CANCEL, "cancelled", None);
        projection["steps"].as_array_mut().unwrap().push(json!({
            "name": "review", "status": "failed", "attempts": 1,
        }));
        let terminal = wire(&projection);
        assert_eq!(
            scope
                .observe(&listing(CANCEL), &terminal, b"[]", Some(&before))
                .unwrap()
                .state(),
            LabsState::Cancelled
        );
        assert!(
            scope
                .observe(&listing(CANCEL), &terminal, &asks(CANCEL), Some(&before))
                .is_err()
        );
        let prior_review = LabsScope::new(FixtureKind::Review, THREAD, REVIEW).unwrap();
        assert!(
            prior_review
                .observe(&listing(CANCEL), &terminal, b"[]", None)
                .is_err()
        );
    }

    #[test]
    fn pinned_live_projection_accepts_one_wait_step_in_its_bound_state() {
        let scope = LabsScope::new(FixtureKind::Review, THREAD, REVIEW).unwrap();
        let mut pending = show(REVIEW, "waiting", None);
        pending["steps"].as_array_mut().unwrap().push(json!({
            "name": "review", "status": "running", "attempts": 1,
        }));
        let checkpoint = scope
            .observe(&listing(REVIEW), &wire(&pending), &asks(REVIEW), None)
            .unwrap();
        assert_eq!(checkpoint.state(), LabsState::Waiting);
        pending["steps"][1]["attempts"] = json!(2);
        assert!(
            scope
                .observe(
                    &listing(REVIEW),
                    &wire(&pending),
                    &asks(REVIEW),
                    Some(&checkpoint)
                )
                .is_err()
        );
        pending["steps"][1] = json!({"name":"review","status":"completed","attempts":1});
        assert!(
            scope
                .observe(
                    &listing(REVIEW),
                    &wire(&pending),
                    &asks(REVIEW),
                    Some(&checkpoint)
                )
                .is_err()
        );
        pending["run"]["status"] = json!("completed");
        pending["run"]["result"] = json!({"evidence":THREAD,"approved":true});
        assert_eq!(
            scope
                .observe(&listing(REVIEW), &wire(&pending), b"[]", Some(&checkpoint))
                .unwrap()
                .state(),
            LabsState::Completed,
        );
        pending["steps"].as_array_mut().unwrap().push(json!({
            "name": "review", "status": "completed", "attempts": 1,
        }));
        assert!(
            scope
                .observe(&listing(REVIEW), &wire(&pending), b"[]", Some(&checkpoint))
                .is_err()
        );
    }
}
