//! Behavioral parity checks on bounded synthetic repository and journal fixtures.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use forgecrade_preview::{
    Context, Digest, FilePath, JournalMode, Outcome, Plan, PlanNode, PreviewId, PreviewInput,
    PreviewJournal, PreviewKey, Refusal, Response, context, plan_preview, validate_plan,
};
use serde_json::{Value, json};
use tempfile::TempDir;

const BASE: &str = "e5526ef7a866657510a9e389bdab19b5e1766c90";
const CONTEXT_DIGEST: &str = "1572be8ba24c1734c5364cf2af6ef27b88b9e8d6cc76bb75349c4b594dd730ee";
const PLAN_DIGEST: &str = "37a36167f8ee2577738cd6fddf37102559b6c6fdfa9ff600986f08619dc7ea15";
const RUN: &str = "status-filter";

const BRIEF: &str = r#"{
  "runId": "status-filter",
  "revision": 1,
  "version": 1,
  "caseId": "coda-status",
  "project": "Coda",
  "branch": "main",
  "baseSha": "e5526ef7a866657510a9e389bdab19b5e1766c90",
  "objective": "Filtrare lavori per stato e sommare i minuti.",
  "constraints": [
    "Preservare stdout senza opzioni."
  ],
  "criteria": [
    {
      "id": "selection",
      "text": "Mantenere gli ID in ordine di ingresso."
    },
    {
      "id": "summary",
      "text": "Sommare i minuti filtrati."
    },
    {
      "id": "cli",
      "text": "Lasciare intatto il comportamento senza opzioni."
    }
  ]
}"#;

const MANIFEST: &str = concat!(
    r#"{"version":1,"caseId":"coda-status","profile":"m17-preview-v1","#,
    r#""environmentDigest":"01d64f3716b528ff5dc044bd616758f8ea92d96fcdbde2120185afccc6a73e71","#,
    r#""suites":{"visibleDigest":"VISIBLE_DIGEST","sealedDigest":"SEALED_DIGEST"},"#,
    r#""files":[{"path":"cli.mjs","writable":true},{"path":"src/select.mjs","writable":true},{"path":"src/summary.mjs","writable":true},{"path":"test/cli.test.mjs","writable":true},{"path":"test/select.test.mjs","writable":true},{"path":"test/summary.test.mjs","writable":true}],"#,
    r#""checks":[{"id":"unit","argv":["touch","check-effect"],"timeoutMs":1000},{"id":"cli","argv":["touch","check-effect"],"timeoutMs":2000}],"#,
    r#""limits":{"maxNodes":3,"maxAuthors":2,"maxAttempts":9,"maxCorrections":2,"planningMs":180000,"executionMs":720000}}"#,
);

const FIXTURE_FILES: &[(&str, &str)] = &[
    ("cli.mjs", "export const entry = true\n"),
    ("src/select.mjs", "export const select = (jobs) => jobs\n"),
    (
        "src/summary.mjs",
        "export const summary = (jobs) => jobs.length\n",
    ),
    (
        "test/cli.test.mjs",
        "throw new Error(\"never execute a check\")\n",
    ),
    (
        "test/select.test.mjs",
        "throw new Error(\"never execute a check\")\n",
    ),
    (
        "test/summary.test.mjs",
        "throw new Error(\"never execute a check\")\n",
    ),
];

struct Fixture {
    _temp: TempDir,
    root: PathBuf,
    repository: PathBuf,
    state: PathBuf,
    brief: PathBuf,
    manifest: PathBuf,
    reply: PathBuf,
}

#[expect(
    clippy::unwrap_used,
    reason = "A broken synthetic fixture must fail the test immediately"
)]
impl Fixture {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let root = base.join("projects");
        let repository = root.join("Coda");
        fs::create_dir_all(&repository).unwrap();
        git(
            &repository,
            &[
                "init",
                "-q",
                "--template=",
                "--object-format=sha1",
                "-b",
                "main",
            ],
        );
        // Keep deterministic fixture bytes independent of the host's line ending settings.
        git(&repository, &["config", "core.autocrlf", "false"]);
        for &(name, source) in FIXTURE_FILES {
            let path = repository.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, source).unwrap();
        }
        git(&repository, &["add", "."]);
        git(&repository, &["commit", "-qm", "Fixture"]);
        assert_eq!(git(&repository, &["rev-parse", "HEAD"]), BASE);

        let brief = base.join("brief.json");
        let manifest = base.join("manifest.json");
        fs::write(&brief, BRIEF).unwrap();
        let manifest_body = MANIFEST
            .replace(
                "VISIBLE_DIGEST",
                Digest::from_bytes("visible suite").as_str(),
            )
            .replace("SEALED_DIGEST", Digest::from_bytes("sealed suite").as_str());
        fs::write(&manifest, manifest_body).unwrap();
        Self {
            _temp: temp,
            root,
            repository,
            state: base.join("private"),
            brief,
            manifest,
            reply: base.join("reply.json"),
        }
    }

    fn input(&self) -> PreviewInput {
        PreviewInput::from_files(&self.brief, &self.manifest).unwrap()
    }

    fn build_reply(&self, runner: &impl Fn(&[&Path]) -> Output) -> Value {
        let output = runner(&[
            arg("plan-preview-context"),
            self.root.as_path(),
            &self.brief,
            &self.manifest,
        ]);
        let packet = result(output, 0).1;
        let parsed: Context = serde_json::from_value(packet["context"].clone()).unwrap();
        let proposal = json!({
            "version": 1,
            "kind": "proposal",
            "contextDigest": packet["contextDigest"],
            "plan": plan(&parsed),
        });
        fs::write(&self.reply, serde_json::to_vec(&proposal).unwrap()).unwrap();
        packet
    }

    fn call_create(&self, runner: &impl Fn(&[&Path]) -> Output) -> Output {
        runner(&[
            arg("plan-preview"),
            &self.state,
            &self.root,
            &self.brief,
            &self.manifest,
            &self.reply,
        ])
    }

    fn database(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.state.join("preview.sqlite")).unwrap()
    }

    fn inventory(&self) -> Vec<String> {
        vec![
            git(&self.repository, &["status", "--porcelain=v1", "-uall"]),
            git(&self.repository, &["show-ref"]),
            git(&self.repository, &["count-objects", "-v"]),
            git(&self.repository, &["worktree", "list", "--porcelain"]),
            Digest::from_bytes(fs::read(self.repository.join(".git/index")).unwrap()).to_string(),
        ]
    }
}

#[expect(
    clippy::unwrap_used,
    reason = "A broken synthetic fixture must fail the test immediately"
)]
fn git(path: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(path)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", path.join(".git/unused-global"))
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "Git fixture command failed");
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

#[expect(
    clippy::unwrap_used,
    reason = "A broken synthetic fixture must fail the test immediately"
)]
fn plan(context: &Context) -> Plan {
    let nodes: Vec<PlanNode> = serde_json::from_value(json!([
        {
            "id": "pack-cli",
            "needs": ["choose-status", "total-minutes"],
            "reads": ["src/select.mjs", "src/summary.mjs"],
            "writes": ["cli.mjs", "test/cli.test.mjs"],
            "criteria": ["cli"],
            "checkIds": ["cli"]
        },
        {
            "id": "choose-status",
            "needs": [],
            "reads": [],
            "writes": ["src/select.mjs", "test/select.test.mjs"],
            "criteria": ["selection"],
            "checkIds": ["unit"]
        },
        {
            "id": "total-minutes",
            "needs": [],
            "reads": [],
            "writes": ["src/summary.mjs", "test/summary.test.mjs"],
            "criteria": ["summary"],
            "checkIds": ["unit"]
        }
    ]))
    .unwrap();
    Plan::propose(context, context.limits, nodes)
}

fn arg(value: &str) -> &Path {
    Path::new(value)
}

#[expect(
    clippy::unwrap_used,
    reason = "A broken synthetic fixture must fail the test immediately"
)]
fn cli(args: &[&Path]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_forgecrade-preview"))
        .args(args)
        .output()
        .unwrap()
}

#[expect(
    clippy::unwrap_used,
    reason = "A broken synthetic fixture must fail the test immediately"
)]
fn result(output: Output, status: i32) -> (Vec<u8>, Value) {
    assert_eq!(
        output.status.code(),
        Some(status),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let json = serde_json::from_slice(&output.stdout).unwrap();
    (output.stdout, json)
}

#[test]
fn cli_replays_and_confirms_exact_golden_digests_without_mutating_git() {
    let f = Fixture::new();
    let before = f.inventory();
    let packet = f.build_reply(&cli);
    assert_eq!(packet["contextDigest"], CONTEXT_DIGEST);
    assert_eq!(
        packet["context"]["case"]["briefDigest"],
        "6161d067ba5949fa209a1ca21e638f937e29213dfba12a906d51095dae2eb2de"
    );
    assert_eq!(
        packet["context"]["case"]["suiteDigest"],
        "88d7f07121b3ad2befb48c3902def084702a6bf44186140b0293a6ece9af7d02"
    );
    assert_eq!(
        packet["context"]["policyDigest"],
        "2266d44229fb2e1da2b0b85a9f896781d9178424d64955748bac94befef8ea0e"
    );
    let printed = packet.to_string();
    assert!(!printed.contains("sealedDigest"));
    assert!(!printed.contains("never execute a check"));
    assert!(!printed.contains("check-effect"));
    assert!(!printed.contains(f.root.to_str().unwrap()));
    let (fresh, proposal) = result(f.call_create(&cli), 0);
    assert_eq!(proposal["planDigest"], PLAN_DIGEST);
    assert_eq!(
        proposal["order"],
        json!(["choose-status", "total-minutes", "pack-cli"])
    );
    assert_eq!(proposal["receipt"]["sequence"], 2);
    fs::remove_file(&f.reply).unwrap();
    assert_eq!(result(f.call_create(&cli), 0).0, fresh);
    let read = [arg("plan-preview-read"), &f.state, arg(RUN), arg("1")];
    assert_eq!(result(cli(&read), 0).0, fresh);

    let wrong = "f".repeat(64);
    let confirm = |digest: &str| {
        cli(&[
            arg("plan-preview-confirm"),
            &f.state,
            &f.root,
            arg(RUN),
            arg("1"),
            arg(digest),
        ])
    };
    assert_eq!(result(confirm(&wrong), 2).1["reason"], "digest_mismatch");
    let (confirmed, view) = result(confirm(PLAN_DIGEST), 0);
    assert_eq!(view["receipt"]["sequence"], 3);
    assert_eq!(view["status"], "preview_confirmed");
    assert_eq!(result(confirm(PLAN_DIGEST), 0).0, confirmed);
    assert_eq!(result(cli(&read), 0).0, fresh);
    let events = result(
        cli(&[arg("plan-preview-events"), &f.state, arg(RUN), arg("1")]),
        0,
    )
    .1;
    assert_eq!(events["receipts"][0]["phase"], "outcome");
    assert_eq!(events["receipts"][1]["phase"], "confirmation");
    assert_eq!(events["receipts"].as_array().unwrap().len(), 2);

    assert_eq!(f.inventory(), before);
    assert!(!f.repository.join("check-effect").exists());
    assert!(!f.root.parent().unwrap().join("check-effect").exists());
}

#[test]
fn graph_validation_routes_binding_scope_cycle_and_budget_to_stable_refusals() {
    let f = Fixture::new();
    let context = context(&f.root, f.input()).unwrap().context;
    let valid = plan(&context);
    type InvalidPlan = (Refusal, fn(&mut Plan));
    let cases: &[InvalidPlan] = &[
        (Refusal::PlanBinding, |plan| plan.revision += 1),
        (Refusal::Budget, |plan| plan.limits.max_attempts = 4),
        (Refusal::Budget, |plan| plan.limits.execution_ms = 1),
        (Refusal::MissingPredecessor, |plan| {
            plan.nodes[0].needs[0] = PreviewId::try_from("missing").unwrap()
        }),
        (Refusal::Cycle, |plan| {
            plan.nodes[1]
                .needs
                .push(PreviewId::try_from("pack-cli").unwrap())
        }),
        (Refusal::FileScope, |plan| {
            plan.nodes[1].writes[0] = FilePath::try_from("unscoped").unwrap()
        }),
        (Refusal::CheckScope, |plan| {
            plan.nodes[1].check_ids[0] = PreviewId::try_from("unknown").unwrap()
        }),
        (Refusal::CriterionCoverage, |plan| {
            plan.nodes[0].criteria[0] = PreviewId::try_from("selection").unwrap()
        }),
        (Refusal::UnorderedAccess, |plan| {
            plan.nodes[1].writes[0] = FilePath::try_from("src/summary.mjs").unwrap()
        }),
        (Refusal::InvalidReply, |plan| plan.nodes[0].writes.clear()),
    ];
    for (reason, modify) in cases {
        let mut candidate = valid.clone();
        modify(&mut candidate);
        assert_eq!(validate_plan(candidate, &context), Err(*reason));
    }

    let Outcome::Proposal { order, .. } = validate_plan(valid, &context).unwrap() else {
        panic!("fixture was not a proposal");
    };
    assert_eq!(
        order,
        ["choose-status", "total-minutes", "pack-cli"].map(|v| PreviewId::try_from(v).unwrap())
    );
}

#[test]
fn validates_duplicate_input_and_never_uses_symlink_inputs() {
    let f = Fixture::new();
    let duplicate = BRIEF.replace(r#""revision": 1"#, r#""revision": 1, "revision": 2"#);
    fs::write(&f.brief, duplicate).unwrap();
    assert!(matches!(
        PreviewInput::from_files(&f.brief, &f.manifest),
        Err(Refusal::InvalidInput)
    ));
    #[cfg(unix)]
    {
        fs::remove_file(&f.brief).unwrap();
        std::os::unix::fs::symlink(&f.manifest, &f.brief).unwrap();
        assert!(matches!(
            PreviewInput::from_files(&f.brief, &f.manifest),
            Err(Refusal::InvalidInput)
        ));
    }
}

#[test]
fn existing_preview_does_not_confirm_after_drift_or_allow_a_sequence_gap() {
    let f = Fixture::new();
    f.build_reply(&cli);
    let (_, proposal) = result(f.call_create(&cli), 0);
    git(&f.repository, &["commit", "--allow-empty", "-qm", "drift"]);
    let refused = result(
        cli(&[
            arg("plan-preview-confirm"),
            &f.state,
            &f.root,
            arg(RUN),
            arg("1"),
            arg(PLAN_DIGEST),
        ]),
        2,
    )
    .1;
    assert_eq!(refused["reason"], "base_drift");
    let read = [arg("plan-preview-read"), &f.state, arg(RUN), arg("1")];
    assert_eq!(result(cli(&read), 0).1, proposal);

    let db = f.database();
    let trigger: String = db
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE name='preview_immutable_update'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        db.execute("UPDATE preview_events SET sequence=99 WHERE sequence=2", [])
            .is_err()
    );
    db.execute_batch(&format!(
        "DROP TRIGGER preview_immutable_update;
         UPDATE preview_events SET sequence=99 WHERE sequence=2;
         {trigger};"
    ))
    .unwrap();
    assert_eq!(result(cli(&read), 2).1["reason"], "incompatible_replay");
    let events = cli(&[arg("plan-preview-events"), &f.state, arg(RUN), arg("120")]);
    assert_eq!(result(events, 2).1["reason"], "incompatible_replay");
}

#[test]
fn journal_never_writes_inside_the_scoped_checkout() {
    let f = Fixture::new();
    let destination = f.repository.join("private");
    let result = PreviewJournal::open(&destination, JournalMode::Create, Some(&f.root));
    assert!(matches!(result, Err(Refusal::InvalidInput)));
    assert!(!destination.exists());
}

#[tokio::test]
async fn overlapping_calls_keep_one_intent_and_never_redispatch() {
    use tokio::sync::oneshot;
    let f = Fixture::new();
    let mut first = PreviewJournal::open(&f.state, JournalMode::Create, Some(&f.root)).unwrap();
    let mut second = PreviewJournal::open(&f.state, JournalMode::Create, Some(&f.root)).unwrap();
    let (entered_tx, entered_rx) = oneshot::channel();
    let (resume_tx, resume_rx) = oneshot::channel();

    let ongoing = plan_preview(&mut first, &f.root, f.input(), move |packet| async move {
        entered_tx.send(()).unwrap();
        resume_rx.await.unwrap();
        let plan = plan(&packet.context);
        Ok(forgecrade_preview::PeerReply::propose(
            packet.context_digest,
            plan,
        ))
    });
    let observer = async {
        entered_rx.await.unwrap();
        let repeated = plan_preview(&mut second, &f.root, f.input(), |_| async {
            panic!("existing reservation must not call a second peer");
        })
        .await
        .unwrap();
        assert!(matches!(
            repeated,
            Response::Refusal {
                reason: Refusal::PlanningPending,
                receipt: Some(_),
            }
        ));
        resume_tx.send(()).unwrap();
    };
    let (final_result, ()) = tokio::join!(ongoing, observer);
    assert!(matches!(final_result.unwrap(), Response::Proposal { .. }));
    let count: i64 = f
        .database()
        .query_row("SELECT count(*) FROM preview_events", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 2);
}

#[test]
fn crash_after_reservation_stays_pending_without_peer_retry() {
    let f = Fixture::new();
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash_upon_peer_callback", "--ignored"])
        .env(
            "FORGECRADE_PREVIEW_CRASH_TEST_PARENT",
            f.root.parent().unwrap(),
        )
        .output()
        .unwrap();
    assert_eq!(child.status.code(), Some(42));
    let observed = result(f.call_create(&cli), 2).1;
    assert_eq!(observed["reason"], "planning_pending");
    assert_eq!(observed["receipt"]["sequence"], 1);
    let count: i64 = f
        .database()
        .query_row("SELECT count(*) FROM preview_events", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 1);
}

#[test]
#[ignore = "child process for the crash consistency test"]
fn crash_upon_peer_callback() {
    let parent = PathBuf::from(std::env::var_os("FORGECRADE_PREVIEW_CRASH_TEST_PARENT").unwrap());
    // The parent test runs this callback on its own disposable fixture.
    let f = parent.canonicalize().unwrap();
    let root = f.join("projects");
    assert!(root.join("Coda/.git").is_dir());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut journal =
        PreviewJournal::open(&f.join("private"), JournalMode::Create, Some(&root)).unwrap();
    let input = PreviewInput::from_files(&f.join("brief.json"), &f.join("manifest.json")).unwrap();
    runtime
        .block_on(plan_preview(&mut journal, &root, input, |_| async {
            std::process::exit(42)
        }))
        .unwrap();
    panic!("expected crash after the reservation");
}

#[test]
fn typed_key_and_status_types_agree_with_the_cli() {
    let f = Fixture::new();
    f.build_reply(&cli);
    result(f.call_create(&cli), 0);
    let key = PreviewKey {
        run_id: PreviewId::try_from(RUN).unwrap(),
        revision: 1,
    };
    let mut journal = PreviewJournal::open(&f.state, JournalMode::Read, None).unwrap();
    assert!(matches!(
        journal.response(&key, true).unwrap(),
        Response::Proposal { .. }
    ));
    let record = journal.lookup(&key).unwrap().unwrap();
    assert!(!record.confirmed());
    assert_eq!(record.intent.context().key(), key);
}

#[test]
#[ignore = "requires a compiled legacy CLI on a disposable checkout"]
fn compares_with_legacy_cli_in_both_directions() {
    let source = std::env::var_os("FORGECRADE_LEGACY_CLI").unwrap();
    let node = std::env::var_os("FORGECRADE_LEGACY_NODE").unwrap_or_else(|| "node".into());
    let legacy = |args: &[&Path]| {
        Command::new(&node)
            .arg("--no-warnings")
            .arg(&source)
            .args(args)
            .output()
            .unwrap()
    };
    let f = Fixture::new();
    let legacy_packet = f.build_reply(&legacy);
    let native_packet = f.build_reply(&cli);
    assert_eq!(native_packet, legacy_packet);
    let (created, proposal) = result(f.call_create(&legacy), 0);
    let read = [arg("plan-preview-read"), &f.state, arg(RUN), arg("1")];
    let (native, native_value) = result(cli(&read), 0);
    assert_eq!(native_value, proposal);
    assert_eq!(native, created);
    let (replayed, _) = result(f.call_create(&cli), 0);
    assert_eq!(replayed, created);
    let confirm = [
        arg("plan-preview-confirm"),
        &f.state,
        &f.root,
        arg(RUN),
        arg("1"),
        arg(PLAN_DIGEST),
    ];
    let (rust_confirmation, _) = result(cli(&confirm), 0);
    assert_eq!(result(legacy(&confirm), 0).0, rust_confirmation);
    let status = [arg("plan-preview-status"), &f.state, arg(RUN), arg("1")];
    assert_eq!(result(cli(&status), 0), result(legacy(&status), 0));
    let events = [arg("plan-preview-events"), &f.state, arg(RUN), arg("1")];
    assert_eq!(result(cli(&events), 0), result(legacy(&events), 0));

    let mut second = Fixture::new();
    second.build_reply(&cli);
    let (new, _) = result(second.call_create(&cli), 0);
    let read = [arg("plan-preview-read"), &second.state, arg(RUN), arg("1")];
    assert_eq!(result(legacy(&read), 0).0, new);
    fs::remove_file(&second.reply).unwrap();
    assert_eq!(result(second.call_create(&legacy), 0).0, new);

    // Check an invalid binding, a wrong digest and a historical read after drift.
    second.state = second.state.with_file_name("refusal-state");
    fs::write(&second.reply, br#"{"version":1,"kind":"proposal"}"#).unwrap();
    let invalid = result(second.call_create(&cli), 2);
    assert_eq!(invalid.1["reason"], "invalid_reply");
    assert_eq!(result(second.call_create(&legacy), 2), invalid);
    let mismatch = "f".repeat(64);
    let bad_confirm = [
        arg("plan-preview-confirm"),
        &f.state,
        &f.root,
        arg(RUN),
        arg("1"),
        arg(&mismatch),
    ];
    assert_eq!(
        result(cli(&bad_confirm), 2),
        result(legacy(&bad_confirm), 2)
    );
    git(&f.repository, &["commit", "--allow-empty", "-qm", "drift"]);
    assert_eq!(result(cli(&confirm), 2), result(legacy(&confirm), 2));
    assert_eq!(result(cli(&status), 0), result(legacy(&status), 0));
}

#[test]
fn execution_authority_and_stop_are_persisted_without_a_restart_side_effect() {
    use forgecrade_preview::{
        ExecutionEvent, ExecutionReason, ExecutionRole, ExecutionStatus, execution_result,
    };

    let f = Fixture::new();
    f.build_reply(&cli);
    let (_, proposal) = result(f.call_create(&cli), 0);
    let key = PreviewKey {
        run_id: PreviewId::try_from(RUN).unwrap(),
        revision: 1,
    };
    let plan_digest = Digest::try_from(proposal["planDigest"].as_str().unwrap()).unwrap();
    let mut journal = PreviewJournal::open(&f.state, JournalMode::Execute, Some(&f.root)).unwrap();
    assert_eq!(
        journal.execution(&key, Some(&plan_digest)),
        Err(Refusal::PreviewUnconfirmed)
    );

    let grant = ExecutionEvent::Authorize {
        at: 100,
        owner: uuid::Uuid::new_v4(),
        operator_digest: Digest::from_bytes("operator"),
        plan_digest: plan_digest.clone(),
        peer_digest: Digest::from_bytes("peer"),
        expires_at: 300,
        aggregate_checks: vec![PreviewId::try_from("all").unwrap()],
    };
    assert_eq!(
        journal.change_execution(&key, Some(&plan_digest), |_| Ok(Some(grant.clone()))),
        Err(Refusal::PreviewUnconfirmed)
    );
    journal.confirm(&f.root, &key, &plan_digest, 98).unwrap();
    journal
        .change_execution(&key, Some(&plan_digest), |_| Ok(Some(grant)))
        .unwrap();

    let reserve_author_before_setup = ExecutionEvent::Reserve {
        at: 101,
        attempt_id: uuid::Uuid::new_v4(),
        role: ExecutionRole::Author,
        node_id: PreviewId::try_from("choose-status").unwrap(),
        parent_shas: vec![],
    };
    assert_eq!(
        journal.change_execution(&key, Some(&plan_digest), |_| Ok(Some(
            reserve_author_before_setup
        ))),
        Err(Refusal::IncompatibleReplay),
    );
    assert_eq!(journal.execution(&key, None).unwrap().len(), 1);
    let stop = journal.stop_execution(&key, 102).unwrap();
    assert_eq!(stop.status, ExecutionStatus::Stopping);
    assert_eq!(journal.stop_execution(&key, 103).unwrap(), stop);

    drop(journal);
    let mut recovered =
        PreviewJournal::open(&f.state, JournalMode::Confirm, Some(&f.root)).unwrap();
    let stopped = recovered
        .change_execution(&key, None, |_| {
            Ok(Some(ExecutionEvent::Finish {
                at: 105,
                reason: ExecutionReason::Stopped,
                candidate: None,
            }))
        })
        .unwrap();
    let status = execution_result(&key, stopped).unwrap();
    assert_eq!(status.status, ExecutionStatus::Stopped);
    assert_eq!(status.events.len(), 3);
    assert_eq!(recovered.stop_execution(&key, 106).unwrap(), status);
    assert_eq!(
        serde_json::to_value(status).unwrap()["events"][2]["sequence"],
        3
    );
}

#[tokio::test(start_paused = true)]
async fn deadline_is_recorded_as_one_refusal() {
    // Let Git validate the real fixture under its normal manifest budget.
    // Once reserved, the pending peer reaches the deadline on Tokio's clock
    // independently of the host's Git process startup time.
    let f = Fixture::new();
    let mut journal = PreviewJournal::open(&f.state, JournalMode::Create, Some(&f.root)).unwrap();
    let dispatched = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = dispatched.clone();
    let response = plan_preview(&mut journal, &f.root, f.input(), move |_| {
        observed.store(true, std::sync::atomic::Ordering::Release);
        std::future::pending()
    })
    .await
    .unwrap();
    assert!(
        dispatched.load(std::sync::atomic::Ordering::Acquire),
        "the timeout must occur after reservation"
    );
    assert!(matches!(
        response,
        Response::Refusal {
            reason: Refusal::PlanningTimeout,
            receipt: Some(_)
        }
    ));
    let mut reopened = PreviewJournal::open(&f.state, JournalMode::Create, Some(&f.root)).unwrap();
    let replayed = plan_preview(&mut reopened, &f.root, f.input(), |_| async {
        panic!("expired intent must never retry the peer");
    })
    .await
    .unwrap();
    assert_eq!(response, replayed);
}

#[test]
fn linked_state_files_are_refused_before_opening_sqlite() {
    let f = Fixture::new();
    let unrelated = f.root.parent().unwrap().join("unrelated");
    fs::write(&unrelated, "operator-owned").unwrap();
    fs::create_dir(&f.state).unwrap();
    fs::hard_link(&unrelated, f.state.join("preview.sqlite")).unwrap();

    let opened = PreviewJournal::open(&f.state, JournalMode::Create, Some(&f.root));
    assert!(matches!(opened, Err(Refusal::InvalidInput)));
    assert_eq!(fs::read_to_string(unrelated).unwrap(), "operator-owned");
}

#[test]
fn question_replay_and_new_revision_keep_original_receipt_order() {
    let f = Fixture::new();
    let packet = f.build_reply(&cli);
    let response = json!({
        "version": 1,
        "contextDigest": packet["contextDigest"],
        "kind": "question",
        "question": "Quale stato va mantenuto?"
    });
    fs::write(&f.reply, serde_json::to_vec(&response).unwrap()).unwrap();
    let (answered, question) = result(f.call_create(&cli), 0);
    assert_eq!(question["status"], "needs_input");
    assert_eq!(question["receipt"]["sequence"], 2);

    let brief = BRIEF.replace(r#""revision": 1"#, r#""revision": 2"#);
    fs::write(&f.brief, brief).unwrap();
    f.build_reply(&cli);
    let (_, second) = result(f.call_create(&cli), 0);
    assert_eq!(second["kind"], "proposal");
    assert_eq!(second["receipt"]["sequence"], 4);

    let opening = [arg("plan-preview-status"), &f.state, arg(RUN), arg("1")];
    assert_eq!(result(cli(&opening), 0).0, answered);
    let events = result(
        cli(&[arg("plan-preview-events"), &f.state, arg(RUN), arg("0")]),
        0,
    )
    .1;
    let sequences: Vec<_> = events["receipts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["sequence"].as_u64().unwrap())
        .collect();
    assert_eq!(sequences, [1, 2, 3, 4]);
}

#[tokio::test(flavor = "current_thread")]
async fn slow_peer_setup_keeps_timer_live_and_cancelled_reservation_inert() {
    use std::time::Duration;
    let f = Fixture::new();
    let mut journal = PreviewJournal::open(&f.state, JournalMode::Create, Some(&f.root)).unwrap();
    let (enter, entered) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let (done, completed) = tokio::sync::oneshot::channel();
    {
        let operation = plan_preview(&mut journal, &f.root, f.input(), move |_| {
            enter.send(()).unwrap();
            let released = wait.recv_timeout(Duration::from_secs(3)).is_ok();
            done.send(released).unwrap();
            std::future::pending()
        });
        tokio::pin!(operation);
        tokio::select! {
            _=&mut operation=>panic!("peer must remain pending"),
            status=entered=>status.unwrap(),
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    release.send(()).unwrap();
    assert!(completed.await.unwrap());
    let replay = plan_preview(&mut journal, &f.root, f.input(), |_| async {
        panic!("cancelled intent must not resend")
    })
    .await
    .unwrap();
    assert!(matches!(
        replay,
        Response::Refusal {
            reason: Refusal::PlanningPending,
            ..
        }
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn deadline_includes_blocking_peer_setup_and_preserves_receipt() {
    use std::time::Duration;
    let f = Fixture::new();
    let mut journal = PreviewJournal::open(&f.state, JournalMode::Create, Some(&f.root)).unwrap();
    let (enter, entered) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let (done, completed) = tokio::sync::oneshot::channel();
    {
        let operation = plan_preview(&mut journal, &f.root, f.input(), move |_| {
            enter.send(()).unwrap();
            done.send(wait.recv_timeout(Duration::from_secs(5)).is_ok())
                .unwrap();
            std::future::pending()
        });
        tokio::pin!(operation);
        tokio::select! { _=&mut operation=>panic!("setup pending"), status=entered=>status.unwrap() }
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(181)).await;
        assert!(matches!(
            operation.await.unwrap(),
            Response::Refusal {
                reason: Refusal::PlanningTimeout,
                ..
            }
        ));
    }
    release.send(()).unwrap();
    assert!(completed.await.unwrap());
    tokio::time::resume();
    let replay = plan_preview(&mut journal, &f.root, f.input(), |_| async {
        panic!("duplicate dispatch")
    })
    .await
    .unwrap();
    assert!(matches!(
        replay,
        Response::Refusal {
            reason: Refusal::PlanningTimeout,
            ..
        }
    ));
}

#[tokio::test]
async fn writer_contention_cannot_reserve_after_planning_expiry() {
    let f = Fixture::new();
    let mut journal = PreviewJournal::open(&f.state, JournalMode::Create, Some(&f.root)).unwrap();
    let manifest = fs::read_to_string(&f.manifest)
        .unwrap()
        .replace("180000", "800");
    fs::write(&f.manifest, manifest).unwrap();
    let lock = f.database();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    let result = plan_preview(&mut journal, &f.root, f.input(), |_| async {
        panic!("no dispatch")
    })
    .await;
    lock.execute_batch("ROLLBACK").unwrap();
    assert!(matches!(result, Err(Refusal::PlanningTimeout)));
    drop(journal);
    let _reopened = PreviewJournal::open(&f.state, JournalMode::Create, Some(&f.root)).unwrap();
    assert_eq!(
        lock.query_row("SELECT count(*) FROM preview_events", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}
