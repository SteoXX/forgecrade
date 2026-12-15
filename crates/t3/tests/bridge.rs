#[cfg(test)]
mod cases {
    use std::{
        fs,
        path::{Path, PathBuf},
        time::{SystemTime, UNIX_EPOCH},
    };

    use forgecrade_t3::{
        DispatchLease, DispatchVersion, ProviderError, TurnIntent,
        bridge::{BridgeEvent, CodexBridge, EgressHost, connect_target, file_grants},
    };
    use serde::Deserialize;
    use serde_json::{Value, json};

    const KEY: &str = "0f18a959-3e66-4a46-9227-c532c58cbdcc-module";
    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    struct BridgeFixture {
        _temp: tempfile::TempDir,
        root: PathBuf,
        worktree: PathBuf,
        intent: TurnIntent,
    }

    impl BridgeFixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().canonicalize().unwrap();
            let worktree = root.join("t3-runtime/worktrees/repo/factory-42");
            fs::create_dir_all(&worktree).unwrap();
            fs::create_dir(root.join("t3-receipts")).unwrap();
            fs::create_dir(root.join("intervals")).unwrap();
            let intent = TurnIntent::new(KEY, SHA, DispatchVersion::Scoped).unwrap();
            fs::write(
                root.join(format!("t3-receipts/{KEY}.intent")),
                serde_json::to_vec(&intent).unwrap(),
            )
            .unwrap();
            let mut preflight = serde_json::to_value(&intent).unwrap();
            preflight["branch"] = json!(intent.branch());
            fs::write(
                root.join(format!("t3-receipts/{KEY}.preflight")),
                serde_json::to_vec(&preflight).unwrap(),
            )
            .unwrap();
            Self {
                _temp: temp,
                root,
                worktree,
                intent,
            }
        }

        fn bridge(&self) -> CodexBridge {
            CodexBridge::new(&self.root, &self.worktree, self.intent.clone(), None).unwrap()
        }

        fn bind(&self, bridge: &mut CodexBridge) {
            let request = json!({"method": "thread/start", "id": 1, "params": {"cwd": self.worktree, "approvalPolicy": "on-request"}});
            let outbound = bridge
                .to_provider(&wire(&request), lease(), |proof| {
                    assert_eq!(proof.path, self.worktree);
                    assert_eq!(proof.branch, self.intent.branch());
                    assert_eq!(proof.sha, SHA);
                    Ok(())
                })
                .unwrap();
            let sent: Value = serde_json::from_slice(&outbound).unwrap();
            assert_eq!(sent["params"]["approvalPolicy"], "never");
            assert_eq!(
                bridge
                    .from_provider(&wire(&thread_reply("workspaceWrite")))
                    .unwrap(),
                BridgeEvent::Forward
            );
        }

        fn cancel(&self) {
            fs::write(
                self.root
                    .join(format!("t3-receipts/{}.cancel", self.intent.run())),
                wire(&json!({"run": self.intent.run()})),
            )
            .unwrap();
        }
    }

    fn wire(value: &Value) -> Vec<u8> {
        serde_json::to_vec(value).unwrap()
    }

    fn lease() -> DispatchLease {
        let now = u64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap();
        DispatchLease::new(1, now + 60_000).unwrap()
    }

    fn thread_reply(sandbox: &str) -> Value {
        json!({
            "id": 1, "result": {
                "approvalPolicy": "never",
                "sandbox": {"type": sandbox,"networkAccess": false},
                "thread": {"id": "peer-thread"},
            }
        })
    }

    fn notice(method: &str, id: &str, status: &str) -> Value {
        json!({ "method": method, "params": { "threadId": "peer-thread", "turn": { "id": id, "status": status } } })
    }

    fn request_turn(id: u32) -> Value {
        json!({"method": "turn/start", "id": id, "params": {
            "threadId": "peer-thread", "input": [{"type":"text","text":"fixture"}],
            "sandbox": "danger-full-access", "serviceTier": "fast", "effort": "high",
            "config": {"default_permissions": "full"},
        }})
    }

    #[test]
    fn shared_legacy_scope_corpus() {
        #[derive(Deserialize)]
        struct Case {
            case: String,
            params: Value,
            accept: bool,
        }
        let cases: Vec<Case> =
            serde_json::from_str(include_str!("data/bridge-scope.json")).unwrap();
        let fixture = BridgeFixture::new();
        for mut case in cases {
            if case.params.get("cwd") == Some(&json!("$checkout")) {
                case.params["cwd"] = json!(fixture.worktree);
            }
            let mut bridge = fixture.bridge();
            fixture.bind(&mut bridge);
            let frame = wire(&json!({"method":"turn/start","id":2,"params":case.params}));
            let accepted = bridge.to_provider(&frame, lease(), |_| Ok(())).is_ok();
            assert_eq!(accepted, case.accept, "{}", case.case);
        }
    }

    #[test]
    fn roles_and_egress_are_exact() {
        for (role, expected) in [
            ("minutes", [true, true]),
            ("inspect", [false, false]),
            ("module", [true, false]),
            ("examples", [false, true]),
            ("solo", [true, true]),
            ("audit", [false, false]),
            ("suggest", [false, false]),
        ] {
            let grants = file_grants(role).unwrap().unwrap();
            assert_eq!(grants.map(|grant| grant.writable), expected);
        }
        assert!(file_grants("other").is_err());
        assert_eq!(
            connect_target(b"CONNECT chatgpt.com:443 HTTP/1.1\r\nHost: chatgpt.com:443\r\n\r\n")
                .unwrap(),
            EgressHost::ChatGpt
        );
        assert_eq!(
            connect_target(b"CONNECT auth.openai.com:443 HTTP/1.1\r\n\r\n").unwrap(),
            EgressHost::Auth
        );
        for line in [
            "GET chatgpt.com:443 HTTP/1.1",
            "CONNECT chatgpt.com:80 HTTP/1.1",
            "CONNECT x.chatgpt.com:443 HTTP/1.1",
            "CONNECT chatgpt.com:443@example.invalid HTTP/1.1",
            "CONNECT chatgpt.com:443 HTTP/1.0",
            "CONNECT auth.openai.com:443 HTTP/1.1\r\n\r\nextra",
        ] {
            assert!(connect_target(format!("{line}\r\n\r\n").as_bytes()).is_err());
        }
    }

    #[test]
    fn cannot_escalate_permissions_or_send_unscoped_frames() {
        let fixture = BridgeFixture::new();
        let mut bridge = fixture.bridge();
        for bytes in [
            &b"[]"[..],
            b"null",
            b"{\"method\":[],\"id\":1}",
            b"{\"method\":\"thread/start\",\"id\":{}}",
            b"{\"method\":\"thread/start\",\"method\":\"thread/resume\",\"id\":1}",
        ] {
            assert!(bridge.to_provider(bytes, lease(), |_| Ok(())).is_err());
        }
        assert!(matches!(
            bridge.to_provider(
                &wire(&json!({"method":"mcpServer/tool/call","id":1})),
                lease(),
                |_| Ok(())
            ),
            Err(ProviderError::Unavailable)
        ));
        let request =
            wire(&json!({"method":"thread/start","id":1,"params":{"cwd":fixture.worktree}}));
        assert!(
            bridge
                .to_provider(&request, lease(), |_| Err(ProviderError::Scope))
                .is_err()
        );
        assert!(
            bridge
                .to_provider(&request, DispatchLease::new(1, 1).unwrap(), |_| Ok(()))
                .is_err()
        );
        bridge.to_provider(&request, lease(), |_| Ok(())).unwrap();
        assert!(
            bridge
                .from_provider(&wire(&thread_reply("readOnly")))
                .is_err()
        );
        assert!(
            bridge
                .from_provider(&wire(
                    &json!({"id":4,"method":"item/commandExecution/requestApproval","params":{}})
                ))
                .is_err()
        );
        let mut valid = fixture.bridge();
        fixture.bind(&mut valid);
        let framed: Value = serde_json::from_slice(
            &valid
                .to_provider(&wire(&request_turn(2)), lease(), |_| Ok(()))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(framed["params"]["approvalPolicy"], "never");
        assert_eq!(framed["params"]["effort"], "low");
        assert_eq!(framed["params"]["serviceTier"], "default");
        assert!(framed["params"].get("config").is_none());
        assert!(framed["params"].get("sandbox").is_none());
    }

    #[test]
    fn records_correlated_completion_and_forbids_another_turn() {
        let fixture = BridgeFixture::new();
        let mut bridge = fixture.bridge();
        fixture.bind(&mut bridge);
        bridge
            .to_provider(&wire(&request_turn(2)), lease(), |_| Ok(()))
            .unwrap();
        bridge
            .from_provider(&wire(
                &json!({"id":2,"result":{"turn":{"id":"native-one"}}}),
            ))
            .unwrap();
        assert_eq!(
            bridge
                .from_provider(&wire(&notice("turn/started", "native-one", "inProgress")))
                .unwrap(),
            BridgeEvent::Started
        );
        assert!(
            bridge
                .from_provider(&wire(&notice("turn/completed", "other-turn", "completed")))
                .is_err()
        );
        assert!(!fixture.root.join("intervals/factory-42.json").exists());
        let BridgeEvent::Completed(interval) = bridge
            .from_provider(&wire(&notice("turn/completed", "native-one", "completed")))
            .unwrap()
        else {
            panic!("matching turn did not complete");
        };
        let bytes = fs::read(fixture.root.join("intervals/factory-42.json")).unwrap();
        assert_eq!(
            serde_json::from_slice::<forgecrade_t3::TurnInterval>(&bytes).unwrap(),
            interval
        );
        assert!(
            bridge
                .to_provider(&wire(&request_turn(3)), lease(), |_| Ok(()))
                .is_err()
        );
    }

    #[test]
    fn sends_one_correlated_interrupt_after_durable_cancellation() {
        let fixture = BridgeFixture::new();
        let mut bridge = fixture.bridge();
        fixture.bind(&mut bridge);
        bridge
            .to_provider(&wire(&request_turn(2)), lease(), |_| Ok(()))
            .unwrap();
        bridge
            .from_provider(&wire(
                &json!({"id":2,"result":{"turn":{"id":"native-one"}}}),
            ))
            .unwrap();
        bridge
            .from_provider(&wire(&notice("turn/started", "native-one", "inProgress")))
            .unwrap();
        assert!(bridge.interrupt_requested().unwrap().is_none());
        fixture.cancel();
        let command = bridge.interrupt_requested().unwrap().unwrap();
        let interrupt: Value = serde_json::from_slice(&command).unwrap();
        assert_eq!(
            interrupt["params"],
            json!({"threadId":"peer-thread","turnId":"native-one"})
        );
        assert!(bridge.interrupt_requested().unwrap().is_none());
        assert_eq!(
            bridge
                .from_provider(&wire(&json!({"id":interrupt["id"],"result":null})))
                .unwrap(),
            BridgeEvent::Suppress
        );
        assert_eq!(
            bridge
                .from_provider(&wire(&notice(
                    "turn/completed",
                    "native-one",
                    "interrupted"
                )))
                .unwrap(),
            BridgeEvent::Stopped
        );
        assert!(!fixture.root.join("intervals/factory-42.json").exists());
        assert!(bridge.interrupt_requested().unwrap().is_none());
        assert!(Path::new(&fixture.worktree).is_dir());
    }
}
