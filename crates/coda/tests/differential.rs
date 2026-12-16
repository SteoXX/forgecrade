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

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod crash {
    use super::*;
    use std::collections::{BTreeSet, VecDeque};
    use std::fs::{File, TryLockError};
    use std::io;
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::process::ExitStatusExt;
    use std::path::Path;
    use std::process::Stdio;
    use std::time::Duration;

    use forgecrade_preview::ExecutionRole;
    use rustix::fs::{Mode, OFlags, open};
    use tokio::process::Command;

    async fn available() -> bool {
        let available = forgecrade_runtime::probe_check_support().await;
        assert!(
            available || std::env::var_os("FORGECRADE_REQUIRE_CODA_SANDBOX").is_none(),
            "a qualified Coda sandbox is required for this test run"
        );
        if !available {
            eprintln!("Coda process-kill tests require native Linux sandbox support.");
        }
        available
    }

    fn host_lock_path() -> io::Result<PathBuf> {
        let uid = fs::metadata("/proc/self")?.uid();
        Ok(PathBuf::from(format!("/tmp/forgecrade-m17-qa-{uid}.lock")))
    }

    fn host_lock(path: &Path) -> TestResult<File> {
        Ok(File::from(open(
            path,
            OFlags::CREATE | OFlags::NOFOLLOW | OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?))
    }

    fn descendants(root: u32) -> Vec<u32> {
        let mut pending = VecDeque::from([root]);
        let mut seen = BTreeSet::from([root]);
        let mut found = Vec::new();
        while let Some(pid) = pending.pop_front() {
            if found.len() >= 128 {
                break;
            }
            let Ok(tasks) = fs::read_dir(format!("/proc/{pid}/task")) else {
                continue;
            };
            for task in tasks.flatten() {
                let Ok(children) = fs::read_to_string(task.path().join("children")) else {
                    continue;
                };
                for child in children
                    .split_ascii_whitespace()
                    .filter_map(|text| text.parse::<u32>().ok())
                {
                    if seen.insert(child) {
                        pending.push_back(child);
                        found.push(child);
                    }
                }
            }
        }
        found
    }

    fn command_line(pid: u32) -> Vec<String> {
        fs::read(format!("/proc/{pid}/cmdline"))
            .unwrap_or_default()
            .split(|byte| *byte == 0)
            .filter_map(|field| std::str::from_utf8(field).ok())
            .map(str::to_owned)
            .collect()
    }

    /// The kernel start time avoids mistaking a reused PID for the old sandbox.
    #[derive(Debug, Eq, PartialEq)]
    struct Identity {
        pid: u32,
        started: String,
    }

    impl Identity {
        fn active(pid: u32) -> Option<Self> {
            let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            let (_, values) = stat.rsplit_once(')')?;
            let mut fields = values.split_ascii_whitespace();
            if matches!(fields.next()?, "Z" | "X" | "x") {
                return None;
            }
            let started = fields.nth(18)?.to_owned();
            Some(Self { pid, started })
        }

        fn still_alive(&self) -> bool {
            Self::active(self.pid).as_ref() == Some(self)
        }
    }

    fn arguments(command: &mut Command, fixture: &Fixture, tape: &Path) {
        command
            .arg("plan-run")
            .arg(&fixture.state)
            .arg(&fixture.root)
            .arg(fixture.key.run_id.as_str())
            .arg(fixture.key.revision.to_string())
            .arg(fixture.plan.as_str())
            .arg(tape);
    }

    #[tokio::test]
    async fn killed_during_real_qa_releases_sandbox_and_consumes_authority_once() -> TestResult {
        if !available().await {
            return Ok(());
        }
        let mut fixture = Fixture::prepare(CodaCase::Q2).await?;
        // Limit the fault to the synthetic fixture's first visible unit suite.
        // The check intentionally remains active until the controller is killed.
        let first = fixture
            .tape
            .nodes
            .first_mut()
            .ok_or("missing first author")?;
        let visible = first
            .edits
            .iter_mut()
            .find(|edit| edit.path.as_str() == "test/select.test.mjs")
            .ok_or("missing test file")?;
        visible.text.push_str("\ntest('hold this synthetic control', async () => {\n  await new Promise(resolve => setTimeout(resolve, 10000))\n})\n");
        let tape = fixture._temp.path().join("tape.json");
        fs::write(&tape, serde_json::to_vec(&fixture.tape)?)?;
        let mut command = Command::new(env!("CARGO_BIN_EXE_forgecrade-coda"));
        arguments(&mut command, &fixture, &tape);
        let mut coordinator = command
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let pid = coordinator.id().ok_or("coordinator without PID")?;

        let (lease_owner, payload) = tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                if coordinator.try_wait()?.is_some() {
                    return Err(io::Error::other(
                        "coordinator exited before the real check started",
                    ));
                }
                for child in descendants(pid) {
                    let argv = command_line(child);
                    let leased = argv
                        .first()
                        .is_some_and(|program| program.ends_with("/bwrap"))
                        && argv.windows(2).any(|pair| pair == ["--sync-fd", "0"]);
                    if !leased {
                        continue;
                    }
                    if let Some(payload) = descendants(child).into_iter().find_map(|process| {
                        let argv = command_line(process);
                        (argv
                            .first()
                            .is_some_and(|program| program.ends_with("/node"))
                            && argv.iter().any(|arg| arg == "--test"))
                        .then(|| Identity::active(process))
                        .flatten()
                    }) {
                        return Ok((child, payload));
                    }
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await??;
        assert!(payload.still_alive());
        let file = host_lock(&host_lock_path()?)?;
        assert!(matches!(file.try_lock(), Err(TryLockError::WouldBlock)));
        // A separate QA cannot start while the live namespace has the lease.
        assert!(descendants(pid).contains(&lease_owner));

        coordinator.start_kill()?;
        let exit = coordinator.wait().await?;
        assert_eq!(exit.signal(), Some(9));
        let _competitor = tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                match file.try_lock() {
                    Ok(()) => return Ok(file),
                    Err(TryLockError::WouldBlock) => {
                        tokio::time::sleep(Duration::from_millis(2)).await
                    }
                    Err(TryLockError::Error(error)) => return Err(error),
                }
            }
        })
        .await??;
        assert!(
            !payload.still_alive(),
            "QA lease released while its original Node payload was alive"
        );

        let before = forgecrade_coda::status(&fixture.state, &fixture.key).await?;
        let Some(last) = before.events.last() else {
            return Err("missing check intent".into());
        };
        assert!(
            matches!(last.event, ExecutionEvent::CheckIntent { .. }),
            "{:?}",
            last.event
        );
        assert!(before.candidate_sha.is_none());
        let after = forgecrade_coda::reconcile(&fixture.state, &fixture.root, &fixture.key).await?;
        assert_eq!(after.status, ExecutionStatus::Paused);
        assert_eq!(after.reason, Some(ExecutionReason::UnknownResult));
        assert_eq!(after.events.len(), before.events.len() + 1);
        assert_eq!(&after.events[..before.events.len()], before.events);
        assert_eq!(
            after
                .events
                .iter()
                .filter(|row| matches!(row.event, ExecutionEvent::Authorize { .. }))
                .count(),
            1
        );
        let repeated = execute(
            &fixture.state,
            &fixture.root,
            &fixture.key,
            &fixture.plan,
            fixture.tape.clone(),
            CancellationToken::new(),
        )
        .await?;
        assert_eq!(repeated, after);
        visible_tape_change_is_refused(&mut fixture).await?;
        assert_eq!(
            Repository::inspect(&fixture.project)?.head("main")?,
            "4cdd925db90822d92c7e1d12800a21e671c6b4d6"
        );
        Ok(())
    }

    async fn visible_tape_change_is_refused(fixture: &mut Fixture) -> TestResult {
        let first = fixture
            .tape
            .nodes
            .first_mut()
            .ok_or("missing first author")?;
        let edit = first.edits.first_mut().ok_or("missing edit")?;
        edit.text.push('\n');
        assert_eq!(
            execute(
                &fixture.state,
                &fixture.root,
                &fixture.key,
                &fixture.plan,
                fixture.tape.clone(),
                CancellationToken::new()
            )
            .await,
            Err(Refusal::DigestMismatch)
        );
        Ok(())
    }

    #[tokio::test]
    async fn recovery_after_aggregate_receipts_confirms_only_matching_candidate_evidence()
    -> TestResult {
        if !available().await {
            return Ok(());
        }
        let fixture = Fixture::prepare(CodaCase::Q2).await?;
        let database = fixture.state.join("preview.sqlite");
        let checkpoint = fs::read(&database)?;
        let wal = fixture.state.join("preview.sqlite-wal");
        let checkpoint_wal = match fs::read(&wal) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let result = execute(
            &fixture.state,
            &fixture.root,
            &fixture.key,
            &fixture.plan,
            fixture.tape.clone(),
            CancellationToken::new(),
        )
        .await?;
        assert_eq!(result.status, ExecutionStatus::QaPassed);
        let candidate = result
            .candidate_sha
            .as_ref()
            .ok_or("missing verified candidate")?;
        let aggregate = result
            .events
            .iter()
            .find_map(|row| match row.event {
                ExecutionEvent::Reserve {
                    attempt_id,
                    role: ExecutionRole::Aggregate,
                    ..
                } => Some(attempt_id),
                _ => None,
            })
            .ok_or("missing aggregate reservation")?;
        let workspace = fixture
            .state
            .join(format!("dag-{}", canonical_digest(&fixture.key)?))
            .join("repo");
        let repo = Repository::inspect(&workspace)?;
        let reference = format!("refs/forgecrade/attempts/{aggregate}");
        assert_eq!(repo.exact_ref(&reference)?, candidate.as_str());

        // Preserve the Git artifacts and reconstruct two copies of the precise
        // checkpoint just before Finish. The public journal writer keeps its normal
        // transactional and validation rules active for the replayed events.
        let events = &result.events[..result.events.len() - 1];
        for changed_digest in [false, true] {
            // All connections are closed here. Rebuild the transient WAL index from
            // the checkpoint's own WAL, never from the completed run's sidecars.
            for path in [&wal, &fixture.state.join("preview.sqlite-shm")] {
                match fs::remove_file(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            fs::write(&database, &checkpoint)?;
            if let Some(bytes) = &checkpoint_wal {
                fs::write(&wal, bytes)?;
            }
            let mut journal =
                PreviewJournal::open(&fixture.state, JournalMode::Execute, Some(&fixture.root))?;
            for row in events {
                let mut event = row.event.clone();
                if changed_digest
                    && let ExecutionEvent::CheckReceipt {
                        attempt_id,
                        ref mut check,
                        ..
                    } = event
                    && attempt_id == aggregate
                    && check.check_id.as_str() == "legacy"
                {
                    check.suite_digest =
                        Digest::from_bytes(b"synthetic mismatched aggregate receipt");
                }
                journal.change_execution(&fixture.key, Some(&fixture.plan), |_| Ok(Some(event)))?;
            }
            drop(journal);

            let before = forgecrade_coda::status(&fixture.state, &fixture.key).await?;
            assert_eq!(before.status, ExecutionStatus::Running);
            assert!(matches!(before.events.last().map(|row| &row.event),
                Some(ExecutionEvent::Settle { attempt_id, passed: true, .. }) if *attempt_id == aggregate
            ));
            let observed =
                forgecrade_coda::reconcile(&fixture.state, &fixture.root, &fixture.key).await?;
            assert_eq!(&observed.events[..before.events.len()], before.events);
            assert_eq!(observed.events.len(), before.events.len() + 1);
            if changed_digest {
                assert_eq!(observed.status, ExecutionStatus::Paused);
                assert_eq!(observed.reason, Some(ExecutionReason::UnknownResult));
                assert!(observed.candidate_sha.is_none());
            } else {
                assert_eq!(observed.status, ExecutionStatus::QaPassed);
                assert_eq!(observed.reason, Some(ExecutionReason::Completed));
                assert_eq!(observed.candidate_sha.as_ref(), Some(candidate));
            }
            let replay = execute(
                &fixture.state,
                &fixture.root,
                &fixture.key,
                &fixture.plan,
                fixture.tape.clone(),
                CancellationToken::new(),
            )
            .await?;
            assert_eq!(replay, observed);
            assert_eq!(repo.exact_ref(&reference)?, candidate.as_str());
        }
        Ok(())
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
#[ignore = "requires Linux sandbox and trusted system Node"]
async fn alternate_node_runs_both_cases_and_rejects_mismatched_pin() -> TestResult {
    use std::process::Command;
    if std::env::var_os("FORGECRADE_CODA_INVALID_PIN_TEST").is_some() {
        assert_eq!(forgecrade_runtime::coda_node_identity().await, None);
        return Ok(());
    }
    let dir = tempdir()?;
    let node = dir.path().join("node");
    fs::copy("/usr/bin/node", &node)?;
    let identity = forgecrade_runtime::coda_node_identity()
        .await
        .ok_or("missing system node")?;
    let pin = identity.rsplit('/').nth(1).ok_or("missing hash")?;
    for (valid, pin) in [(true, pin), (false, "incorrect")] {
        let mut command = Command::new(std::env::current_exe()?);
        command
            .env("FORGECRADE_CODA_NODE", &node)
            .env("FORGECRADE_CODA_NODE_SHA256", pin)
            .arg("--exact");
        if valid {
            command.arg("legacy_q1_q2_candidates_and_redacted_receipts_match");
        } else {
            command.env("FORGECRADE_CODA_INVALID_PIN_TEST", "1").args([
                "--ignored",
                "alternate_node_runs_both_cases_and_rejects_mismatched_pin",
            ]);
        }
        let output = command.output()?;
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    }
    Ok(())
}
