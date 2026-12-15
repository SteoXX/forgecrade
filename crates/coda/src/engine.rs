use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use forgecrade_git::{Edit, GitError, GitEvidence, IsolatedRepository};
use forgecrade_preview::{
    Attempt, CheckStatus, Digest, ExecutionEvent as Event, ExecutionReason as Reason,
    ExecutionResult, ExecutionRole, ExecutionTape, FilePath, GitSha, Intent, JournalMode, Outcome,
    Plan, PlanNode, PreviewId, PreviewJournal, PreviewKey, Refusal, TapeNode, canonical_digest,
    execution_result,
};
use serde_json::json;
use tokio::sync::Mutex;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::oracle::{self, CheckId, Snapshot};
use crate::ownership;
use crate::profile::{self, AGGREGATE, CHECK_LIMIT_MS, CodaCase, MAX_AGE_MS};

type Result<T> = std::result::Result<T, Refusal>;

#[derive(Debug)]
struct Halt(Reason);

impl From<Refusal> for Halt {
    fn from(value: Refusal) -> Self {
        Self(match value {
            Refusal::BaseDrift => Reason::BaseDrift,
            Refusal::RevisionConflict => Reason::RevisionConflict,
            Refusal::Budget => Reason::Budget,
            _ => Reason::UnknownResult,
        })
    }
}

impl From<GitError> for Halt {
    fn from(value: GitError) -> Self {
        Self(match value {
            GitError::Collision => Reason::Collision,
            _ => Reason::UnknownResult,
        })
    }
}

#[derive(Clone)]
struct Journal {
    state: PathBuf,
    projects: PathBuf,
    key: PreviewKey,
}

impl Journal {
    fn open(&self, mode: JournalMode) -> Result<PreviewJournal> {
        PreviewJournal::open(
            &self.state,
            mode,
            (mode != JournalMode::Read).then_some(self.projects.as_path()),
        )
    }

    async fn job<T, F>(&self, mode: JournalMode, work: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut PreviewJournal, &PreviewKey) -> Result<T> + Send + 'static,
    {
        let journal = self.clone();
        blocking(move || work(&mut journal.open(mode)?, &journal.key)).await
    }

    async fn events(&self) -> Result<Vec<Event>> {
        self.job(JournalMode::Read, |journal, key| {
            journal.execution(key, None)
        })
        .await
    }

    fn from_paths(state: &Path, projects: &Path, key: &PreviewKey) -> Self {
        Self {
            state: state.to_owned(),
            projects: projects.to_owned(),
            key: key.clone(),
        }
    }

    fn workspace(&self) -> Result<PathBuf> {
        Ok(self
            .state
            .join(format!("dag-{}", canonical_digest(&self.key)?)))
    }
}

async fn blocking<T, F, E>(work: F) -> std::result::Result<T, E>
where
    T: Send + 'static,
    F: FnOnce() -> std::result::Result<T, E> + Send + 'static,
    E: Send + From<Refusal> + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| E::from(Refusal::ExecutionUnavailable))?
}

struct Grant {
    owner: Uuid,
    plan_digest: Digest,
    peer_digest: Digest,
    expires_at: u64,
}

impl Grant {
    fn from_events(events: &[Event]) -> Result<Self> {
        let Some(Event::Authorize {
            owner,
            plan_digest,
            peer_digest,
            expires_at,
            ..
        }) = events.first()
        else {
            return Err(Refusal::ExecutionUnavailable);
        };
        Ok(Self {
            owner: *owner,
            plan_digest: plan_digest.clone(),
            peer_digest: peer_digest.clone(),
            expires_at: *expires_at,
        })
    }

    fn active(&self, events: &[Event], before_effect: bool) -> std::result::Result<(), Halt> {
        let known = Self::from_events(events)?;
        if known.owner != self.owner
            || known.plan_digest != self.plan_digest
            || known.peer_digest != self.peer_digest
            || known.expires_at != self.expires_at
            || matches!(events.last(), Some(Event::Finish { .. }))
        {
            return Err(Halt(Reason::UnknownResult));
        }
        if before_effect {
            if stopped(events) {
                return Err(Halt(Reason::Stopped));
            }
            if now()? >= self.expires_at {
                return Err(Halt(Reason::Deadline));
            }
        }
        Ok(())
    }
}

struct Authority {
    journal: Journal,
    intent: Intent,
    grant: Grant,
    cancel: CancellationToken,
    stop_cause: std::sync::OnceLock<Reason>,
    _lease: File,
}

impl Authority {
    async fn guard(self: &Arc<Self>) -> std::result::Result<(), Halt> {
        let authority = Arc::clone(self);
        blocking(move || authority.guard_sync()).await
    }

    fn guard_sync(&self) -> std::result::Result<(), Halt> {
        let mut journal = self.journal.open(JournalMode::Read)?;
        let key = &self.journal.key;
        let digest = &self.grant.plan_digest;
        self.grant
            .active(&journal.execution(key, Some(digest))?, true)?;
        if self.cancel.is_cancelled() {
            return Err(Halt(*self.stop_cause.get().unwrap_or(&Reason::Stopped)));
        }
        self.intent.verify_current(
            &self.journal.projects,
            Instant::now() + Duration::from_secs(5),
        )?;
        self.grant
            .active(&journal.execution(key, Some(digest))?, true)?;
        if self.cancel.is_cancelled() {
            return Err(Halt(*self.stop_cause.get().unwrap_or(&Reason::Stopped)));
        }
        Ok(())
    }

    async fn append(self: &Arc<Self>, event: Event, effect: bool) -> std::result::Result<(), Halt> {
        let authority = Arc::clone(self);
        blocking(move || {
            let mut journal = authority.journal.open(JournalMode::Execute)?;
            let digest = effect.then_some(&authority.grant.plan_digest);
            let mut halt = None;
            let changed = journal.change_execution(&authority.journal.key, digest, |events| {
                if let Err(failure) = authority.grant.active(events, effect) {
                    halt = Some(failure);
                    return Err(Refusal::ExecutionBusy);
                }
                Ok(Some(event))
            });
            if let Some(halt) = halt {
                return Err(halt);
            }
            changed.map_err(Halt::from)?;
            Ok(())
        })
        .await
    }

    async fn reserve(
        self: &Arc<Self>,
        role: ExecutionRole,
        node_id: PreviewId,
        parent_shas: Vec<GitSha>,
    ) -> std::result::Result<Uuid, Halt> {
        self.guard().await?;
        let attempt_id = Uuid::new_v4();
        self.append(
            Event::Reserve {
                at: now()?,
                attempt_id,
                role,
                node_id,
                parent_shas,
            },
            true,
        )
        .await?;
        Ok(attempt_id)
    }
}

/// Process a confirmed offline proposal and a checked file-peer response through candidate QA.
///
/// The operator invocation authorizes one execution of this digest pair. Repeating the pair
/// returns the recorded outcome without dispatch, including on an uncertain or stopped run.
pub async fn execute(
    state: &Path,
    projects: &Path,
    key: &PreviewKey,
    plan_digest: &Digest,
    tape: ExecutionTape,
    cancel: CancellationToken,
) -> Result<ExecutionResult> {
    let journal = Journal::from_paths(state, projects, key);
    let peer = canonical_digest(&tape)?;
    if let Some(result) = existing(&journal, plan_digest, &peer).await? {
        return Ok(result);
    }
    let Some(lease) = ownership::acquire_owner(state).await? else {
        return existing(&journal, plan_digest, &peer)
            .await?
            .ok_or(Refusal::ExecutionBusy);
    };
    if let Some(result) = existing(&journal, plan_digest, &peer).await? {
        return Ok(result);
    }
    let record = journal
        .job(JournalMode::Read, |journal, key| journal.lookup(key))
        .await?
        .ok_or(Refusal::UnknownPreview)?;
    let confirmed_at = record.confirmed_at().ok_or(Refusal::PreviewUnconfirmed)?;
    let Some(Outcome::Proposal {
        plan,
        plan_digest: expected,
        ..
    }) = record.outcome
    else {
        return Err(Refusal::RevisionConflict);
    };
    if expected != *plan_digest {
        return Err(Refusal::DigestMismatch);
    }
    tape.validate_for(&plan)?;
    let case = profile::validate(&record.intent).await?;
    validate_budget(&plan, &record.intent)?;
    profile::executable().await?;
    let root = projects.to_owned();
    let intent = record.intent.clone();
    let scope = blocking(move || {
        let repo = intent.verify_current(&root, Instant::now() + Duration::from_secs(5))?;
        Ok::<_, Refusal>(repo.scope().to_owned())
    })
    .await?;

    let at = now()?;
    let expires_at = (at + plan.limits.execution_ms).min(confirmed_at.saturating_add(MAX_AGE_MS));
    if expires_at <= at || cancel.is_cancelled() {
        return Err(Refusal::Budget);
    }

    let aggregate_checks = AGGREGATE
        .into_iter()
        .map(CheckId::id)
        .collect::<Result<_>>()?;
    let event = Event::Authorize {
        at,
        owner: Uuid::new_v4(),
        operator_digest: canonical_digest(
            &json!({ "uid": blocking(ownership::uid).await?, "scope": scope }),
        )?,
        plan_digest: plan_digest.clone(),
        peer_digest: peer,
        expires_at,
        aggregate_checks,
    };
    let expected = plan_digest.clone();
    let events = journal
        .job(JournalMode::Execute, move |journal, key| {
            journal.change_execution(key, Some(&expected), |events| {
                if !events.is_empty() {
                    return Err(Refusal::ExecutionBusy);
                }
                Ok(Some(event))
            })
        })
        .await?;
    let grant = Grant::from_events(&events)?;
    let authority = Arc::new(Authority {
        journal,
        intent: record.intent,
        grant,
        cancel: cancel.child_token(),
        stop_cause: Default::default(),
        _lease: lease,
    });
    let monitor_shutdown = CancellationToken::new();
    let end_monitor = monitor_shutdown.clone().drop_guard();
    let monitor = tokio::spawn(monitor(Arc::clone(&authority), monitor_shutdown));
    let outcome = run(Arc::clone(&authority), case, plan, tape).await;
    drop(end_monitor);
    monitor.await.map_err(|_| Refusal::ExecutionUnavailable)?;
    let outcome = match authority.stop_cause.get() {
        Some(reason) => Err(Halt(*reason)),
        None => outcome,
    };
    let (candidate, reason) = match outcome {
        Ok(candidate) => (Some(candidate), Reason::Completed),
        Err(Halt(reason)) => (None, reason),
    };
    finish(&authority.journal, &authority.grant, candidate, reason).await
}

fn signal_stop(cause: &std::sync::OnceLock<Reason>, cancel: &CancellationToken, reason: Reason) {
    cause.get_or_init(|| reason);
    cancel.cancel();
}

async fn monitor(authority: Arc<Authority>, shutdown: CancellationToken) {
    watch_authority(
        &authority.stop_cause,
        &authority.cancel,
        &shutdown,
        || async {
            authority
                .journal
                .events()
                .await
                .map_err(Halt::from)
                .and_then(|history| authority.grant.active(&history, true))
        },
    )
    .await;
}

async fn watch_authority<F: std::future::Future<Output = std::result::Result<(), Halt>>>(
    cause: &std::sync::OnceLock<Reason>,
    cancel: &CancellationToken,
    shutdown: &CancellationToken,
    mut observe: impl FnMut() -> F,
) {
    loop {
        tokio::select! {
            () = shutdown.cancelled() => return,
            () = cancel.cancelled() => return,
            () = tokio::time::sleep(Duration::from_millis(50)) => {},
        }
        if let Err(Halt(reason)) = observe().await {
            signal_stop(cause, cancel, reason);
            return;
        }
    }
}

#[tokio::test]
async fn observation_loss_reaches_the_waiting_worker_as_unknown() {
    let cause = std::sync::OnceLock::new();
    let cancel = CancellationToken::new();
    let shutdown = CancellationToken::new();
    let attempts = std::cell::Cell::new(0);
    let monitor = watch_authority(&cause, &cancel, &shutdown, || {
        attempts.set(attempts.get() + 1);
        std::future::ready(if attempts.get() == 1 {
            Ok(())
        } else {
            Err(Halt::from(Refusal::ExecutionBusy))
        })
    });
    let worker = async {
        cancel.cancelled().await;
        assert_eq!(cause.get(), Some(&Reason::UnknownResult));
    };
    tokio::join!(monitor, worker);
    assert_eq!(attempts.get(), 2);
}

async fn existing(
    journal: &Journal,
    plan: &Digest,
    peer: &Digest,
) -> Result<Option<ExecutionResult>> {
    let events = journal.events().await?;
    if events.is_empty() {
        return Ok(None);
    }
    let grant = Grant::from_events(&events)?;
    if grant.plan_digest != *plan || grant.peer_digest != *peer {
        return Err(Refusal::DigestMismatch);
    }
    Ok(Some(execution_result(&journal.key, events)?))
}

fn validate_budget(plan: &Plan, intent: &Intent) -> Result<()> {
    let declared: BTreeMap<_, _> = intent
        .manifest()
        .checks
        .iter()
        .map(|check| (check.id.as_str(), check.timeout_ms))
        .collect();
    let mut budget = CHECK_LIMIT_MS * 3;
    for id in plan.nodes.iter().flat_map(|node| &node.check_ids) {
        if !matches!(CheckId::parse(id.as_str())?, CheckId::Unit | CheckId::Cli) {
            return Err(Refusal::CheckScope);
        }
        budget += declared
            .get(id.as_str())
            .ok_or(Refusal::CheckScope)?
            .min(&CHECK_LIMIT_MS);
    }
    if budget > plan.limits.execution_ms {
        return Err(Refusal::Budget);
    }
    Ok(())
}

async fn run(
    authority: Arc<Authority>,
    case: CodaCase,
    plan: Box<Plan>,
    tape: ExecutionTape,
) -> std::result::Result<GitSha, Halt> {
    let id = authority
        .reserve(
            ExecutionRole::Setup,
            PreviewId::try_from("workspace")?,
            Vec::new(),
        )
        .await?;
    let workspace = authority.journal.workspace()?;
    let active = Arc::clone(&authority);
    let (isolated, sha) = blocking(move || {
        active.guard_sync()?;
        create_workspace(&workspace)?;
        active.guard_sync()?;
        profile::seed_isolated(&workspace.join("repo")).map_err(|_| Halt(Reason::Workspace))
    })
    .await?;
    authority
        .append(
            Event::Commit {
                at: now()?,
                attempt_id: id,
                sha,
                paths: Vec::new(),
            },
            false,
        )
        .await?;
    let engine = Arc::new(Engine {
        authority,
        case,
        repo: isolated,
        writes: Mutex::new(()),
    });
    engine.graph(plan, tape).await
}

fn create_workspace(path: &Path) -> std::result::Result<(), Halt> {
    forgecrade_platform::private_directory()
        .create(path)
        .map_err(|_| Halt(Reason::Workspace))
}

struct Engine {
    authority: Arc<Authority>,
    case: CodaCase,
    repo: IsolatedRepository,
    writes: Mutex<()>,
}

impl Engine {
    async fn graph(
        self: &Arc<Self>,
        plan: Box<Plan>,
        tape: ExecutionTape,
    ) -> std::result::Result<GitSha, Halt> {
        let mut completed = BTreeMap::<PreviewId, GitEvidence>::new();
        while completed.len() < plan.nodes.len() {
            let ready = plan
                .nodes
                .iter()
                .filter(|node| {
                    !completed.contains_key(&node.id)
                        && node.needs.iter().all(|id| completed.contains_key(id))
                })
                .take(plan.limits.max_authors);
            let mut active = JoinSet::new();
            for node in ready {
                let parents = node
                    .needs
                    .iter()
                    .map(|id| {
                        completed
                            .get(id)
                            .cloned()
                            .ok_or(Halt(Reason::UnknownResult))
                    })
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                let row = tape
                    .nodes
                    .iter()
                    .find(|row| row.node_id == node.id)
                    .cloned()
                    .ok_or(Halt(Reason::PeerMismatch))?;
                let node = node.clone();
                let engine = Arc::clone(self);
                active.spawn(async move {
                    let result = engine.author(&node, row, parents).await;
                    (node.id, result)
                });
            }
            if active.is_empty() {
                return Err(Halt(Reason::UnknownResult));
            }
            let mut failures = Vec::new();
            while let Some(join) = active.join_next().await {
                match join {
                    Ok((node, Ok(evidence))) => {
                        completed.insert(node, evidence);
                    }
                    Ok((_, Err(Halt(reason)))) => failures.push(reason),
                    Err(_) => failures.push(Reason::UnknownResult),
                }
            }
            if let Some(reason) = priority(&failures) {
                return Err(Halt(reason));
            }
        }
        let dependencies: BTreeSet<_> = plan.nodes.iter().flat_map(|node| &node.needs).collect();
        let parents = plan
            .nodes
            .iter()
            .filter(|node| !dependencies.contains(&node.id))
            .map(|node| {
                completed
                    .remove(&node.id)
                    .ok_or(Halt(Reason::UnknownResult))
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        self.aggregate(&plan, parents).await
    }

    async fn author(
        self: &Arc<Self>,
        node: &PlanNode,
        tape: TapeNode,
        parents: Vec<GitEvidence>,
    ) -> std::result::Result<GitEvidence, Halt> {
        let parent_shas = evidence_shas(&parents)?;
        let attempt_id = self
            .authority
            .reserve(ExecutionRole::Author, node.id.clone(), parent_shas.clone())
            .await?;
        let result = self
            .run_author(node, tape, parents, attempt_id, parent_shas)
            .await;
        match result {
            Ok(evidence) => Ok(evidence),
            Err(Halt(reason)) => {
                self.authority
                    .append(
                        Event::AttemptFailure {
                            at: now()?,
                            attempt_id,
                            reason,
                        },
                        false,
                    )
                    .await?;
                Err(Halt(reason))
            }
        }
    }

    async fn input(
        self: &Arc<Self>,
        parents: Vec<GitEvidence>,
    ) -> std::result::Result<GitSha, Halt> {
        if parents.is_empty() {
            return Ok(self.authority.intent.context().case.base_sha.clone());
        }
        self.write(move |repo| {
            for parent in &parents {
                repo.verify_evidence(parent)?;
            }
            let shas = parents
                .iter()
                .map(|parent| parent.sha.as_str())
                .collect::<Vec<_>>();
            Ok(GitSha::try_from(repo.join(&shas)?)?)
        })
        .await
    }

    async fn write<T, F>(self: &Arc<Self>, operation: F) -> std::result::Result<T, Halt>
    where
        T: Send + 'static,
        F: FnOnce(&IsolatedRepository) -> std::result::Result<T, Halt> + Send + 'static,
    {
        let _lock = self.writes.lock().await;
        let engine = Arc::clone(self);
        blocking(move || {
            engine.authority.guard_sync()?;
            operation(&engine.repo)
        })
        .await
    }

    async fn run_author(
        self: &Arc<Self>,
        node: &PlanNode,
        tape: TapeNode,
        parents: Vec<GitEvidence>,
        attempt_id: Uuid,
        parent_shas: Vec<GitSha>,
    ) -> std::result::Result<GitEvidence, Halt> {
        let input = self.input(parents).await?;
        let read_repo = self.repo.repository().clone();
        let read_sha = input.clone();
        let mut seen = BTreeSet::new();
        let paths = node
            .reads
            .iter()
            .chain(&node.writes)
            .filter(|path| seen.insert(*path))
            .cloned()
            .collect::<Vec<_>>();
        let files = blocking(move || {
            paths
                .into_iter()
                .map(|path| {
                    let bytes = read_repo.read_blob(read_sha.as_str(), path.as_str())?;
                    Ok((path, Digest::from_bytes(bytes)))
                })
                .collect::<std::result::Result<Vec<_>, Halt>>()
        })
        .await?;
        let context_digest = canonical_digest(&json!({
            "key": self.authority.journal.key,
            "attemptId": attempt_id,
            "node": node,
            "inputSha": input,
            "parentShas": parent_shas,
            "files": files.iter().map(|(path, digest)| json!({ "path": path, "digest": digest })).collect::<Vec<_>>(),
            "planDigest": self.authority.grant.plan_digest,
            "peerDigest": self.authority.grant.peer_digest,
        }))?;
        self.authority.guard().await?;
        self.authority
            .append(
                Event::Dispatch {
                    at: now()?,
                    attempt: Attempt::dispatched(
                        self.authority.journal.key.clone(),
                        node.id.clone(),
                        attempt_id,
                        input.clone(),
                        parent_shas.clone(),
                        context_digest.clone(),
                    ),
                },
                true,
            )
            .await?;

        let base = input.clone();
        let worktree = self
            .write(move |repo| Ok(repo.checkout(attempt_id, base.as_str())?))
            .await?;
        let file_digests: BTreeMap<_, _> =
            files.iter().map(|(path, digest)| (path, digest)).collect();
        if tape
            .reads
            .iter()
            .any(|entry| file_digests.get(&entry.path) != Some(&&entry.digest))
            || tape
                .edits
                .iter()
                .any(|entry| file_digests.get(&entry.path) != Some(&&entry.before))
        {
            return Err(Halt(Reason::PeerMismatch));
        }
        let reply_digest = canonical_digest(&json!({
            "attemptId": attempt_id,
            "parentShas": parent_shas,
            "inputSha": input,
            "contextDigest": context_digest,
            "edits": tape.edits,
        }))?;
        self.authority.guard().await?;
        self.authority
            .append(
                Event::PeerReceipt {
                    at: now()?,
                    attempt_id,
                    input_sha: input,
                    parent_shas,
                    context_digest,
                    reply_digest,
                },
                true,
            )
            .await?;
        let node_name = node.id.clone();
        let (evidence, paths) = self
            .write(move |repo| {
                let edits = tape
                    .edits
                    .iter()
                    .map(|entry| Edit {
                        path: entry.path.as_str(),
                        before: entry.before.as_str(),
                        text: &entry.text,
                    })
                    .collect::<Vec<_>>();
                let evidence =
                    repo.record(&worktree, &format!("Offline task {node_name}"), &edits)?;
                let paths = diff(repo, worktree.input(), &evidence.sha)?;
                Ok((evidence, paths))
            })
            .await?;
        self.authority
            .append(
                Event::Commit {
                    at: now()?,
                    attempt_id,
                    sha: GitSha::try_from(evidence.sha.as_str())?,
                    paths,
                },
                false,
            )
            .await?;
        let ids = node
            .check_ids
            .iter()
            .map(|id| CheckId::parse(id.as_str()))
            .collect::<Result<Vec<_>>>()?;
        self.checks(&evidence, &ids).await?;
        Ok(evidence)
    }

    async fn aggregate(
        self: &Arc<Self>,
        plan: &Plan,
        parents: Vec<GitEvidence>,
    ) -> std::result::Result<GitSha, Halt> {
        let attempt_id = self
            .authority
            .reserve(
                ExecutionRole::Aggregate,
                PreviewId::try_from("qa")?,
                evidence_shas(&parents)?,
            )
            .await?;
        let sha = self.input(parents).await?;
        let base = plan.case.base_sha.clone();
        let candidate = sha.clone();
        let allowed = plan
            .nodes
            .iter()
            .flat_map(|node| node.writes.clone())
            .collect::<BTreeSet<_>>();
        let (evidence, paths) = self
            .write(move |repo| {
                let paths = diff(repo, base.as_str(), candidate.as_str())?;
                if !paths.iter().all(|path| allowed.contains(path)) {
                    return Err(Halt(Reason::Workspace));
                }
                Ok((repo.retain(attempt_id, candidate.as_str())?, paths))
            })
            .await?;
        self.authority
            .append(
                Event::Commit {
                    at: now()?,
                    attempt_id,
                    sha: sha.clone(),
                    paths,
                },
                false,
            )
            .await?;
        self.checks(&evidence, &AGGREGATE).await?;
        self.verify_evidence(&evidence).await?;
        self.authority.guard().await?;
        Ok(sha)
    }

    async fn verify_evidence(
        self: &Arc<Self>,
        evidence: &GitEvidence,
    ) -> std::result::Result<(), Halt> {
        let evidence = evidence.clone();
        let engine = Arc::clone(self);
        blocking(move || {
            engine.repo.verify_evidence(&evidence)?;
            Ok(())
        })
        .await
    }

    async fn checks(
        self: &Arc<Self>,
        evidence: &GitEvidence,
        ids: &[CheckId],
    ) -> std::result::Result<(), Halt> {
        let sha = GitSha::try_from(evidence.sha.as_str())?;
        let attempt_id = evidence.attempt_id;
        let mut passed = true;
        for check in ids {
            let lock = ownership::host_qa(&self.authority.cancel).await;
            self.authority.guard().await?;
            let lease = lock?;
            self.verify_evidence(evidence).await?;
            let id = check.id()?;
            self.authority
                .append(
                    Event::CheckIntent {
                        at: now()?,
                        attempt_id,
                        check_id: id.clone(),
                        sha: sha.clone(),
                    },
                    true,
                )
                .await?;
            let snapshot = Snapshot::read(self.repo.repository(), &sha).await?;
            let now = now()?;
            let timeout_ms = self
                .authority
                .intent
                .manifest()
                .checks
                .iter()
                .find(|bound| bound.id == id)
                .map_or(CHECK_LIMIT_MS, |bound| bound.timeout_ms.min(CHECK_LIMIT_MS))
                .min(self.authority.grant.expires_at.saturating_sub(now));
            let check = oracle::check(
                self.case,
                &sha,
                *check,
                &snapshot,
                oracle::QaRun {
                    budget: Duration::from_millis(timeout_ms),
                    cancel: self.authority.cancel.clone(),
                    lease: &lease,
                },
                || {
                    let engine = Arc::clone(self);
                    let evidence = evidence.clone();
                    async move {
                        engine.verify_evidence(&evidence).await?;
                        engine.authority.guard().await
                    }
                },
            )
            .await?;
            passed = check.status == CheckStatus::Pass;
            self.authority
                .append(
                    Event::CheckReceipt {
                        at: crate::engine::now()?,
                        attempt_id,
                        check,
                    },
                    false,
                )
                .await?;
            if !passed {
                break;
            }
        }
        self.authority
            .append(
                Event::Settle {
                    at: now()?,
                    attempt_id,
                    passed,
                },
                false,
            )
            .await?;
        if !passed {
            self.authority.guard().await?;
            return Err(Halt(Reason::CheckFailed));
        }
        Ok(())
    }
}

fn evidence_shas(evidence: &[GitEvidence]) -> Result<Vec<GitSha>> {
    evidence
        .iter()
        .map(|entry| GitSha::try_from(entry.sha.as_str()))
        .collect()
}

fn diff(
    repo: &IsolatedRepository,
    base: &str,
    head: &str,
) -> std::result::Result<Vec<FilePath>, Halt> {
    Ok(repo
        .repository()
        .changed_paths(base, head)?
        .into_iter()
        .map(FilePath::try_from)
        .collect::<Result<_>>()?)
}

fn priority(failures: &[Reason]) -> Option<Reason> {
    [
        Reason::UnknownResult,
        Reason::Stopped,
        Reason::Deadline,
        Reason::RevisionConflict,
        Reason::BaseDrift,
        Reason::Budget,
        Reason::Collision,
        Reason::Workspace,
        Reason::PeerMismatch,
        Reason::CheckFailed,
    ]
    .into_iter()
    .find(|reason| failures.contains(reason))
}

fn stopped(events: &[Event]) -> bool {
    events
        .iter()
        .any(|event| matches!(event, Event::Stop { .. }))
}

fn now() -> Result<u64> {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Refusal::InvalidInput)?;
    u64::try_from(duration.as_millis()).map_err(|_| Refusal::InvalidInput)
}

/// Read the validated execution history without changing it.
pub async fn status(state: &Path, key: &PreviewKey) -> Result<ExecutionResult> {
    let path = state.to_owned();
    let key = key.clone();
    blocking(move || {
        let mut journal = PreviewJournal::open(&path, JournalMode::Read, None)?;
        execution_result(&key, journal.execution(&key, None)?)
    })
    .await
}

/// Persist a stop request once. The owner reaps its child before acknowledging the stop.
pub async fn stop(state: &Path, key: &PreviewKey) -> Result<ExecutionResult> {
    let path = state.to_owned();
    let key = key.clone();
    blocking(move || {
        let mut journal = PreviewJournal::open(&path, JournalMode::Confirm, None)?;
        journal.stop_execution(&key, now()?)
    })
    .await
}

/// Reconcile an abandoned execution by observing its aggregate QA evidence.
///
/// No peer, tester or Git mutation is launched. Missing or discordant evidence
/// leaves the run paused and its original authorization consumed.
pub async fn reconcile(state: &Path, projects: &Path, key: &PreviewKey) -> Result<ExecutionResult> {
    let journal = Journal::from_paths(state, projects, key);
    let Some(_lease) = ownership::acquire_owner(state).await? else {
        return execution_result(key, journal.events().await?);
    };
    let history = journal.events().await?;
    if matches!(history.last(), Some(Event::Finish { .. })) {
        return execution_result(key, history);
    }
    let grant = Grant::from_events(&history)?;
    let result = observe_aggregate(&journal, &history).await;
    let (candidate, reason) = match result {
        Ok(candidate) => (Some(candidate), Reason::Completed),
        Err(Halt(reason)) => (None, reason),
    };
    finish(&journal, &grant, candidate, reason).await
}

async fn observe_aggregate(
    journal: &Journal,
    history: &[Event],
) -> std::result::Result<GitSha, Halt> {
    let aggregate = history
        .iter()
        .find_map(|event| match event {
            Event::Reserve {
                attempt_id,
                role: ExecutionRole::Aggregate,
                ..
            } => Some(*attempt_id),
            _ => None,
        })
        .ok_or(Halt(Reason::UnknownResult))?;
    let Some((sha, expected_diff)) = history.iter().find_map(|event| match event {
        Event::Commit {
            attempt_id,
            sha,
            paths,
            ..
        } if *attempt_id == aggregate => Some((sha, paths)),
        _ => None,
    }) else {
        return Err(Halt(Reason::UnknownResult));
    };
    if !history.iter().any(|event| {
        matches!(event,
        Event::Settle { attempt_id, passed: true, .. } if *attempt_id == aggregate)
    }) {
        return Err(Halt(Reason::UnknownResult));
    }
    let receipts: Vec<_> = history
        .iter()
        .filter_map(|event| match event {
            Event::CheckReceipt {
                attempt_id, check, ..
            } if *attempt_id == aggregate => Some(check),
            _ => None,
        })
        .collect();
    if receipts.len() != AGGREGATE.len() {
        return Err(Halt(Reason::UnknownResult));
    }
    let record = journal
        .job(JournalMode::Read, |journal, key| journal.lookup(key))
        .await?
        .ok_or(Halt(Reason::UnknownResult))?;
    let case = profile::validate(&record.intent).await?;
    let workspace = journal.workspace()?.join("repo");
    let origin = journal.projects.clone();
    let intent = record.intent;
    let base = intent.context().case.base_sha.clone();
    let evidence = GitEvidence {
        attempt_id: aggregate,
        sha: sha.to_string(),
    };
    let observed = evidence.clone();
    let wanted = expected_diff.clone();
    let (repo, intent, origin) = blocking(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        intent.verify_current(&origin, deadline)?;
        let repo = IsolatedRepository::open(&workspace)?;
        repo.verify_evidence(&observed)?;
        if diff(&repo, base.as_str(), &observed.sha)? != wanted {
            return Err(Halt(Reason::UnknownResult));
        }
        Ok((repo, intent, origin))
    })
    .await?;
    let snapshot = Snapshot::read(repo.repository(), sha).await?;
    let files = snapshot.bindings();
    for (receipt, id) in receipts.into_iter().zip(AGGREGATE) {
        if receipt.check_id != id.id()?
            || receipt.status != CheckStatus::Pass
            || receipt.candidate_sha != *sha
            || receipt.suite_digest != oracle::suite_digest(case, id, &files)?
        {
            return Err(Halt(Reason::UnknownResult));
        }
    }
    blocking(move || {
        repo.verify_evidence(&evidence)?;
        intent.verify_current(&origin, Instant::now() + Duration::from_secs(5))?;
        Ok::<(), Halt>(())
    })
    .await?;
    Ok(sha.clone())
}

async fn finish(
    journal: &Journal,
    grant: &Grant,
    candidate: Option<GitSha>,
    reason: Reason,
) -> Result<ExecutionResult> {
    let owner = grant.owner;
    let digest = grant.plan_digest.clone();
    journal
        .job(JournalMode::Execute, move |journal, key| {
            let finish_event = |history: &[Event], candidate: Option<GitSha>, mut reason| {
                if matches!(history.last(), Some(Event::Finish { .. })) {
                    return Ok(None);
                }
                let recorded = Grant::from_events(history)?;
                if recorded.owner != owner || recorded.plan_digest != digest {
                    return Err(Refusal::ExecutionBusy);
                }
                let at = now()?;
                if history.iter().any(|event| {
                    matches!(
                        event,
                        Event::AttemptFailure {
                            reason: Reason::UnknownResult,
                            ..
                        }
                    )
                }) {
                    reason = Reason::UnknownResult;
                } else if stopped(history) && reason != Reason::UnknownResult {
                    reason = Reason::Stopped;
                } else if candidate.is_some() && at >= recorded.expires_at {
                    reason = Reason::Deadline;
                }
                let candidate = if reason == Reason::Completed {
                    candidate
                } else {
                    None
                };
                Ok(Some(Event::Finish {
                    at,
                    reason,
                    candidate,
                }))
            };
            let events = if candidate.is_some() {
                match journal.change_execution(key, Some(&digest), |history| {
                    finish_event(history, candidate, reason)
                }) {
                    Ok(events) => events,
                    Err(Refusal::RevisionConflict) => {
                        journal.change_execution(key, None, |history| {
                            finish_event(history, None, Reason::RevisionConflict)
                        })?
                    }
                    Err(error) => return Err(error),
                }
            } else {
                journal
                    .change_execution(key, None, |history| finish_event(history, None, reason))?
            };
            execution_result(key, events)
        })
        .await
}

#[cfg(test)]
#[test]
fn monitor_preserves_first_failure_before_cancelling_workers() {
    for reason in [
        Reason::Stopped,
        Reason::Deadline,
        Halt::from(Refusal::ExecutionBusy).0,
    ] {
        let cause = std::sync::OnceLock::new();
        let token = CancellationToken::new();
        signal_stop(&cause, &token, reason);
        assert!(token.is_cancelled());
        signal_stop(&cause, &token, Reason::Stopped);
        assert_eq!(cause.get(), Some(&reason));
    }
    assert_eq!(Halt::from(Refusal::ExecutionBusy).0, Reason::UnknownResult);
}
