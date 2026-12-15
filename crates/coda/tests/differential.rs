use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use forgecrade_coda::{CodaCase, coda_inputs, execute, seed_coda};
use forgecrade_git::Repository;
use forgecrade_preview::{
    CheckStatus, Digest, ExecutionEvent, ExecutionReason, ExecutionStatus, ExecutionTape,
    JournalMode, Outcome, PeerReply, Plan, PlanNode, PreviewId, PreviewInput, PreviewJournal,
    PreviewKey, Refusal, canonical_digest, plan_preview,
};
use tempfile::{TempDir, tempdir};
use tokio_util::sync::CancellationToken;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Fixture {
    _temp: TempDir,
    root: PathBuf,
    state: PathBuf,
    project: PathBuf,
    key: PreviewKey,
    plan: Digest,
    tape: ExecutionTape,
}

impl Fixture {
    async fn prepare(case: CodaCase) -> TestResult<Self> {
        let temp = tempdir()?;
        let path = temp.path().canonicalize()?;
        let root = path.join("projects");
        fs::create_dir(&root)?;
        let state = path.join("state");
        let project = root.join("Coda");
        let sha = seed_coda(&project)?;
        assert_eq!(sha.as_str(), "4cdd925db90822d92c7e1d12800a21e671c6b4d6");
        let key = PreviewKey {
            run_id: PreviewId::try_from("offline-coda")?,
            revision: 1,
        };
        let project_id = PreviewId::try_from("Coda")?;
        let case_inputs = coda_inputs(case, &key, &project_id).await?;
        let brief = canonical_digest(&case_inputs.brief)?;
        let manifest = canonical_digest(&case_inputs.manifest)?;
        let input = PreviewInput::new(case_inputs.brief, case_inputs.manifest, brief, manifest)?;
        let (nodes, tape) = match case {
            CodaCase::Q1 => (
                include_str!("fixtures/q1-nodes.json"),
                include_str!("fixtures/q1-tape.json"),
            ),
            CodaCase::Q2 => (
                include_str!("fixtures/q2-nodes.json"),
                include_str!("fixtures/q2-tape.json"),
            ),
        };
        let nodes: Vec<PlanNode> = serde_json::from_str(nodes)?;
        let tape: ExecutionTape = serde_json::from_str(tape)?;
        let mut journal = PreviewJournal::open(&state, JournalMode::Create, Some(&root))?;
        plan_preview(&mut journal, &root, input, move |packet| async move {
            let plan = Plan::propose(&packet.context, packet.context.limits, nodes);
            Ok(PeerReply::propose(packet.context_digest, plan))
        })
        .await?;
        let prior = journal.lookup(&key)?.ok_or(Refusal::UnknownPreview)?;
        let Some(Outcome::Proposal {
            plan_digest: plan, ..
        }) = prior.outcome
        else {
            return Err(Refusal::PlanBinding.into());
        };
        let at = u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis())?;
        journal.confirm(&root, &key, &plan, at)?;
        Ok(Self {
            _temp: temp,
            root,
            state,
            project,
            key,
            plan,
            tape,
        })
    }
}

/// Compares the baseline's exact candidate SHA and per-stage outcomes for a parallel
/// topology with a join and a serial topology using different paths and criteria.
#[tokio::test]
async fn legacy_q1_q2_candidates_and_redacted_receipts_match() -> TestResult {
    let available = cfg!(all(target_os = "linux", target_arch = "x86_64"))
        && forgecrade_runtime::probe_check_support().await;
    for (case, expected, vectors) in [
        (CodaCase::Q1, "25738abed76f487289a72ce2dd75ebf04e2d0bf6", 10),
        (CodaCase::Q2, "8cdd907bf9a78b94f41c218897e44343f1ef3a29", 9),
    ] {
        let fixture = Fixture::prepare(case).await?;
        let result = execute(
            &fixture.state,
            &fixture.root,
            &fixture.key,
            &fixture.plan,
            fixture.tape.clone(),
            CancellationToken::new(),
        )
        .await;
        if !available {
            assert_eq!(result.map(|_| ()), Err(Refusal::ExecutionUnavailable));
            eprintln!("Coda QA dependency unavailable. Verified fail-closed execution only.");
            continue;
        }
        let result = result?;
        assert_eq!(
            result.reason,
            Some(ExecutionReason::Completed),
            "{:?}",
            result.events
        );
        assert_eq!(result.status, ExecutionStatus::QaPassed);
        assert_eq!(
            result.candidate_sha.as_ref().map(|sha| sha.as_str()),
            Some(expected)
        );
        assert_eq!(result.events.len(), 34);
        let counts = result.events.iter().filter(|row| matches!(row.event,
            ExecutionEvent::CheckReceipt { ref check, .. } if check.status == CheckStatus::Pass
        )).count();
        assert_eq!(counts, 6);
        let original = Repository::inspect(&fixture.project)?;
        assert_eq!(
            original.head("main")?,
            "4cdd925db90822d92c7e1d12800a21e671c6b4d6"
        );
        let repo = fixture
            .state
            .join(format!("dag-{}", canonical_digest(&fixture.key)?))
            .join("repo");
        let receipt = forgecrade_coda::sealed_check(
            case,
            &repo,
            result
                .candidate_sha
                .as_ref()
                .ok_or(Refusal::UnknownPreview)?,
            CancellationToken::new(),
        )
        .await?;
        assert_eq!(
            (receipt.status, receipt.passed, receipt.total),
            (CheckStatus::Pass, Some(vectors), Some(vectors))
        );
        let replay = execute(
            &fixture.state,
            &fixture.root,
            &fixture.key,
            &fixture.plan,
            fixture.tape.clone(),
            CancellationToken::new(),
        )
        .await?;
        assert_eq!(replay, result);
    }
    Ok(())
}

#[tokio::test]
async fn abandoned_authority_with_no_confirmed_qa_pauses_without_redispatch() -> TestResult {
    if !cfg!(target_os = "linux") {
        return Ok(());
    }
    let fixture = Fixture::prepare(CodaCase::Q1).await?;
    let at = u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis())?;
    let mut journal =
        PreviewJournal::open(&fixture.state, JournalMode::Execute, Some(&fixture.root))?;
    let peer = canonical_digest(&fixture.tape)?;
    journal.change_execution(&fixture.key, Some(&fixture.plan), |_| {
        Ok(Some(ExecutionEvent::Authorize {
            at,
            owner: uuid::Uuid::new_v4(),
            operator_digest: Digest::from_bytes(b"synthetic operator"),
            plan_digest: fixture.plan.clone(),
            peer_digest: peer,
            expires_at: at + 120_000,
            aggregate_checks: ["unit", "cli", "legacy"]
                .into_iter()
                .map(PreviewId::try_from)
                .collect::<Result<_, _>>()?,
        }))
    })?;
    journal.change_execution(&fixture.key, Some(&fixture.plan), |_| {
        Ok(Some(ExecutionEvent::Reserve {
            at,
            attempt_id: uuid::Uuid::new_v4(),
            role: forgecrade_preview::ExecutionRole::Setup,
            node_id: PreviewId::try_from("workspace")?,
            parent_shas: Vec::new(),
        }))
    })?;
    drop(journal);

    let result = forgecrade_coda::reconcile(&fixture.state, &fixture.root, &fixture.key).await?;
    assert_eq!(result.status, ExecutionStatus::Paused);
    assert_eq!(result.reason, Some(ExecutionReason::UnknownResult));
    assert_eq!(result.events.len(), 3);
    assert!(result.candidate_sha.is_none());
    let replay = execute(
        &fixture.state,
        &fixture.root,
        &fixture.key,
        &fixture.plan,
        fixture.tape.clone(),
        CancellationToken::new(),
    )
    .await?;
    assert_eq!(replay, result);
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn stop_during_real_qa_lock_wait_never_launches_a_check() -> TestResult {
    use rustix::fs::{Mode, OFlags, open};
    use std::fs::File;
    use std::os::unix::fs::MetadataExt;
    use std::time::Duration;

    if !cfg!(target_arch = "x86_64") || !forgecrade_runtime::probe_check_support().await {
        eprintln!("Coda QA dependency unavailable. Stop-under-lock needs native Linux sandbox.");
        return Ok(());
    }
    let fixture = Fixture::prepare(CodaCase::Q2).await?;
    let uid = fs::metadata("/proc/self")?.uid();
    let lease = File::from(open(
        format!("/tmp/forgecrade-m17-qa-{uid}.lock"),
        OFlags::CREATE | OFlags::NOFOLLOW | OFlags::RDONLY | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?);
    let lease = tokio::task::spawn_blocking(move || {
        lease.lock()?;
        Ok::<_, std::io::Error>(lease)
    })
    .await??;
    let (state, root, key, plan, tape) = (
        fixture.state.clone(),
        fixture.root.clone(),
        fixture.key.clone(),
        fixture.plan.clone(),
        fixture.tape.clone(),
    );
    let run = tokio::spawn(async move {
        execute(&state, &root, &key, &plan, tape, CancellationToken::new()).await
    });
    let observed = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let current = forgecrade_coda::status(&fixture.state, &fixture.key).await;
            if let Ok(result) = current
                && result.events.iter().any(|entry| {
                    matches!(&entry.event,
                    ExecutionEvent::Commit { paths, .. } if !paths.is_empty())
                })
            {
                return result;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    assert_eq!(observed.status, ExecutionStatus::Running);
    let stopping = forgecrade_coda::stop(&fixture.state, &fixture.key).await?;
    assert_eq!(stopping.status, ExecutionStatus::Stopping);
    let stopped = tokio::time::timeout(Duration::from_secs(10), run).await???;
    assert_eq!(stopped.status, ExecutionStatus::Stopped);
    assert!(stopped.events.iter().all(|entry| !matches!(
        &entry.event,
        ExecutionEvent::CheckIntent { .. } | ExecutionEvent::CheckReceipt { .. }
    )));
    drop(lease);
    assert_eq!(
        forgecrade_coda::reconcile(&fixture.state, &fixture.root, &fixture.key).await?,
        stopped,
    );
    Ok(())
}

#[tokio::test]
async fn stop_on_preview_without_authorization_leaves_the_sqlite_file_unchanged() -> TestResult {
    let fixture = Fixture::prepare(CodaCase::Q1).await?;
    let database = fixture.state.join("preview.sqlite");
    let before = fs::read(&database)?;
    assert_eq!(
        forgecrade_coda::stop(&fixture.state, &fixture.key).await,
        Err(Refusal::ExecutionUnavailable)
    );
    assert_eq!(fs::read(database)?, before);
    Ok(())
}
