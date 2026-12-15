#![cfg(target_os = "linux")]

use forgecrade_domain::{AttemptId, OperationId, ProjectAction, RunId};
use forgecrade_git::Repository;
use forgecrade_observer::{ObserverRequest, Reason, observe_worker};
use forgecrade_persistence::Store;
use serde_json::{Value, json};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

fn git(path: &Path, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
    let output = Command::new("/usr/bin/git")
        .current_dir(path)
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "synthetic git {:?}: {}",
            args[0],
            String::from_utf8_lossy(&output.stderr)
        ))
        .into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn write_json(path: &Path, value: &Value) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::write(path, serde_json::to_vec(value)?)?;
    Ok(())
}

#[tokio::test]
async fn verifies_legacy_author_commit_and_detects_worktree_and_receipt_drift()
-> Result<(), Box<dyn std::error::Error>> {
    verify(false).await
}

#[tokio::test]
#[ignore = "requires Linux Bubblewrap user namespaces and temporary overlay support"]
async fn recovers_missing_receipt_through_native_read_only_overlay()
-> Result<(), Box<dyn std::error::Error>> {
    verify(true).await
}

async fn verify(reconstruct: bool) -> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let root = temp.path().canonicalize()?;
    let state = root.join("state");
    let projects = root.join("projects");
    let source = projects.join("Text");
    std::fs::create_dir(&state)?;
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700))?;
    std::fs::create_dir_all(&source)?;
    git(&source, &["init", "-q", "--template=", "-b", "main"])?;
    std::fs::write(
        source.join("index.mjs"),
        b"export function format(value) { return value }\n",
    )?;
    std::fs::write(
        source.join("index.test.mjs"),
        b"// Add regression tests here.\n",
    )?;
    git(&source, &["add", "--", "index.mjs", "index.test.mjs"])?;
    git(&source, &["commit", "-qm", "Text seed"])?;
    let base = git(&source, &["rev-parse", "HEAD"])?;

    let source_info = Repository::inspect(&source)?;
    let scope = source_info.scope().parse()?;
    let mut store = Store::open(&state.join("state.sqlite"))?;
    let project = store
        .register_project(
            scope,
            "Text",
            source_info.identity().parse()?,
            OperationId::new(),
            1,
            Some(&source),
        )?
        .id;
    let run = RunId::new();
    let attempt = AttemptId::new();
    let selection = json!({"operations":["trim"],"files":["index.mjs","index.test.mjs"],"input":" Luna ","expected":"Luna"});
    let plan = json!({
        "binding":{"planner":2,"validator":2,"project":project,"run":run,"sha":base,"selection":selection,"source":"standard"},
        "parallel":2,"seconds":5,
        "nodes":[
            {"id":"trim","needs":[],"writes":["index.mjs"]},
            {"id":"examples","needs":[],"writes":["index.test.mjs"]},
            {"id":"qa","needs":["trim","examples"],"writes":[]},
            {"id":"review","needs":["qa"],"writes":[]},
        ],
    });
    let events = [
        json!({"action":"configure","key":OperationId::new(),"project":project,"version":1,"profile":"test"}),
        json!({"action":"start","key":run,"project":project,"version":2,"branch":"main","sha":base,
            "profile":"test","request":"Togli gli spazi esterni.","criteria":"Ottengo Luna.","question":"","priority":"normal","seconds":5}),
        json!({"action":"compose","key":OperationId::new(),"project":project,"version":3,"run":run,"sha":base,
            "selection":selection,"resolution":{"planner":2,"validator":2,"proposal":plan}}),
        json!({"action":"launch","key":OperationId::new(),"project":project,"version":4,"run":run,
            "sha":base,"mode":"t3","plan":plan}),
        json!({"action":"step","project":project,"run":run,
            "step":{"kind":"reserve","attempt":{"id":attempt,"task":"trim","number":1,"input":base,"parents":[base]}}}),
        json!({"action":"step","project":project,"run":run,"step":{"kind":"hold","reason":"ambiguous"}}),
    ];
    for (index, event) in events.into_iter().enumerate() {
        let event: ProjectAction = serde_json::from_value(event)?;
        store.append_project_event(scope, &event, u64::try_from(index)? + 100)?;
    }
    drop(store);

    let workflow = state.join("workflows").join(run.as_str());
    let repo = workflow.join("repo");
    std::fs::create_dir_all(&workflow)?;
    git(
        &workflow,
        &[
            "clone",
            "-q",
            "--no-local",
            source
                .to_str()
                .ok_or_else(|| io::Error::other("non-UTF8 fixture"))?,
            "repo",
        ],
    )?;
    git(&repo, &["remote", "remove", "origin"])?;
    let area = workflow.join(attempt.as_str());
    let worktrees = area.join("t3-runtime/worktrees/repo");
    std::fs::create_dir_all(&worktrees)?;
    let tree = worktrees.join("candidate");
    let branch = format!("factory/{attempt}/module");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-qb",
            &branch,
            tree.to_str()
                .ok_or_else(|| io::Error::other("non-UTF8 fixture"))?,
            &base,
        ],
    )?;
    std::fs::write(
        tree.join("index.mjs"),
        b"export function format(value) { return value.trim() }\n",
    )?;
    git(&tree, &["add", "--", "index.mjs"])?;
    let object_tree = git(&tree, &["write-tree"])?;
    let subject = format!("trim 1 {attempt}");
    let candidate = git(
        &tree,
        &["commit-tree", &object_tree, "-p", &base, "-m", &subject],
    )?;
    git(&tree, &["read-tree", &base])?;
    git(
        &repo,
        &[
            "update-ref",
            &format!("refs/forgecrade/attempts/{attempt}"),
            &candidate,
        ],
    )?;

    let receipts = workflow.join("t3-receipts");
    let intervals = area.join("intervals");
    std::fs::create_dir(&receipts)?;
    std::fs::create_dir(&intervals)?;
    let key = format!("{attempt}-module");
    let intent = json!({"version":1,"key":key,"sha":base,"model":"gpt-6-luna","dispatchVersion":2});
    let mut preflight = intent.clone();
    preflight["branch"] = json!(branch);
    write_json(&receipts.join(format!("{key}.intent")), &intent)?;
    write_json(&receipts.join(format!("{key}.preflight")), &preflight)?;
    write_json(
        &intervals.join("candidate.json"),
        &json!({"startedAt":200,"completedAt":201}),
    )?;
    std::fs::write(intervals.join("candidate.started"), "200")?;
    let receipt_path = receipts.join(format!("{key}.receipt"));
    let receipt = json!({
        "output":"DONE","turn":{"projectId":"project","threadId":"thread","runId":"turn",
            "worktree":"candidate","inputSha":base,"startedAt":200,"completedAt":201},
    });
    let request = ObserverRequest {
        state_dir: state.clone(),
        projects_dir: projects,
        project,
        run,
        attempt,
    };
    let before = std::fs::read(state.join("state.sqlite"))?;
    assert_eq!(
        observe_worker(&request, Default::default()).await.reason,
        Reason::TurnUnconfirmed
    );
    if reconstruct {
        use forgecrade_observer::{OverlayRuntime, observe_worker_with_overlay};

        let runtime = area.join("t3-runtime");
        let title = format!("forgecrade {key} {base}");
        let thread = json!({
            "projectId":"project", "threadId":"thread", "latestRunId":"turn",
            "title":title,
        });
        let mut detail_thread = thread.clone();
        let data = detail_thread
            .as_object_mut()
            .ok_or_else(|| io::Error::other("invalid fixture thread"))?;
        data.extend([
            ("providerInstanceId".to_owned(), json!("codex")),
            ("model".to_owned(), json!("gpt-6-luna")),
            ("runCount".to_owned(), json!(1)),
            ("pendingRequestCount".to_owned(), json!(0)),
            ("status".to_owned(), json!("completed")),
            ("branch".to_owned(), json!(branch)),
            ("worktreePath".to_owned(), json!(tree)),
        ]);
        let list = runtime.join("fixture-list.json");
        let detail = runtime.join("fixture-detail.json");
        write_json(&list, &json!([thread]))?;
        let mut wire = json!({
            "thread":detail_thread, "messages":[{"role":"assistant","runId":"turn","text":"DONE"}], "error":null,
        });
        write_json(&detail, &wire)?;

        let bundle = root.join("bundle");
        std::fs::create_dir(&bundle)?;
        let binary = bundle.join("t3");
        let compiled = Command::new("rustc")
            .args(["--edition=2024", "-o"])
            .arg(&binary)
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/t3_fixture.rs"))
            .status()?;
        assert!(compiled.success());
        let config = OverlayRuntime {
            t3_binary: binary,
            helper: Path::new(env!("CARGO_BIN_EXE_forgecrade-observer")).canonicalize()?,
        };
        let observed = observe_worker_with_overlay(&request, &config, Default::default()).await;
        assert_eq!(observed.reason, Reason::EvidenceVerified, "{observed:?}");
        assert_eq!(
            observed.commit.map(|sha| sha.to_string()).as_deref(),
            Some(candidate.as_str())
        );
        assert!(!receipt_path.exists());
        assert!(!runtime.join("overlay-only").exists());
        assert!(!runtime.join("worktrees/should-remain-readonly").exists());
        assert!(!repo.join(".git/should-remain-readonly").exists());

        let socket = runtime.join("unexpected.sock");
        use std::os::fd::AsRawFd;
        let runtime_dir = std::fs::File::open(&runtime)?;
        // /proc/self/fd keeps the synthetic socket address short enough for sun_path.
        let listener = std::os::unix::net::UnixListener::bind(format!(
            "/proc/self/fd/{}/unexpected.sock",
            runtime_dir.as_raw_fd()
        ))?;
        assert_eq!(
            observe_worker_with_overlay(&request, &config, Default::default())
                .await
                .reason,
            Reason::TurnUnconfirmed,
        );
        assert!(!receipt_path.exists());
        drop(listener);
        std::fs::remove_file(socket)?;

        wire["thread"]["status"] = json!("running");
        write_json(&detail, &wire)?;
        let pending = observe_worker_with_overlay(&request, &config, Default::default()).await;
        assert_eq!(pending.reason, Reason::TurnPending);
        assert!(pending.commit.is_none());
        assert!(!receipt_path.exists());

        // Rechecking a stored receipt against the saved T3 state detects a
        // conflicting turn instead of trusting or overwriting the old receipt.
        wire["thread"]["status"] = json!("completed");
        let mut wrong_receipt = receipt.clone();
        wrong_receipt["turn"]["runId"] = json!("different-turn");
        write_json(&receipt_path, &wrong_receipt)?;
        write_json(&detail, &wire)?;
        assert_eq!(
            observe_worker_with_overlay(&request, &config, Default::default())
                .await
                .reason,
            Reason::TurnUnconfirmed,
        );
        assert_eq!(
            std::fs::read(&receipt_path)?,
            serde_json::to_vec(&wrong_receipt)?
        );
    }
    write_json(&receipt_path, &receipt)?;
    let observed = observe_worker(&request, Default::default()).await;
    assert_eq!(observed.reason, Reason::EvidenceVerified, "{observed:?}");
    assert_eq!(
        observed.commit.map(|sha| sha.to_string()).as_deref(),
        Some(candidate.as_str())
    );
    std::fs::write(tree.join("index.mjs"), b"unexpected change")?;
    assert_eq!(
        observe_worker(&request, Default::default()).await.reason,
        Reason::WorkUnconfirmed
    );
    assert_eq!(std::fs::read(state.join("state.sqlite"))?, before);
    assert_eq!(std::fs::read(receipt_path)?, serde_json::to_vec(&receipt)?);
    Ok(())
}
