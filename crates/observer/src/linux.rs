use crate::{
    ObserverReport, ObserverRequest, OverlayRuntime, Reason, overlay,
    snapshot::{Snapshot, bounded, canonical},
};
use forgecrade_domain::{
    ApprovalPhase, AttemptRecord, IntakeRun, PlanSource, Sha, WorkFile, WorkMode, WorkTask,
};
use forgecrade_git::{GitError, Repository};
use forgecrade_persistence::Store;
use forgecrade_t3::{DispatchVersion, TurnIntent, TurnReceipt};
use serde::Deserialize;
use sha1::{Digest, Sha1};
use std::io;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

const FILES: &[&str] = &["index.mjs", "index.test.mjs"];
const PROOF_BYTES: u64 = 4096;
const MAX_WAIT: Duration = Duration::from_secs(45);

#[derive(Deserialize)]
struct Preflight {
    #[serde(flatten)]
    intent: TurnIntent,
    branch: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Interval {
    started_at: u64,
    completed_at: u64,
}

fn json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, Reason> {
    let bytes = bounded(path, PROOF_BYTES)
        .ok()
        .flatten()
        .ok_or(Reason::TurnUnconfirmed)?;
    serde_json::from_slice(&bytes).map_err(|_| Reason::TurnUnconfirmed)
}

pub(crate) async fn observe(
    request: ObserverRequest,
    configuration: Option<OverlayRuntime>,
    cancel: CancellationToken,
) -> ObserverReport {
    let runtime = tokio::runtime::Handle::current();
    let token = cancel.child_token();
    let child_token = token.clone();
    let worker = tokio::task::spawn_blocking(move || {
        observe_locked(&request, configuration.as_ref(), &child_token, &runtime)
    });
    let reason = tokio::select! {
        biased;
        () = cancel.cancelled() => Err(Reason::Timeout),
        result = tokio::time::timeout(MAX_WAIT, worker) => result
            .map_err(|_| Reason::Timeout)
            .and_then(|joined| joined.map_err(|_| Reason::Unavailable))
            .and_then(|result| result),
    };
    token.cancel();
    reason.unwrap_or_else(ObserverReport::paused)
}

fn observe_locked(
    request: &ObserverRequest,
    configuration: Option<&OverlayRuntime>,
    cancel: &CancellationToken,
    runtime: &tokio::runtime::Handle,
) -> Result<ObserverReport, Reason> {
    let end = Instant::now() + MAX_WAIT;
    let snapshot = Snapshot::open(&request.state_dir)?;
    let result = observe_copy(request, configuration, &snapshot, end, cancel, runtime);
    snapshot.verify()?;
    result
}

fn observe_copy(
    request: &ObserverRequest,
    configuration: Option<&OverlayRuntime>,
    snapshot: &Snapshot,
    end: Instant,
    cancel: &CancellationToken,
    runtime: &tokio::runtime::Handle,
) -> Result<ObserverReport, Reason> {
    let mut store = Store::open(&snapshot.database()).map_err(|_| Reason::SnapshotUnavailable)?;
    let entry = store
        .projects()
        .map_err(|_| Reason::Unavailable)?
        .into_iter()
        .find(|row| row.id == request.project)
        .ok_or(Reason::Unavailable)?;
    let root = entry.root.ok_or(Reason::Unavailable)?;
    let project = store
        .read_project(root, request.project)
        .map_err(|_| Reason::Unavailable)?;
    let run = project
        .runs
        .iter()
        .find(|row| row.id == request.run)
        .ok_or(Reason::Unavailable)?;
    let flow = run
        .workflow
        .as_ref()
        .filter(|flow| {
            flow.mode == WorkMode::T3
                && matches!(flow.phase, ApprovalPhase::Paused { gate: None, .. })
        })
        .ok_or(Reason::Unavailable)?;
    let binding = flow
        .plan
        .binding
        .as_ref()
        .filter(|plan| {
            plan.source == PlanSource::Standard
                && plan.selection.files == [WorkFile::Index, WorkFile::IndexTest]
                && plan.sha == run.sha()
        })
        .ok_or(Reason::Unavailable)?;
    let a = flow
        .attempts
        .iter()
        .find(|row| row.id == request.attempt && row.outcome.is_none())
        .filter(|row| !matches!(row.task, WorkTask::Qa | WorkTask::Review))
        .ok_or(Reason::Unavailable)?;
    let label = file_for(a.task);
    let intent = intent(a)?;
    canonical(&request.projects_dir).map_err(|_| Reason::IdentityChanged)?;
    let source_path = request.projects_dir.join(&entry.name);
    let source =
        Repository::inspect_before(&source_path, end).map_err(|_| Reason::IdentityChanged)?;
    if source.scope() != root.as_str()
        || entry.identity.map(|id| id.to_string()).as_deref() != Some(source.identity())
    {
        return Err(Reason::IdentityChanged);
    }
    let workflow = request
        .state_dir
        .join("workflows")
        .join(request.run.as_str());
    canonical(&workflow).map_err(|_| Reason::Unavailable)?;
    let repo = Repository::inspect_before(&workflow.join("repo"), end)
        .map_err(|_| Reason::IdentityChanged)?;
    verify_roots(&repo, &source, run)?;
    verify_prior(&workflow, &repo, run)?;

    let stored = archived_receipt(&workflow, &intent)?;
    let (observed, overlay_proof) = if let Some(configuration) = configuration {
        let (receipt, proof) =
            overlay::recover(configuration, &workflow, &intent, end, cancel, runtime)?;
        if stored.as_ref().is_some_and(|prior| prior != &receipt) {
            return Err(Reason::TurnUnconfirmed);
        }
        (receipt, Some(proof))
    } else {
        (stored.clone().ok_or(Reason::TurnUnconfirmed)?, None)
    };
    let turn = observed.turn();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Reason::Timeout)?
        .as_millis();
    if observed.output() != "DONE"
        || turn.input_sha() != a.input.as_str()
        || turn.started_at() < a.started_at
        || turn.completed_at() < turn.started_at()
        || u128::from(turn.completed_at()) > now
        || run
            .planning
            .as_ref()
            .and_then(|p| p.turn.as_ref())
            .is_some_and(|p| p.thread_id == turn.thread_id() || p.run_id == turn.run_id())
        || flow
            .attempts
            .iter()
            .filter_map(|row| row.outcome.as_ref()?.turn.as_ref())
            .any(|p| p.thread_id == turn.thread_id() || p.run_id == turn.run_id())
        || !binding
            .selection
            .files
            .iter()
            .any(|file| file.as_str() == label)
    {
        return Err(Reason::TurnUnconfirmed);
    }
    verify_interval(&workflow, &intent, &observed)?;

    let check = || -> Result<Sha, Reason> {
        if cancel.is_cancelled() || Instant::now() >= end {
            return Err(Reason::Timeout);
        }
        let tree = worktree(&workflow, &repo, &intent, &observed)?;
        let reference = format!("refs/forgecrade/attempts/{}", a.id);
        let candidate = match repo.exact_ref(&reference) {
            Ok(sha) => sha.parse::<Sha>().map_err(|_| Reason::WorkUnconfirmed)?,
            Err(GitError::Missing) => return Err(Reason::NoAttemptCommit),
            Err(_) => return Err(Reason::WorkUnconfirmed),
        };
        let input = a.input.as_str();
        let sha = candidate.as_str();
        if repo.parents(sha).map_err(|_| Reason::WorkUnconfirmed)? != [input]
            || repo
                .changed_paths(input, sha)
                .map_err(|_| Reason::WorkUnconfirmed)?
                != [label]
        {
            return Err(Reason::WorkUnconfirmed);
        }
        check_workspace(&tree, &repo, candidate)?;
        let expected = format!("{} {} {}", task_name(a.task), a.number, a.id);
        runtime.block_on(confirm_commit(repo.path(), candidate, &expected, cancel))?;
        Ok(candidate)
    };
    let candidate = check()?;
    verify_roots(&repo, &source, run)?;
    verify_prior(&workflow, &repo, run)?;
    snapshot.verify()?;
    if archived_receipt(&workflow, &intent)? != stored || check()? != candidate {
        return Err(Reason::WorkUnconfirmed);
    }
    verify_interval(&workflow, &intent, &observed)?;
    if let Some(proof) = overlay_proof {
        proof.verify(end, cancel)?;
    }
    Ok(ObserverReport {
        status: "paused",
        reason: Reason::EvidenceVerified,
        attempt: Some(a.id),
        commit: Some(candidate),
    })
}

fn verify_roots(repo: &Repository, source: &Repository, run: &IntakeRun) -> Result<(), Reason> {
    let base = run.sha();
    let standard = [
        b"export function format(value) { return value }\n".as_slice(),
        b"// Add regression tests here.\n",
    ];
    let private = if base.as_str() == "c9b654a8df01c7da6187ff3d49b3f9a807c4833f" {
        "pilot-base"
    } else {
        "main"
    };
    repo.require_local().map_err(|_| Reason::IdentityChanged)?;
    source
        .require_local()
        .map_err(|_| Reason::IdentityChanged)?;
    if source.head(run.branch.as_str()).ok().as_deref() != Some(base.as_str())
        || repo.head(private).ok().as_deref() != Some(base.as_str())
        || source.read_flat(base.as_str(), FILES).ok().as_deref()
            != Some(&standard.map(|bytes| bytes.to_vec()))
        || !matches!(
            source.exact_ref(&format!("refs/forgecrade/private/work/{}", run.id)),
            Err(GitError::Missing)
        )
    {
        return Err(Reason::IdentityChanged);
    }
    Ok(())
}

fn file_for(task: WorkTask) -> &'static str {
    if task == WorkTask::Examples {
        FILES[1]
    } else {
        FILES[0]
    }
}

fn task_name(task: WorkTask) -> &'static str {
    match task {
        WorkTask::Trim => "trim",
        WorkTask::Spaces => "spaces",
        WorkTask::Upper => "upper",
        WorkTask::Lower => "lower",
        WorkTask::Examples => "examples",
        WorkTask::Qa => "qa",
        WorkTask::Review => "review",
    }
}

fn intent(a: &AttemptRecord) -> Result<TurnIntent, Reason> {
    let role = match a.task {
        WorkTask::Examples => "examples",
        WorkTask::Review => "audit",
        _ => "module",
    };
    TurnIntent::new(
        &format!("{}-{role}", a.id),
        a.input.as_str(),
        DispatchVersion::Scoped,
    )
    .map_err(|_| Reason::TurnUnconfirmed)
}

fn archived_receipt(root: &Path, intent: &TurnIntent) -> Result<Option<TurnReceipt>, Reason> {
    let receipts = root.join("t3-receipts");
    canonical(&receipts).map_err(|_| Reason::TurnUnconfirmed)?;
    let key = intent.key();
    let recorded: TurnIntent = json(&receipts.join(format!("{key}.intent")))?;
    let preflight: Preflight = json(&receipts.join(format!("{key}.preflight")))?;
    if recorded != *intent || preflight.intent != *intent || preflight.branch != intent.branch() {
        return Err(Reason::TurnUnconfirmed);
    }
    bounded(&receipts.join(format!("{key}.receipt")), PROOF_BYTES)
        .map_err(|_| Reason::TurnUnconfirmed)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| Reason::TurnUnconfirmed))
        .transpose()
}

fn receipt(root: &Path, intent: &TurnIntent) -> Result<TurnReceipt, Reason> {
    archived_receipt(root, intent)?.ok_or(Reason::TurnUnconfirmed)
}

fn verify_prior(root: &Path, repo: &Repository, run: &IntakeRun) -> Result<(), Reason> {
    let flow = run.workflow.as_ref().ok_or(Reason::Unavailable)?;
    for attempt in &flow.attempts {
        let Some(outcome) = &attempt.outcome else {
            continue;
        };
        let Some(turn) = &outcome.turn else {
            continue;
        };
        let intent = intent(attempt)?;
        let observed = receipt(root, &intent)?;
        let expected = if attempt.task == WorkTask::Review {
            format!("APPROVE {}", attempt.input)
        } else {
            "DONE".to_owned()
        };
        if observed.output() != expected
            || serde_json::to_value(observed.turn()).ok() != serde_json::to_value(turn).ok()
        {
            return Err(Reason::TurnUnconfirmed);
        }
        let _ = worktree(root, repo, &intent, &observed)?;
    }
    if let Some(planning) = &run.planning
        && let Some(turn) = &planning.turn
    {
        let parent = root.parent().ok_or(Reason::IdentityChanged)?;
        let planner_root = parent.join(format!("suggest-{}", planning.reservation.id));
        canonical(&planner_root).map_err(|_| Reason::IdentityChanged)?;
        let repo =
            Repository::inspect(&planner_root.join("repo")).map_err(|_| Reason::IdentityChanged)?;
        let key = format!("{}-suggest", planning.reservation.id);
        let intent = TurnIntent::new(&key, run.sha().as_str(), DispatchVersion::Scoped)
            .map_err(|_| Reason::TurnUnconfirmed)?;
        let observed = receipt(&planner_root, &intent)?;
        let selected = match forgecrade_domain::parse_suggestion(observed.output()) {
            Ok(forgecrade_domain::SuggestionOutput::Suggestion(suggestion)) => suggestion.ops,
            _ => return Err(Reason::TurnUnconfirmed),
        };
        if run
            .selection
            .as_ref()
            .is_none_or(|selection| selection.operations != selected)
            || serde_json::to_value(observed.turn()).ok() != serde_json::to_value(turn).ok()
        {
            return Err(Reason::TurnUnconfirmed);
        }
        let _ = worktree(&planner_root, &repo, &intent, &observed)?;
    }
    Ok(())
}

fn safe_name(value: &str) -> bool {
    (1..=160).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn verify_interval(root: &Path, intent: &TurnIntent, receipt: &TurnReceipt) -> Result<(), Reason> {
    let name = receipt.turn().worktree();
    if !safe_name(name) {
        return Err(Reason::TurnUnconfirmed);
    }
    let folder = root.join(intent.run().to_string()).join("intervals");
    canonical(&folder).map_err(|_| Reason::TurnUnconfirmed)?;
    let interval: Interval = json(&folder.join(format!("{name}.json")))?;
    let marker = bounded(&folder.join(format!("{name}.started")), 32)
        .ok()
        .flatten()
        .ok_or(Reason::TurnUnconfirmed)?;
    if std::str::from_utf8(&marker)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        != Some(interval.started_at)
        || interval.started_at != receipt.turn().started_at()
        || interval.completed_at != receipt.turn().completed_at()
    {
        return Err(Reason::TurnUnconfirmed);
    }
    Ok(())
}

fn worktree(
    root: &Path,
    repo: &Repository,
    intent: &TurnIntent,
    receipt: &TurnReceipt,
) -> Result<std::path::PathBuf, Reason> {
    verify_checkout(root, repo, intent, receipt.turn().worktree())
}

pub(crate) fn verify_checkout(
    root: &Path,
    repo: &Repository,
    intent: &TurnIntent,
    name: &str,
) -> Result<std::path::PathBuf, Reason> {
    let reason = Reason::WorkUnconfirmed;
    if !safe_name(name) {
        return Err(reason);
    }
    let path = root
        .join(intent.run().to_string())
        .join("t3-runtime/worktrees/repo")
        .join(name);
    canonical(&path).map_err(|_| reason)?;
    let metadata_root = repo.path().join(".git/worktrees");
    canonical(&metadata_root).map_err(|_| reason)?;
    let read = |file: &Path| bounded(file, PROOF_BYTES).ok().flatten().ok_or(reason);
    let locator = read(&path.join(".git"))?;
    let pointed = std::str::from_utf8(&locator)
        .ok()
        .and_then(|s| s.strip_prefix("gitdir: "))
        .and_then(|s| s.strip_suffix('\n'))
        .map(Path::new)
        .ok_or(reason)?;
    canonical(pointed).map_err(|_| reason)?;
    if pointed.parent() != Some(&metadata_root)
        || read(&pointed.join("commondir"))? != b"../..\n"
        || read(&pointed.join("HEAD"))?
            != format!("ref: refs/heads/{}\n", intent.branch()).as_bytes()
        || repo.head(&intent.branch()).ok().as_deref() != Some(intent.sha())
    {
        return Err(reason);
    }
    let origin = read(&pointed.join("gitdir"))?;
    let origin = std::str::from_utf8(&origin)
        .ok()
        .and_then(|s| s.strip_suffix('\n'))
        .map(Path::new);
    if origin != Some(path.join(".git").as_path()) {
        return Err(reason);
    }
    Ok(path)
}

fn check_workspace(path: &Path, repo: &Repository, candidate: Sha) -> Result<(), Reason> {
    let reason = Reason::WorkUnconfirmed;
    let mut entries = std::fs::read_dir(path)
        .map_err(|_| reason)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<io::Result<Vec<_>>>()
        .map_err(|_| reason)?;
    entries.sort();
    if entries != [".git", FILES[0], FILES[1]].map(std::ffi::OsString::from) {
        return Err(reason);
    }
    let bytes = repo
        .read_flat(candidate.as_str(), FILES)
        .map_err(|_| reason)?;
    for (name, expected) in FILES.iter().zip(bytes) {
        use std::os::unix::fs::MetadataExt;
        if std::fs::symlink_metadata(path.join(name))
            .map_err(|_| reason)?
            .mode()
            & 0o111
            != 0
            || bounded(&path.join(name), 65_536).ok().flatten() != Some(expected)
        {
            return Err(reason);
        }
    }
    Ok(())
}

async fn confirm_commit(
    repo: &Path,
    sha: Sha,
    subject: &str,
    cancel: &CancellationToken,
) -> Result<(), Reason> {
    let reason = Reason::WorkUnconfirmed;
    let mut child = tokio::process::Command::new("/usr/bin/git")
        .current_dir(repo)
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "cat-file",
            "commit",
            sha.as_str(),
        ])
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| reason)?;
    let stdout = child.stdout.take().ok_or(reason)?;
    let read = async {
        let mut bytes = vec![];
        stdout
            .take(65_537)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| reason)?;
        if bytes.len() > 65_536 || !child.wait().await.map_err(|_| reason)?.success() {
            return Err(reason);
        }
        Ok(bytes)
    };
    let bytes: Vec<u8> = tokio::select! {
        biased;
        () = cancel.cancelled() => return Err(Reason::Timeout),
        result = tokio::time::timeout(Duration::from_secs(5), read) => {
            result.map_err(|_| Reason::Timeout)??
        }
    };
    let mut digest = Sha1::new();
    digest.update(format!("commit {}\0", bytes.len()));
    digest.update(&bytes);
    let hex = digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let message = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|text| text.split_once("\n\n"))
        .map(|(_, message)| message.trim_end_matches('\n'));
    if hex != sha.as_str() || message != Some(subject) {
        return Err(reason);
    }
    Ok(())
}
