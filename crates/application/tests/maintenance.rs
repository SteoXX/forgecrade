//! Operator commands against disposable fixture state and SQLite copies.

use std::{
    path::Path,
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

use forgecrade_persistence::{
    FixtureBinding, FixtureObservation, FixtureProject, FixtureStart, FixtureStatus, FixtureTask,
    ObservationStatus, Store,
};
use serde_json::{Value, json};

const BASE: &str = "c8f73ab000000000000000000000000000000000";
const RUN: &str = "run-048";

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn private_state(directory: &tempfile::TempDir) -> TestResult<std::path::PathBuf> {
    let path = directory.path().join("private state");
    forgecrade_platform::private_directory().create(&path)?;
    Ok(path)
}

fn command(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_forgecrade-maintenance"));
    command.arg("--state-dir").arg(root);
    command
}

fn invoke(root: &Path, args: &[&str], input: Option<&Value>, status: i32) -> TestResult<Value> {
    let mut command = command(root);
    command
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(input) = input {
        let mut child = command.stdin(Stdio::piped()).spawn()?;
        let mut stdin = child.stdin.take().ok_or("linked child stdin missing")?;
        serde_json::to_writer(&mut stdin, input)?;
        drop(stdin);
        let output = child.wait_with_output()?;
        if output.status.code() != Some(status) {
            let response: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
            let category = response["reason"]
                .as_str()
                .filter(|s| {
                    matches!(
                        *s,
                        "invalid_input"
                            | "stale_decision"
                            | "storage"
                            | "uncertain"
                            | "busy"
                            | "state_unavailable"
                            | "evidence_unavailable"
                            | "outside_fixture"
                    )
                })
                .unwrap_or("unknown");
            let choice = input["choice"]
                .as_str()
                .filter(|c| matches!(*c, "approve" | "reject"))
                .unwrap_or("none");
            let phase = if args == ["plan-decision"] {
                "plan-decision"
            } else {
                "maintenance"
            };
            return Err(format!(
                "phase={phase} choice={choice} category={category} exit={:?} expected={status}",
                output.status.code()
            )
            .into());
        }
        assert!(output.stderr.is_empty());
        Ok(serde_json::from_slice(&output.stdout)?)
    } else {
        let output = command.stdin(Stdio::null()).output()?;
        assert_eq!(
            output.status.code(),
            Some(status),
            "unexpected maintenance status"
        );
        assert!(output.stderr.is_empty());
        Ok(serde_json::from_slice(&output.stdout)?)
    }
}

fn request() -> TestResult<FixtureStart> {
    Ok(FixtureStart {
        project_id: FixtureProject::AtlasDemo,
        run_id: RUN.into(),
        base_sha: BASE.parse()?,
        key: "maintenance-fixture".into(),
        task: FixtureTask::ExportOrders,
    })
}

fn now() -> TestResult<u64> {
    Ok(u64::try_from(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
    )?)
}

#[test]
fn inspect_reads_bank_without_starting_or_seeding() -> TestResult {
    let directory = tempfile::tempdir()?;
    let state = private_state(&directory)?;
    let root = state.as_path();
    let database = root.join("forgecrade.sqlite");
    let mut store = Store::open(&database)?;
    store.fixture_request(&request()?, now()?)?;
    drop(store);

    let observed = invoke(root, &["inspect"], None, 0)?;
    assert_eq!(observed["projectId"], "atlas-demo");
    assert_eq!(observed["runs"][0]["status"], "queued");
    assert_eq!(observed["runs"][0]["runId"], RUN);
    assert_eq!(observed["events"].as_array().map(Vec::len), Some(1));
    assert!(observed["runs"][0].get("binding").is_none());
    assert!(!root.join("atlas.sqlite").exists());
    assert!(!root.join("atlas-demo-run-048.json").exists());

    let projection = Store::open(&database)?.fixture_projection(FixtureProject::AtlasDemo)?;
    assert_eq!(projection.runs[0].status, FixtureStatus::Queued);
    assert_eq!(projection.runs[0].version, 1);
    Ok(())
}

#[test]
fn decision_replays_one_consumed_gate_and_hides_provider_metadata() -> TestResult {
    let directory = tempfile::tempdir()?;
    let state = private_state(&directory)?;
    let root = state.as_path();
    let database = root.join("forgecrade.sqlite");
    let mut store = Store::open(&database)?;
    let now = now()?;
    let initial = store.fixture_request(&request()?, now)?;
    let reserved = store
        .fixture_claim(&initial, now)?
        .ok_or("unclaimed fixture")?;
    let run = store
        .fixture_reconcile(
            &reserved,
            FixtureObservation::Observed {
                binding: FixtureBinding {
                    thread_id: "mcp:4bbde303-73da-4c59-a12f-f80040021377".into(),
                    runtime_run_id: "fd7f24a0966949ff8d58259d0a823895".into(),
                },
                status: ObservationStatus::Completed,
            },
            now,
        )?
        .current;
    let approval = run.approval.ok_or("fixture gate missing")?;
    drop(store);

    let original = invoke(root, &["inspect"], None, 0)?;
    assert_eq!(
        original["runs"][0]["approval"]["id"],
        approval.id.to_string()
    );
    assert!(original["runs"][0].get("binding").is_none());
    let decision = json!({
        "projectId": "atlas-demo",
        "runId": RUN,
        "baseSha": BASE,
        "approvalId": approval.id,
        "actor": "local-reviewer",
        "action": "record-result",
        "key": "commit-exact-result",
        "choice": "approve"
    });

    let mut out_of_scope = decision.clone();
    out_of_scope["projectId"] = json!("lumen-demo");
    let rejected = invoke(root, &["decision"], Some(&out_of_scope), 2)?;
    assert_eq!(rejected["reason"], "outside_fixture");
    let mut wrong_base = decision.clone();
    wrong_base["baseSha"] = json!("f".repeat(40));
    let rejected = invoke(root, &["decision"], Some(&wrong_base), 2)?;
    assert_eq!(rejected["reason"], "stale_decision");

    let committed = invoke(root, &["decision"], Some(&decision), 0)?;
    assert_eq!(committed["status"], "completed");
    assert_eq!(committed["version"], 4);
    assert!(committed.get("binding").is_none());
    assert_eq!(invoke(root, &["decision"], Some(&decision), 0)?, committed);

    let after = invoke(root, &["inspect"], None, 0)?;
    let audit = after["events"].as_array().ok_or("audit is not an array")?;
    assert_eq!(audit.len(), 4);
    assert_eq!(audit[0]["kind"], "approved");
    assert_eq!(audit[0]["actor"], "local-reviewer");
    assert!(!after.to_string().contains("4bbde303"));
    assert!(!after.to_string().contains(root.to_string_lossy().as_ref()));
    Ok(())
}

#[test]
fn verification_and_archive_report_only_safe_metadata() -> TestResult {
    let directory = tempfile::tempdir()?;
    let state = private_state(&directory)?;
    let root = state.as_path();
    let check = invoke(root, &["backup-check"], None, 0)?;
    assert_eq!(check["schemaVersion"], 5);
    assert_eq!(check["projects"], 0);
    assert_eq!(check["sha256"].as_str().map(str::len), Some(64));
    let snapshot = invoke(root, &["snapshot", "local"], None, 0)?;
    let digest = snapshot["digest"]
        .as_str()
        .ok_or("archive digest missing")?;
    assert_eq!(digest.len(), 64);
    assert_eq!(snapshot["repositories"], 0);
    let restored = invoke(root, &["restore", "local", digest], None, 0)?;
    assert_eq!(restored["digest"], digest);
    assert_eq!(restored["projects"], 0);
    assert_eq!(restored["unresolved"], 0);
    assert!(restored.get("folder").is_none());
    assert!(
        !restored
            .to_string()
            .contains(root.to_string_lossy().as_ref())
    );
    let refused = invoke(root, &["restore", "local", "not-a-digest"], None, 2)?;
    assert_eq!(refused["reason"], "invalid_input");
    let audit = invoke(root, &["plan-audit"], None, 0)?;
    assert_eq!(audit, json!([]));
    Ok(())
}

#[test]
fn invalid_command_is_rejected_before_opening_the_state() -> TestResult {
    let directory = tempfile::tempdir()?;
    let unused = directory.path().join("unopened");
    assert_eq!(
        invoke(&unused, &["snapshot", "t3"], None, 2)?["reason"],
        "invalid_input"
    );
    let invalid = json!({"command": "private text must never leave the request"});
    let refused = invoke(&unused, &["decision"], Some(&invalid), 2)?;
    assert_eq!(refused["reason"], "invalid_input");
    assert!(!unused.exists());
    assert!(!refused.to_string().contains("private text"));
    Ok(())
}

#[test]
fn an_open_desktop_allows_observation_but_retains_exclusive_maintenance() -> TestResult {
    let directory = tempfile::tempdir()?;
    let state = private_state(&directory)?;
    let owner = forgecrade_platform::Instance::acquire(&state)?;
    let outcome = invoke(&state, &["snapshot", "local"], None, 75)?;
    assert_eq!(outcome["reason"], "state_unavailable");
    assert!(!state.join("forgecrade.sqlite").exists());
    let mut store = Store::open(&state.join("forgecrade.sqlite"))?;
    store.fixture_request(&request()?, now()?)?;
    let first = invoke(&state, &["inspect"], None, 0)?;
    assert_eq!(first["events"].as_array().map(Vec::len), Some(1));
    assert_eq!(invoke(&state, &["plan-audit"], None, 0)?, json!([]));
    assert_eq!(invoke(&state, &["inspect"], None, 0)?, first);
    drop(store);
    drop(owner);
    assert_eq!(invoke(&state, &["inspect"], None, 0)?, first);
    Ok(())
}

#[test]
fn diagnostics_leave_an_authorized_pending_receipt_and_the_active_journal_unchanged() -> TestResult
{
    use forgecrade_application::{
        CheckProfile, CommandScope, Digest, IntakeRequest, IntakeStatus, OperationId, Priority,
        Profile, ProjectAction,
    };

    let directory = tempfile::tempdir()?;
    let state = private_state(&directory)?;
    let live_db = state.join("forgecrade.sqlite");
    let archive = invoke(&state, &["snapshot", "local"], None, 0)?;
    let digest = archive["digest"].as_str().ok_or("archive digest missing")?;

    let mut store = Store::open(&live_db)?;
    let root = Digest::from_bytes([1; 32]);
    let identity = Digest::from_bytes([2; 32]);
    let at = now()?;
    let project = store
        .register_project(root, "Pending", identity, OperationId::new(), at, None)?
        .id;
    let scope = |version| CommandScope {
        key: OperationId::new(),
        project,
        version,
    };
    store.append_project_event(
        root,
        &ProjectAction::Configure {
            scope: scope(1),
            profile: Profile::Test,
        },
        at,
    )?;
    let branch = "main".to_owned().try_into()?;
    let sha = BASE.parse()?;
    let view = store
        .append_project_event(
            root,
            &ProjectAction::Start {
                scope: scope(2),
                request: IntakeRequest {
                    branch,
                    sha,
                    profile: Profile::Test,
                    request: "Synthetic request".into(),
                    criteria: "Verify synthetic output".into(),
                    question: String::new(),
                    priority: Priority::Normal,
                    seconds: 5,
                },
            },
            at,
        )?
        .into_value();
    let run = view.runs[0].id;
    let approval = scope(3);
    store.append_project_event(
        root,
        &ProjectAction::Authorize {
            scope: approval,
            run,
            sha,
            profile: CheckProfile::Test,
        },
        at,
    )?;
    drop(store);

    let receipt = state.join(format!("forgecrade.sqlite.check-{}.json", approval.key));
    let bytes = serde_json::to_vec(&json!({
        "action": "result",
        "root": root,
        "project": project,
        "run": run,
        "sha": sha,
        "authorization": approval.key,
        "result": {"exit": 0, "durationMs": 51, "outcome": "passed"}
    }))?;
    std::fs::write(&receipt, &bytes)?;
    let before = std::fs::read(&live_db)?;
    assert_eq!(invoke(&state, &["inspect"], None, 0)?["runs"], json!([]));
    assert_eq!(invoke(&state, &["plan-audit"], None, 0)?, json!([]));
    assert_eq!(
        invoke(&state, &["restore", "local", digest], None, 0)?["projects"],
        0
    );
    assert_eq!(std::fs::read(&receipt)?, bytes);
    assert_eq!(std::fs::read(&live_db)?, before);
    assert!(!state.join("invoice.sqlite").exists());
    assert!(!state.join("atlas.sqlite").exists());
    let latest = Store::open(&live_db)?.read_project(root, project)?;
    assert_eq!(latest.runs[0].status, IntakeStatus::Checking);
    Ok(())
}

#[test]
fn archive_restore_does_not_depend_on_the_active_sqlite_file() -> TestResult {
    let directory = tempfile::tempdir()?;
    let state = private_state(&directory)?;
    let archive = invoke(&state, &["snapshot", "local"], None, 0)?;
    let digest = archive["digest"].as_str().ok_or("archive digest missing")?;
    let database = state.join("forgecrade.sqlite");
    assert!(!database.exists());
    std::fs::create_dir(&database)?;
    // A live session cannot open this path. Restoration uses only the archive.
    assert_eq!(
        invoke(&state, &["restore", "local", digest], None, 0)?["digest"],
        digest
    );
    assert!(database.is_dir());
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn planner_cli_retains_limits_and_replays_controls() -> TestResult {
    let dir = tempfile::tempdir()?;
    let root = private_state(&dir)?;
    let limits = json!({"concurrency":2,"turns":5,"durationMs":300000});
    let seed = invoke(&root, &["seed"], None, 0)?;
    assert_eq!(invoke(&root, &["seed"], None, 0)?, seed);
    let plan = invoke(&root, &["plan-start"], Some(&limits), 0)?;
    assert_eq!(plan["seed"]["limits"], limits);
    let mut pause = json!({"run":plan["seed"]["run"],"actor":"local-reviewer","key":"bb598bee-d45d-42e5-b311-54f074effa07","action":"pause"});
    {
        use forgecrade_persistence::{StoreError, TaskCommand};
        let mut writer = Store::open(&root.join("forgecrade.sqlite"))?;
        let result = writer.task_command(
            &TaskCommand::Register {
                key: "synthetic-lock",
            },
            1,
            |_| {
                invoke(&root, &["plan-control"], Some(&pause), 75)
                    .map_err(|_| StoreError::Conflict("unexpected CLI output"))?;
                Err(StoreError::Conflict("release test lock"))
            },
        );
        assert!(matches!(
            result,
            Err(StoreError::Conflict("release test lock"))
        ));
    }
    let mut invalid = pause.clone();
    invalid["action"] = json!("resume");
    let before = invoke(&root, &["plan-audit"], None, 0)?;
    assert_eq!(
        invoke(&root, &["plan-control"], Some(&invalid), 2)?["reason"],
        "stale_decision"
    );
    assert_eq!(invoke(&root, &["plan-audit"], None, 0)?, before);
    let paused = invoke(&root, &["plan-control"], Some(&pause), 0)?;
    assert_eq!(paused["paused"], true);
    assert_eq!(invoke(&root, &["plan-control"], Some(&pause), 0)?, paused);
    pause["action"] = json!("cancel");
    invoke(&root, &["plan-control"], Some(&pause), 2)?;
    let audit = invoke(&root, &["plan-audit"], None, 0)?;
    assert_eq!(audit.as_array().unwrap().last().unwrap()["detail"], "pause");
    let event = audit.as_array().unwrap().last().unwrap();
    assert_eq!(event["command"]["action"], "pause");
    assert_eq!(event["command"]["key"], pause["key"]);
    for (action, key) in [
        ("resume", "bb598bee-d45d-42e5-b311-54f074effa08"),
        ("cancel", "bb598bee-d45d-42e5-b311-54f074effa09"),
    ] {
        pause["action"] = json!(action);
        pause["key"] = json!(key);
        invoke(&root, &["plan-control"], Some(&pause), 0)?;
        let audit = invoke(&root, &["plan-audit"], None, 0)?;
        assert_eq!(
            audit.as_array().unwrap().last().unwrap()["command"]["action"],
            action
        );
    }
    let other = tempfile::tempdir()?;
    let reduced = json!({"concurrency":1,"turns":1,"durationMs":300000});
    let other_root = private_state(&other)?;
    let limited = invoke(&other_root, &["plan-start"], Some(&reduced), 0)?;
    assert_eq!(limited["limit"], "turns");
    let audit = invoke(&other_root, &["plan-audit"], None, 0)?;
    assert!(
        audit
            .as_array()
            .ok_or("missing budget events")?
            .iter()
            .any(|event| event["detail"] == "turns" && event["reason"] == "turns")
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn planner_audit_preserves_choices_and_excludes_gate_payloads() -> TestResult {
    for choice in ["approve", "reject"] {
        let dir = tempfile::tempdir()?;
        let root = private_state(&dir)?;
        let plan = invoke(&root, &["plan"], None, 0)?;
        assert_eq!(
            plan["status"], "awaiting_approval",
            "phase=plan choice={choice}"
        );
        assert!(
            plan["gate"]["id"].is_string(),
            "phase=plan choice={choice} category=missing_gate"
        );
        let decision = json!({"gate":plan["gate"], "choice":choice});
        let outcome = invoke(&root, &["plan-decision"], Some(&decision), 0)?;
        assert_eq!(
            outcome["status"],
            if choice == "approve" {
                "integrated"
            } else {
                "rejected"
            },
            "phase=terminal choice={choice}"
        );
        let audit = invoke(&root, &["plan-audit"], None, 0)?;
        let events = audit.as_array().ok_or("missing audit events")?;
        assert_eq!(events[0]["run"], plan["seed"]["run"]);
        assert_eq!(events[0]["baseSha"], plan["seed"]["baseSha"]);
        assert!(events.iter().any(|e| e["jobs"].is_array()
            && e["lease"]["token"].is_number()
            && e["lease"].get("pid").is_none()));
        assert!(
            events.iter().any(
                |e| e["reviews"][0]["sha"].is_string() && e["reviews"][0].get("turn").is_none()
            )
        );
        assert!(
            events
                .iter()
                .any(|e| e["gateId"] == plan["gate"]["id"]
                    && e["sources"] == plan["gate"]["sources"])
        );
        if choice == "approve" {
            assert_eq!(
                events.last().ok_or("integrated")?["sha"],
                outcome["integratedSha"]
            );
        }
        assert_eq!(
            events
                .iter()
                .filter(|event| event["detail"] == choice
                    && event["decision"]["choice"] == choice
                    && event["decision"]["gateId"] == plan["gate"]["id"])
                .count(),
            1
        );
        assert!(
            events
                .iter()
                .all(|event| event.get("gate").is_none() && event.get("actor").is_none())
        );
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn single_database_backup_refuses_to_omit_dedicated_invoice_history() -> TestResult {
    use forgecrade_application::{AppError, Client, Command as Action};
    let temp = tempfile::tempdir()?;
    let root = private_state(&temp)?;
    let plan = invoke(&root, &["plan"], None, 0)?;
    assert!(!plan["gate"].is_null());
    let audit = invoke(&root, &["plan-audit"], None, 0)?;
    assert_eq!(
        invoke(&root, &["backup-check"], None, 0)?["invoiceEvents"],
        audit.as_array().unwrap().len()
    );
    let primary = root.join("forgecrade.sqlite");
    let dedicated = root.join("invoice.sqlite");
    std::fs::rename(&primary, &dedicated)?;
    let _wal = Store::open(&dedicated)?;
    let _primary = Store::open(&primary)?;
    assert_eq!(
        invoke(&root, &["backup-check"], None, 2)?["reason"],
        "full_archive_required"
    );
    let client = Client::open_at(root.clone()).await?;
    let folder = tempfile::tempdir()?;
    assert!(matches!(
        client
            .execute(Action::Backup(folder.path().to_owned()))
            .await,
        Err(AppError::FullArchiveRequired)
    ));
    assert_eq!(folder.path().read_dir()?.count(), 0);
    assert_eq!(invoke(&root, &["plan-audit"], None, 0)?, audit);
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn control_only_cli_shares_a_reserved_wave_with_an_open_desktop() -> TestResult {
    use forgecrade_application::{
        Client,
        invoice::{self, PlanEvent},
    };
    let seed_dir = tempfile::tempdir()?;
    let seed = private_state(&seed_dir)?;
    let plan = invoke(&seed, &["plan"], None, 0)?;
    let events = Store::open(&seed.join("forgecrade.sqlite"))?.invoice_events::<PlanEvent>()?;
    assert!(matches!(events[1], PlanEvent::Reserved { .. }));
    let dir = tempfile::tempdir()?;
    let root = private_state(&dir)?;
    let mut store = Store::open(&root.join("forgecrade.sqlite"))?;
    // Freeze the driver exactly after the first committed wave reservation.
    store.update_invoice(|_| Ok(events[..2].to_vec()), invoice::validate_history)?;
    let desktop = Client::open_at(root.clone()).await?;
    let before = desktop
        .invoice_snapshot()
        .await?
        .ok_or("missing reservation")?;
    assert!(before.lease.is_some());
    invoke(&root, &["plan"], None, 75)?;
    for (action, key) in [
        ("pause", "bb598bee-d45d-42e5-b311-54f074effa08"),
        ("cancel", "bb598bee-d45d-42e5-b311-54f074effa09"),
    ] {
        let control =
            json!({"run":plan["seed"]["run"],"actor":"local-reviewer","key":key,"action":action});
        let response = invoke(&root, &["plan-control"], Some(&control), 0)?;
        assert_eq!(
            invoke(&root, &["plan-control"], Some(&control), 0)?,
            response
        );
        let observed = desktop
            .invoice_snapshot()
            .await?
            .ok_or("missing controlled plan")?;
        assert_eq!(observed.turns, before.turns);
        if action == "pause" {
            assert!(observed.paused);
        } else {
            assert_eq!(observed.status, invoice::Status::Cancelling);
        }
    }
    assert_eq!(store.invoice_events::<PlanEvent>()?.len(), 4);
    assert!(!root.join("invoice/repo").exists());
    Ok(())
}

#[tokio::test]
async fn incomplete_and_legacy_history_never_open_operational_state() -> TestResult {
    use forgecrade_application::{AppError, Client};
    for marker in [forgecrade_platform::HISTORY_FENCE, "HISTORY.json"] {
        let arena = tempfile::tempdir()?;
        let root = private_state(&arena)?;
        std::fs::write(root.join(marker), b"1")?;
        assert!(matches!(
            Client::open_at(root.clone()).await,
            Err(AppError::HistoricalState)
        ));
        assert_eq!(
            invoke(&root, &["plan"], None, 2)?["reason"],
            "historical_state"
        );
        assert_eq!(root.read_dir()?.count(), 1);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn live_dispatcher_observes_cli_controls_before_second_wave() -> TestResult {
    use forgecrade_application::{
        Client,
        invoice::{Invoice, PlanEvent, Scenario, Status},
    };
    use std::sync::mpsc;
    for cancel in [false, true] {
        let dir = tempfile::tempdir()?;
        let root = private_state(&dir)?;
        let desktop = Client::open_at(root.clone()).await?;
        let database = root.join("forgecrade.sqlite");
        let fixture = Invoice::open(&database, &root.join("invoice"))?;
        let (send, recv) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            fixture.run_observed(Scenario::Standard, None, |plan| {
                if send.send(plan.clone()).is_ok() {
                    let _ = wait.recv_timeout(std::time::Duration::from_secs(5));
                }
            })
        });
        let first = recv.recv_timeout(std::time::Duration::from_secs(10))?;
        assert_eq!(first.status, Status::Reserved);
        assert!(!first.pending.is_empty());
        let action = if cancel { "cancel" } else { "pause" };
        let control = json!({"run":first.seed.run,"actor":"local-reviewer","key":"bb598bee-d45d-42e5-b311-54f074effa08","action":action});
        invoke(&root, &["plan-control"], Some(&control), 0)?;
        let live = desktop
            .invoice_snapshot()
            .await?
            .ok_or("missing dashboard")?;
        assert_eq!(live.paused, !cancel);
        assert_eq!(
            live.status,
            if cancel {
                Status::Cancelling
            } else {
                Status::Reserved
            }
        );
        release.send(())?;
        let done = worker.join().map_err(|_| "dispatcher failed")??;
        assert_eq!(done.turns, first.turns);
        assert_eq!(
            done.status,
            if cancel {
                Status::Cancelled
            } else {
                Status::Running
            }
        );
        assert_eq!(desktop.invoice_snapshot().await?, Some(done));
        assert_eq!(
            Store::open(&database)?
                .invoice_events::<PlanEvent>()?
                .iter()
                .filter(|e| matches!(e, PlanEvent::Reserved { .. }))
                .count(),
            1
        );
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn reopen_continues_only_the_unconsumed_invoice_resume() -> TestResult {
    use forgecrade_application::{
        Client,
        invoice::{Control, ControlAction, Invoice, Scenario, Status},
    };
    let dir = tempfile::tempdir()?;
    let root = private_state(&dir)?;
    let fixture = Invoice::open(&root.join("forgecrade.sqlite"), &root.join("invoice"))?;
    let paused = fixture.run_observed(Scenario::Standard, None, |plan| {
        fixture
            .control(Control::new(plan.seed.run, ControlAction::Pause))
            .unwrap();
    })?;
    assert!(paused.paused);
    let first = Client::open_at(root.clone()).await?;
    assert_eq!(first.invoice_snapshot().await?, Some(paused.clone()));
    drop(first);
    let resume = Control::new(paused.seed.run, ControlAction::Resume);
    fixture.control(resume)?;
    let client = Client::open_at(root.clone()).await?;
    let gate = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            let current = client.invoice_snapshot().await.unwrap().unwrap();
            assert_eq!(current.seed.run, paused.seed.run);
            if current.status == Status::AwaitingApproval {
                break current;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await?;
    assert_eq!(gate.turns, 5);
    assert_eq!(gate.status, Status::AwaitingApproval);
    let events = fixture.audit()?;
    assert!(matches!(
        client
            .invoice_control(Control::new(gate.seed.run, ControlAction::Resume))
            .await,
        Err(forgecrade_application::AppError::Stale)
    ));
    assert_eq!(fixture.audit()?, events);
    assert_eq!(client.invoice_control(resume).await?, Some(gate.clone()));
    drop(client);
    let next = Client::open_at(root).await?;
    assert_eq!(next.invoice_snapshot().await?, Some(gate));
    assert_eq!(events, fixture.audit()?);
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn closing_during_reopened_resume_retains_exact_reservation() -> TestResult {
    use forgecrade_application::{
        Client,
        invoice::{Control, ControlAction, Hold, Invoice, Scenario},
    };
    use std::{
        sync::{Arc, Mutex, mpsc},
        time::Duration,
    };
    let temp = tempfile::tempdir()?;
    let root = private_state(&temp)?;
    let engine = Invoice::open(&root.join("forgecrade.sqlite"), &root.join("invoice"))?;
    let paused = engine.run_observed(Scenario::Standard, None, |plan| {
        engine
            .control(Control::new(plan.seed.run, ControlAction::Pause))
            .unwrap();
    })?;
    engine.control(Control::new(paused.seed.run, ControlAction::Resume))?;
    let (release, latch) = mpsc::channel();
    let latch = Mutex::new(latch);
    let (entered, observed) = mpsc::channel();
    let client = Client::open_observed(
        root.clone(),
        Some(Arc::new(move |plan| {
            entered.send(plan.clone()).unwrap();
            latch
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10))
                .unwrap();
        })),
    )
    .await?;
    let active = observed.recv_timeout(Duration::from_secs(10))?;
    assert_eq!(active.pending, paused.next_wave()?);
    assert_eq!(active.turns, paused.turns + 2);
    assert_eq!(active.seed, paused.seed);
    assert_eq!(client.invoice_snapshot().await?, Some(active.clone()));
    drop(client);
    release.send(())?;
    tokio::time::timeout(Duration::from_secs(10), async {
        while engine.snapshot().unwrap().unwrap().lease.is_some() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await?;
    let held = engine.snapshot()?.ok_or("state")?;
    assert_eq!(held.hold, Some(Hold::Interrupted));
    assert_eq!(held.pending, active.pending);
    assert_eq!(held.turns, active.turns);
    assert_eq!(held.reviews, paused.reviews);
    assert_eq!(
        Client::open_at(root).await?.invoice_snapshot().await?,
        Some(held)
    );
    Ok(())
}
