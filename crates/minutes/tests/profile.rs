#[cfg(target_os = "linux")]
use forgecrade_domain::Choice;
use forgecrade_minutes::{Minutes, MinutesError, MinutesStatus};

#[test]
fn registration_is_durable_and_preserves_intentional_original_draft()
-> Result<(), Box<dyn std::error::Error>> {
    let area = tempfile::tempdir()?;
    let root = area.path().join("minutes");
    let minutes = Minutes::open(&root)?;
    assert_eq!(minutes.view().status, MinutesStatus::Empty);
    let registered = minutes.register()?;
    assert_eq!(registered.status, MinutesStatus::Registered);
    let repo = root.join("repo");
    let draft = std::fs::read(repo.join("format.mjs"))?;
    let index = std::fs::read(repo.join(".git/index"))?;
    assert!(draft.ends_with(b"// Local draft\n"));
    let reopened = Minutes::open(&root)?;
    assert_eq!(reopened.register()?, registered);
    assert_eq!(std::fs::read(repo.join("format.mjs"))?, draft);
    assert_eq!(std::fs::read(repo.join(".git/index"))?, index);
    Ok(())
}

#[tokio::test]
async fn existing_lease_and_cancel_prevent_execution() -> Result<(), Box<dyn std::error::Error>> {
    let area = tempfile::tempdir()?;
    let root = area.path().join("minutes");
    let minutes = Minutes::open(&root)?;
    let project = minutes.register()?.project.ok_or(MinutesError::State)?;
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(root.join("minutes.lock"))?;
    lock.try_lock().map_err(std::io::Error::from)?;
    assert!(matches!(
        minutes.start(project, Default::default()).await,
        Err(MinutesError::Busy)
    ));
    // A concurrent Git child can retain a duplicate until exec. End the test lease explicitly.
    lock.unlock()?;
    drop(lock);
    let cancel = tokio_util::sync::CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        minutes.start(project, cancel).await,
        Err(MinutesError::Interrupted)
    ));
    assert_eq!(minutes.view().status, MinutesStatus::Registered);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Linux, Bubblewrap user namespaces, prlimit and system Node"]
#[cfg(target_os = "linux")]
async fn verified_decision_publishes_once_and_reopen_reads_proof()
-> Result<(), Box<dyn std::error::Error>> {
    assert!(forgecrade_runtime::probe_check_support().await);
    let area = tempfile::tempdir()?;
    let root = area.path().join("minutes");
    let repo = root.join("repo");
    let minutes = Minutes::open(&root)?;
    let project = minutes.register()?.project.ok_or(MinutesError::State)?;
    let original = std::fs::read(repo.join("format.mjs"))?;
    let index = std::fs::read(repo.join(".git/index"))?;
    let ready = minutes.start(project, Default::default()).await?;
    assert_eq!(ready.status, MinutesStatus::Review, "{ready:?}");
    let gate = ready.gate.ok_or(MinutesError::State)?;
    let reopened = Minutes::open(&root)?;
    assert_eq!(reopened.start(project, Default::default()).await?, ready);
    let mut stale = gate;
    stale.expires_at += 1;
    assert!(matches!(
        reopened
            .decide(stale, Choice::Approve, Default::default())
            .await,
        Err(MinutesError::Stale)
    ));
    let delivered = reopened
        .decide(gate, Choice::Approve, Default::default())
        .await?;
    assert_eq!(delivered.status, MinutesStatus::Delivered, "{delivered:?}");
    assert_eq!(delivered.gate, None);
    assert_eq!(delivered.evidence, ready.evidence);
    assert_eq!(
        reopened
            .decide(gate, Choice::Approve, Default::default())
            .await?,
        delivered
    );
    assert_eq!(std::fs::read(repo.join("format.mjs"))?, original);
    assert_eq!(std::fs::read(repo.join(".git/index"))?, index);
    assert!(matches!(
        reopened
            .decide(gate, Choice::Reject, Default::default())
            .await,
        Err(MinutesError::Stale)
    ));

    // Simulate an uncertain receipt by removing the sole ref from the temporary
    // fixture. Replay must preserve the decision and avoid another Git effect.
    let reference = repo.join(".git").join(forgecrade_minutes::DESTINATION);
    std::fs::remove_file(&reference)?;
    assert_eq!(reopened.view().status, MinutesStatus::Uncertain);
    assert_eq!(
        reopened
            .decide(gate, Choice::Approve, Default::default())
            .await?
            .status,
        MinutesStatus::Uncertain
    );
    assert!(!reference.exists());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Linux, Bubblewrap user namespaces, prlimit and system Node"]
#[cfg(target_os = "linux")]
async fn original_drift_withdraws_gate_while_preserving_review_evidence()
-> Result<(), Box<dyn std::error::Error>> {
    assert!(forgecrade_runtime::probe_check_support().await);
    let area = tempfile::tempdir()?;
    let root = area.path().join("minutes");
    let minutes = Minutes::open(&root)?;
    let project = minutes.register()?.project.ok_or(MinutesError::State)?;
    let ready = minutes.start(project, Default::default()).await?;
    let gate = ready.gate.ok_or(MinutesError::State)?;
    std::fs::write(root.join("repo/format.mjs"), "// Changed local draft")?;
    let invalidated = minutes.view();
    assert_eq!(invalidated.status, MinutesStatus::Invalidated);
    assert_eq!(invalidated.evidence, ready.evidence);
    assert_eq!(invalidated.gate, None);
    assert!(matches!(
        minutes
            .decide(gate, Choice::Approve, Default::default())
            .await,
        Err(MinutesError::Stale)
    ));
    assert!(
        !root
            .join("repo/.git")
            .join(forgecrade_minutes::DESTINATION)
            .exists()
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Linux, Bubblewrap user namespaces, prlimit and system Node"]
#[cfg(target_os = "linux")]
async fn archived_legacy_decision_is_read_only_and_confirms_exact_ref()
-> Result<(), Box<dyn std::error::Error>> {
    let area = tempfile::tempdir()?;
    let root = area.path().canonicalize()?.join("minutes");
    let fixture = Minutes::open(&root)?;
    let project = fixture.register()?.project.ok_or(MinutesError::State)?;
    let ready = fixture.start(project, Default::default()).await?;
    let gate = ready.gate.ok_or(MinutesError::State)?;
    let evidence = ready.evidence.ok_or(MinutesError::State)?;
    assert_eq!(
        fixture
            .decide(gate, Choice::Approve, Default::default())
            .await?
            .status,
        MinutesStatus::Delivered,
    );
    legacy_files(&root, gate, &evidence, true)?;
    let before = std::fs::read(root.join("decision.json"))?;
    let observed = fixture.view();
    assert_eq!(observed.status, MinutesStatus::Delivered);
    assert_eq!(observed.evidence, Some(evidence));
    assert_eq!(observed.gate, None);
    assert_eq!(std::fs::read(root.join("decision.json"))?, before);
    assert!(!root.join("rust-journal-v1.json").exists());
    Ok(())
}

#[cfg(target_os = "linux")]
fn legacy_files(
    root: &std::path::Path,
    gate: forgecrade_minutes::MinutesGate,
    evidence: &forgecrade_minutes::MinutesEvidence,
    delivered: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    use serde_json::json;
    use std::os::unix::fs::MetadataExt;
    let project = gate.project;
    let repo = root.join("repo");
    let inode = std::fs::metadata(&repo)?.ino().to_string();
    let review_at = gate.expires_at - forgecrade_domain::APPROVAL_LIFETIME_MS;
    let author = json!({
        "projectId": "fixture",
        "threadId": "author",
        "runId": "author-turn",
        "worktree": "author-checkout",
        "inputSha": project.base,
        "startedAt": review_at - 10,
        "completedAt": review_at - 5,
    });
    let reviewer = json!({
        "projectId": "fixture",
        "threadId": "reviewer",
        "runId": "review-turn",
        "worktree": "reviewer-checkout",
        "inputSha": gate.candidate,
        "startedAt": review_at - 4,
        "completedAt": review_at,
    });
    let legacy = [
        (
            "registry.json",
            json!({
                "run": project.run, "base": project.base, "repo": repo, "inode": inode,
            }),
        ),
        (
            "start.json",
            json!({
                "action": "start", "run": project.run, "base": project.base,
                "request": forgecrade_minutes::REQUEST, "criterion": forgecrade_minutes::CRITERION,
                "command": forgecrade_minutes::COMMAND,
            }),
        ),
        (
            "evidence.json",
            json!({
                "candidate": evidence.candidate, "diff": evidence.diff,
                "exit": evidence.exit, "output": evidence.output,
                "implementation": author,
            }),
        ),
        ("review.json", json!({"turn": reviewer, "pass": true})),
        (
            "gate.json",
            json!({
                "run": project.run, "base": project.base, "candidate": gate.candidate,
                "expiresAt": gate.expires_at, "destination": forgecrade_minutes::DESTINATION,
            }),
        ),
        (
            "decision.json",
            json!({
                "action": "approve", "run": project.run, "base": project.base, "candidate": gate.candidate,
                "expiresAt": gate.expires_at, "destination": forgecrade_minutes::DESTINATION, "at": review_at,
            }),
        ),
    ];
    // Exercise the read-only compatibility path with only the old journal in a
    // freshly made temporary fixture. The original delivery ref is still exact.
    std::fs::remove_file(root.join("rust-journal-v1.json"))?;
    for (name, value) in legacy {
        if !delivered && name == "decision.json" {
            continue;
        }
        std::fs::write(root.join(name), serde_json::to_vec(&value)?)?;
    }

    if delivered {
        return Ok(());
    }
    let receipts = root.join("t3-receipts");
    std::fs::create_dir(&receipts)?;
    for (role, turn, sha, output) in [
        ("minutes", author, project.base, "DONE".to_owned()),
        (
            "inspect",
            reviewer,
            gate.candidate,
            format!("APPROVE {}", gate.candidate),
        ),
    ] {
        let key = format!("{}-{role}", project.run);
        std::fs::write(
            receipts.join(format!("{key}.intent")),
            json!({"key":key,"sha":sha,"version":1,"dispatchVersion":2,"model":"gpt-6-luna"})
                .to_string(),
        )?;
        std::fs::write(
            receipts.join(format!("{key}.receipt")),
            json!({"turn":turn,"output":output}).to_string(),
        )?;
        let tree = root
            .join(role)
            .join("t3-runtime/worktrees/repo")
            .join(turn["worktree"].as_str().ok_or("worktree")?);
        std::fs::create_dir_all(tree.parent().ok_or("parent")?)?;
        let git = |args: &[&str]| -> Result<Vec<u8>, Box<dyn std::error::Error>> {
            let result = std::process::Command::new("/usr/bin/git")
                .current_dir(&repo)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .args(["-c", "core.hooksPath=/dev/null"])
                .args(args)
                .output()?;
            if !result.status.success() {
                return Err("synthetic checkout".into());
            }
            Ok(result.stdout)
        };
        git(&[
            "worktree",
            "add",
            "-b",
            &format!("factory/{}/{role}", project.run),
            tree.to_str().ok_or("tree")?,
            sha.as_str(),
        ])?;
        if role == "minutes" {
            for name in ["format.mjs", "format.test.mjs"] {
                std::fs::write(
                    tree.join(name),
                    git(&["show", &format!("{}:{name}", gate.candidate)])?,
                )?;
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires Linux, Bubblewrap user namespaces, prlimit and system Node"]
async fn original_legacy_gate_requires_explicit_binding_and_unchanged_trees()
-> Result<(), Box<dyn std::error::Error>> {
    let area = tempfile::tempdir()?;
    let root = area.path().canonicalize()?.join("minutes");
    let fixture = Minutes::open(&root)?;
    let project = fixture.register()?.project.ok_or("registration")?;
    let ready = fixture.start(project, Default::default()).await?;
    let gate = ready.gate.ok_or("gate")?;
    legacy_files(&root, gate, &ready.evidence.ok_or("qa")?, false)?;
    assert!(fixture.view().gate.is_none());
    assert!(
        fixture
            .decide(gate, Choice::Approve, Default::default())
            .await
            .is_err()
    );
    let copy = area.path().join("copy");
    let restored = Minutes::open(&copy)?;
    for file in ["registry", "start", "evidence", "review", "gate"] {
        let name = format!("{file}.json");
        std::fs::copy(root.join(&name), copy.join(&name))?;
    }
    assert!(restored.reassociate(project).is_err());
    let bound = fixture.clone().reassociate(project)?;
    assert_eq!(bound.view().gate, Some(gate));
    let path = root.join("inspect/t3-runtime/worktrees/repo/reviewer-checkout/format.mjs");
    let bytes = std::fs::read(&path)?;
    std::fs::write(&path, "// drift")?;
    assert!(
        bound
            .decide(gate, Choice::Approve, Default::default())
            .await
            .is_err()
    );
    assert!(!root.join("decision.json").exists());
    std::fs::write(&path, bytes)?;
    assert!(bound.view().gate.is_none());
    let rebound = fixture.reassociate(project)?;
    assert_eq!(
        rebound
            .decide(gate, Choice::Approve, Default::default())
            .await?
            .status,
        MinutesStatus::Delivered
    );
    let decision = std::fs::read(root.join("decision.json"))?;
    for session in [&rebound, &Minutes::open(&root)?] {
        assert_eq!(
            session
                .decide(gate, Choice::Approve, Default::default())
                .await?
                .status,
            MinutesStatus::Delivered
        );
        assert!(
            session
                .decide(gate, Choice::Reject, Default::default())
                .await
                .is_err()
        );
    }
    assert!(
        rebound
            .decide(gate, Choice::Reject, Default::default())
            .await
            .is_err()
    );
    assert_eq!(std::fs::read(root.join("decision.json"))?, decision);
    Ok(())
}
