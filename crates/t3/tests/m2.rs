#[cfg(test)]
mod cases {
    use std::{
        fs,
        path::PathBuf,
        sync::{Arc, Mutex},
        time::{SystemTime, UNIX_EPOCH},
    };

    use forgecrade_t3::{
        DispatchLease, M2Adapter, M2Input, M2Snapshot, ProviderCommand, ProviderError, T3Transport,
    };
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
    const TREE: &str = "factory-m2-task-2468ace";
    const THREAD: &str = "mcp:00000000-0000-4000-8000-000000000001";
    const RUN: &str = "run:thread:mcp%3A00000000-0000-4000-8000-000000000001:ordinal:1";

    #[derive(Debug, Default)]
    struct State {
        list: Vec<Value>,
        detail: Option<Value>,
        starts: usize,
    }

    #[derive(Clone)]
    struct Peer {
        state: Arc<Mutex<State>>,
        tree: PathBuf,
    }

    impl T3Transport for Peer {
        async fn execute(
            &self,
            command: ProviderCommand<'_>,
            _: &CancellationToken,
        ) -> Result<Vec<u8>, ProviderError> {
            let mut state = self.state.lock().unwrap();
            let output = match command {
                ProviderCommand::Version => return Ok(b"t3 v0.1.16\n".to_vec()),
                ProviderCommand::Help(_) => return Ok(b"FLAGS\n  --base-dir\n  --json\n  --project\n  --worktree\n  --branch\n  --title\n  --provider\n  --model\n".to_vec()),
                ProviderCommand::List => json!(state.list),
                ProviderCommand::Show(id) if id == THREAD => state.detail.clone().ok_or(ProviderError::Protocol)?,
                ProviderCommand::StartM2 { input, .. } => {
                    let row = json!({
                        "title": format!("forgecrade M2 {}", input.sha()),
                        "projectId": "fixture",
                        "threadId": THREAD,
                        "latestRunId": RUN,
                    });
                    let mut thread = row.clone();
                    thread["branch"] = json!("factory/m2/task");
                    thread["worktreePath"] = json!(self.tree);
                    thread["model"] = json!("gpt-5.2");
                    thread["providerInstanceId"] = json!("codex");
                    thread["status"] = json!("completed");
                    thread["runCount"] = json!(1);
                    thread["pendingRequestCount"] = json!(0);
                    state.list = vec![row];
                    state.detail = Some(json!({"thread":thread, "error":null}));
                    state.starts += 1;
                    // The fixture created its artifact but the transport lost the acknowledgement.
                    fs::write(self.tree.join("evidence.txt"), "forgecrade · synthetic M2 fixture\n").unwrap();
                    return Err(ProviderError::Transport);
                }
                _ => return Err(ProviderError::Unavailable),
            };
            Ok(serde_json::to_vec(&output).unwrap())
        }
    }

    struct Fixt {
        _temp: tempfile::TempDir,
        state: Arc<Mutex<State>>,
        worktree: PathBuf,
        adapter: M2Adapter<Peer>,
        cancel: CancellationToken,
        input: M2Input,
    }

    impl Fixt {
        fn open() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().canonicalize().unwrap();
            let worktree = root.join("worktrees").join(TREE);
            fs::create_dir_all(&worktree).unwrap();
            let peer = Peer {
                state: Arc::default(),
                tree: worktree.clone(),
            };
            let state = Arc::clone(&peer.state);
            let adapter = M2Adapter::new(peer, &root, root.join("worktrees"), |proof| {
                assert_eq!(proof.sha, SHA);
                assert_eq!(proof.branch, "factory/m2/task");
                assert!(proof.path.ends_with(TREE));
                Ok(())
            })
            .unwrap();
            Self {
                _temp: temp,
                state,
                worktree,
                adapter,
                cancel: CancellationToken::new(),
                input: M2Input::new(SHA).unwrap(),
            }
        }

        async fn submit(&self) -> M2Snapshot {
            self.adapter
                .submit(&self.input, &mut lease, &self.cancel)
                .await
                .unwrap()
        }
    }

    fn lease() -> Result<DispatchLease, ProviderError> {
        let utc = u64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap();
        DispatchLease::new(1, utc + 60_000)
    }

    #[tokio::test]
    async fn one_task_recovers_after_lost_reply_and_rejects_bad_runtime_evidence() {
        let fixture = Fixt::open();
        assert_eq!(
            fixture
                .adapter
                .inspect(&fixture.input, &fixture.cancel)
                .await
                .unwrap(),
            M2Snapshot::Unknown
        );
        let M2Snapshot::Completed(binding) = fixture.submit().await else {
            panic!("no binding");
        };
        assert_eq!(binding.thread_id(), THREAD);
        assert_eq!(binding.runtime_run_id(), RUN);
        assert_eq!(binding.worktree(), TREE);
        assert_eq!(fixture.submit().await, M2Snapshot::Completed(binding));
        {
            let mut state = fixture.state.lock().unwrap();
            assert_eq!(state.starts, 1);
            let duplicate = state.list[0].clone();
            state.list.push(duplicate);
        }
        assert_eq!(
            fixture
                .adapter
                .inspect(&fixture.input, &fixture.cancel)
                .await
                .unwrap(),
            M2Snapshot::Unknown
        );
        fixture.state.lock().unwrap().list.pop();
        let evidence = fixture.worktree.join("evidence.txt");
        fs::remove_file(&evidence).unwrap();
        assert_eq!(
            fixture
                .adapter
                .inspect(&fixture.input, &fixture.cancel)
                .await
                .unwrap(),
            M2Snapshot::Unknown
        );
    }

    #[tokio::test]
    async fn failed_turn_needs_identity_proof_without_requiring_an_artifact() {
        let fixture = Fixt::open();
        assert!(matches!(fixture.submit().await, M2Snapshot::Completed(_)));
        fs::remove_file(fixture.worktree.join("evidence.txt")).unwrap();
        {
            let mut state = fixture.state.lock().unwrap();
            let detail = state.detail.as_mut().unwrap();
            detail["thread"]["status"] = json!("failed");
            detail["error"] = json!({"code": "fixture_failure"});
        }
        assert_eq!(
            fixture
                .adapter
                .inspect(&fixture.input, &fixture.cancel)
                .await
                .unwrap(),
            M2Snapshot::Failed
        );
        fixture.state.lock().unwrap().detail.as_mut().unwrap()["thread"]["branch"] = json!("main");
        assert_eq!(
            fixture
                .adapter
                .inspect(&fixture.input, &fixture.cancel)
                .await
                .unwrap(),
            M2Snapshot::Unknown
        );
    }
}
