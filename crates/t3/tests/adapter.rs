#[cfg(test)]
mod cases {
    use std::{
        fs,
        path::PathBuf,
        sync::{Arc, Mutex},
        time::{SystemTime, UNIX_EPOCH},
    };

    use forgecrade_t3::{
        DispatchLease, DispatchVersion, Observation, ProviderAdapter, ProviderCommand,
        ProviderError, StopCode, T3Adapter, T3Transport, TurnIntent,
    };
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    const RUN_KEY: &str = "0f18a959-3e66-4a46-9227-c532c58cbdcc-net-1";
    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
    const THREAD: &str = "mcp:00000000-0000-4000-8000-000000000001";
    const RUN: &str = "mcp:00000000-0000-4000-8000-000000000001:ordinal:1";

    #[derive(Debug, Default)]
    struct PeerState {
        starts: u32,
        interrupted: u32,
        listing: Vec<Value>,
        detail: Option<Value>,
    }

    #[derive(Clone)]
    struct Peer {
        home: PathBuf,
        state: Arc<Mutex<PeerState>>,
    }

    impl Peer {
        fn snapshot(&self, intent: &TurnIntent, status: &str) -> (Value, Value) {
            let row = json!({
                "title": intent.title(), "projectId": "fixture",
                "threadId": THREAD, "latestRunId": RUN,
            });
            let mut thread = row.clone();
            let data = thread.as_object_mut().unwrap();
            let additional = json!({
                "branch": intent.branch(), "worktreePath": self.home.join("worktrees/factory-fixture"),
                "status": status, "model": intent.model(), "providerInstanceId": "codex",
                "runCount": 1, "pendingRequestCount": 0,
            });
            data.extend(additional.as_object().unwrap().clone());
            let detail = json!({
                "thread": thread, "error": null,
                "messages": [
                    {"runId": RUN, "role": "assistant", "text": "100"},
                    {"runId": "other-run", "role": "assistant", "text": "private text must never leak"},
                ],
            });
            (row, detail)
        }
    }

    impl T3Transport for Peer {
        async fn execute(
            &self,
            command: ProviderCommand<'_>,
            _: &CancellationToken,
        ) -> Result<Vec<u8>, ProviderError> {
            let mut state = self.state.lock().unwrap();
            let value = match command {
            ProviderCommand::Version => return Ok(b"t3 v0.1.16\n".to_vec()),
            ProviderCommand::Help(_) => return Ok(b"FLAGS\n  --base-dir\n  --json\n  --project\n  --messages\n  --worktree\n  --branch\n  --title\n  --provider\n  --model\n  --option\n".to_vec()),
            ProviderCommand::List => json!(state.listing),
            ProviderCommand::Show(id) => {
                if id != THREAD { return Err(ProviderError::Scope); }
                state.detail.clone().ok_or(ProviderError::Transport)?
            }
            ProviderCommand::Start { intent, message, .. } => {
                let (row, detail) = self.snapshot(intent, if message == "waiting" { "running" } else { "completed" });
                state.starts += 1;
                state.listing = vec![row];
                state.detail = Some(detail);
                // Emulate an external effect with a reply that never reached the caller.
                return Err(ProviderError::Transport);
            }
            ProviderCommand::LabsHelp(_) | ProviderCommand::StartM2 { .. } => return Err(ProviderError::Unavailable),
            ProviderCommand::Interrupt { thread_id, run_id } => {
                assert_eq!((thread_id, run_id), (THREAD, RUN));
                state.interrupted += 1;
                state.detail.as_mut().unwrap()["thread"]["status"] = json!("cancelled");
                return Ok(Vec::new());
            }
        };
            Ok(serde_json::to_vec(&value).unwrap())
        }
    }

    struct Fixture {
        _temp: tempfile::TempDir,
        peer: Peer,
        cancel: CancellationToken,
        intent: TurnIntent,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let home = temp.path().canonicalize().unwrap();
            fs::create_dir_all(home.join("worktrees/factory-fixture")).unwrap();
            fs::create_dir(home.join("intervals")).unwrap();
            fs::write(
                home.join("intervals/factory-fixture.json"),
                br#"{"startedAt":1,"completedAt":2}"#,
            )
            .unwrap();
            Self {
                _temp: temp,
                peer: Peer {
                    home,
                    state: Arc::default(),
                },
                cancel: CancellationToken::new(),
                intent: TurnIntent::new(RUN_KEY, SHA, DispatchVersion::Scoped).unwrap(),
            }
        }

        fn adapter(&self) -> T3Adapter<Peer> {
            let expected = self.intent.clone();
            T3Adapter::new(
                self.peer.clone(),
                &self.peer.home,
                self.peer.home.join("worktrees"),
                move |proof| {
                    assert_eq!(proof.branch, expected.branch());
                    assert_eq!(proof.sha, expected.sha());
                    assert!(proof.path.ends_with("worktrees/factory-fixture"));
                    Ok(())
                },
            )
            .unwrap()
        }

        fn receipt_path(&self) -> PathBuf {
            self.peer
                .home
                .join(format!("t3-receipts/{}.receipt", self.intent.key()))
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn held_reply_leaves_admission_free_for_controls_and_another_job() {
        struct Slow(Peer, Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
        impl T3Transport for Slow {
            async fn execute(
                &self,
                command: ProviderCommand<'_>,
                cancel: &CancellationToken,
            ) -> Result<Vec<u8>, ProviderError> {
                if matches!(command, ProviderCommand::Start { .. }) {
                    self.1.notify_one();
                    self.2.notified().await;
                }
                self.0.execute(command, cancel).await
            }
        }
        let fixture = Fixture::new();
        let ready = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let root = &fixture.peer.home;
        let adapter = T3Adapter::new(
            Slow(fixture.peer.clone(), ready.clone(), release.clone()),
            root,
            root.join("worktrees"),
            |_| Ok(()),
        )
        .unwrap();
        let token = forgecrade_t3::RoleRequest::invoice(
            fixture.intent.clone(),
            lease().unwrap(),
            &"seed",
            4,
            2,
            None,
        )
        .unwrap();
        let lock = root.join("dispatch");
        let sender = fs::File::create(&lock).unwrap();
        let operation = adapter.start_invoice(token, &fixture.cancel, move || {
            sender.try_lock().unwrap();
            Ok(sender)
        });
        let controller = async {
            ready.notified().await;
            for _ in 0..2 {
                let other = fs::File::open(&lock).unwrap();
                other
                    .try_lock()
                    .expect("an accepted command cannot monopolize admission");
            }
            release.notify_one();
        };
        let (result, ()) = tokio::join!(operation, controller);
        assert!(matches!(result, Ok(Observation::Completed(_))));
        assert_eq!(fixture.peer.state.lock().unwrap().starts, 1);
    }

    fn now() -> u64 {
        u64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap()
    }

    fn lease() -> Result<DispatchLease, ProviderError> {
        DispatchLease::new(1, now() + 60_000)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn lost_reply_exact_prefix_and_reused_key_cannot_dispatch_again() {
        let fixture = Fixture::new();
        let adapter = fixture.adapter();
        let first = adapter
            .start(&fixture.intent, "same request", &mut lease, &fixture.cancel)
            .await
            .unwrap();
        let Observation::Completed(receipt) = &first else {
            panic!("no terminal receipt");
        };
        assert_eq!(receipt.output(), "100");
        assert_eq!(receipt.turn().run_id(), RUN);
        let path = fixture.receipt_path();
        let recorded = fs::read(&path).unwrap();
        fs::write(&path, &recorded[..27]).unwrap();
        let reopened = fixture.adapter();
        assert_eq!(
            reopened
                .observe(&fixture.intent, &fixture.cancel)
                .await
                .unwrap(),
            first
        );
        assert_eq!(fs::read(&path).unwrap(), recorded);
        assert!(matches!(
            reopened
                .start(
                    &fixture.intent,
                    "changed request",
                    &mut lease,
                    &fixture.cancel
                )
                .await,
            Err(ProviderError::Conflict)
        ));
        assert_eq!(fixture.peer.state.lock().unwrap().starts, 1);
        fs::write(&path, br#"{"output":"999""#).unwrap();
        assert!(matches!(
            reopened.observe(&fixture.intent, &fixture.cancel).await,
            Err(ProviderError::Conflict)
        ));
        assert_eq!(fs::read(path).unwrap(), br#"{"output":"999""#);
    }

    #[tokio::test]
    async fn stale_fence_leaves_uncertain_intent_and_no_effect() {
        let fixture = Fixture::new();
        let adapter = fixture.adapter();
        let mut counter = 0;
        let mut changing = || {
            counter += 1;
            DispatchLease::new(counter, now() + 100_000)
        };
        assert!(matches!(
            adapter
                .start(&fixture.intent, "test", &mut changing, &fixture.cancel)
                .await,
            Err(ProviderError::Conflict)
        ));
        let reopen = fixture.adapter();
        assert_eq!(
            reopen
                .start(&fixture.intent, "test", &mut lease, &fixture.cancel)
                .await
                .unwrap(),
            Observation::Uncertain
        );
        assert_eq!(fixture.peer.state.lock().unwrap().starts, 0);
    }

    #[tokio::test]
    async fn refuses_cross_thread_ownership_pending_requests_and_unknown_codes() {
        let fixture = Fixture::new();
        let adapter = fixture.adapter();
        assert_eq!(
            adapter
                .start(&fixture.intent, "waiting", &mut lease, &fixture.cancel)
                .await
                .unwrap(),
            Observation::Pending
        );
        let (row, detail) = fixture.peer.snapshot(&fixture.intent, "completed");
        {
            let mut state = fixture.peer.state.lock().unwrap();
            let mut unrelated = row.clone();
            unrelated["title"] = json!("unrelated");
            unrelated["threadId"] = json!("other-thread");
            state.listing.push(unrelated);
        }
        assert!(matches!(
            adapter.observe(&fixture.intent, &fixture.cancel).await,
            Err(ProviderError::Conflict)
        ));
        for (field, invalid) in [
            ("pendingRequestCount", json!(1)),
            ("projectId", json!("other")),
            ("worktreePath", json!("/elsewhere/private")),
        ] {
            {
                let mut state = fixture.peer.state.lock().unwrap();
                state.listing = vec![row.clone()];
                let mut invalid_detail = detail.clone();
                invalid_detail["thread"][field] = invalid;
                state.detail = Some(invalid_detail);
            }
            assert!(
                adapter
                    .observe(&fixture.intent, &fixture.cancel)
                    .await
                    .is_err(),
                "{field}"
            );
            assert!(!fixture.receipt_path().exists());
        }
        {
            let mut state = fixture.peer.state.lock().unwrap();
            let mut stopped = detail;
            stopped["error"] = json!({"code":"quota_exceeded","message":"secret fixture"});
            state.detail = Some(stopped);
        }
        let stopped = adapter
            .observe(&fixture.intent, &fixture.cancel)
            .await
            .unwrap_err();
        assert!(matches!(stopped, ProviderError::Stopped(StopCode::Quota)));
        assert!(!stopped.to_string().contains("secret fixture"));
        let restarted = fixture.adapter();
        let mut no_dispatch = || panic!("quota recovery cannot acquire a new lease");
        assert!(matches!(
            restarted
                .start(
                    &fixture.intent,
                    "waiting",
                    &mut no_dispatch,
                    &fixture.cancel
                )
                .await,
            Err(ProviderError::Stopped(StopCode::Quota))
        ));
        assert_eq!(fixture.peer.state.lock().unwrap().starts, 1);
        assert!(!fixture.receipt_path().exists());
    }

    #[tokio::test]
    async fn interrupt_records_one_terminal_observation_without_restart() {
        let fixture = Fixture::new();
        let adapter = fixture.adapter();
        assert_eq!(
            adapter
                .start(&fixture.intent, "waiting", &mut lease, &fixture.cancel)
                .await
                .unwrap(),
            Observation::Pending
        );
        assert_eq!(
            adapter
                .interrupt(&fixture.intent, &fixture.cancel)
                .await
                .unwrap(),
            Observation::Stopped
        );
        assert_eq!(
            fixture
                .adapter()
                .interrupt(&fixture.intent, &fixture.cancel)
                .await
                .unwrap(),
            Observation::Stopped
        );
        let state = fixture.peer.state.lock().unwrap();
        assert_eq!((state.starts, state.interrupted), (1, 1));
        assert!(!fixture.receipt_path().exists());
    }

    #[tokio::test]
    async fn archive_snapshot_does_not_create_or_repair_receipts() {
        let fixture = Fixture::new();
        let adapter = fixture.adapter();
        let expected = adapter
            .start(&fixture.intent, "same request", &mut lease, &fixture.cancel)
            .await
            .unwrap();
        let path = fixture.receipt_path();
        fs::remove_file(&path).unwrap();
        assert_eq!(
            adapter
                .inspect_snapshot(&fixture.intent, &fixture.cancel)
                .await
                .unwrap(),
            expected
        );
        assert!(!path.exists());
        fs::write(&path, br#"{"output":"999""#).unwrap();
        assert!(matches!(
            adapter
                .inspect_snapshot(&fixture.intent, &fixture.cancel)
                .await,
            Err(ProviderError::Conflict)
        ));
        assert_eq!(fs::read(path).unwrap(), br#"{"output":"999""#);
    }
}
