//! Repository reads, proposal validation and the one-shot offline peer boundary.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    path::Path,
    time::{Duration, Instant},
};

use forgecrade_git::Repository;
use serde::Serialize;

use crate::{
    Branch, Brief, Case, Context, ContextCheck, ContextFile, ContextPacket, Digest, Intent,
    Manifest, Outcome, PeerReply, Plan, PreviewId, PreviewJournal, Refusal, Response, Result,
    canonical, files,
    wire::{Provenance, Role, Version, ensure},
};

/// Validated input files and the digests of their original bytes.
#[derive(Clone)]
pub struct PreviewInput {
    brief: Brief,
    manifest: Manifest,
    brief_digest: Digest,
    suite_digest: Digest,
}

impl PreviewInput {
    /// Reads the brief and manifest and checks their v1 schemas.
    ///
    /// # Errors
    ///
    /// Returns [Refusal::InvalidInput] for invalid paths, unreadable files or malformed inputs.
    pub fn from_files(brief: &Path, manifest: &Path) -> Result<Self> {
        let (brief, brief_digest) = files::read_json(brief)?;
        let (manifest, suite_digest) = files::read_json(manifest)?;
        Self::new(brief, manifest, brief_digest, suite_digest)
    }

    /// Creates a preview input from previously decoded files and their raw digests.
    ///
    /// # Errors
    ///
    /// Returns [Refusal::InvalidInput] when a v1 field or collection is out of range.
    pub fn new(
        brief: Brief,
        manifest: Manifest,
        brief_digest: Digest,
        suite_digest: Digest,
    ) -> Result<Self> {
        ensure(brief.valid() && manifest.valid(), Refusal::InvalidInput)?;
        Ok(Self {
            brief,
            manifest,
            brief_digest,
            suite_digest,
        })
    }
}

/// Creates the redacted context for an offline peer using the local project root.
///
/// The caller runs this synchronous Git operation away from the UI thread.
///
/// # Errors
///
/// Returns a refusal if a repository, check budget or manifest binding is invalid.
pub fn context(root: &Path, input: PreviewInput) -> Result<ContextPacket> {
    let deadline = Instant::now() + Duration::from_millis(input.manifest.limits.planning_ms);
    make_intent(root, input, deadline).map(Intent::into_packet)
}

/// Reserves one intent before talking to the peer and replays previously recorded outcomes.
///
/// Use a background task for the Git and SQLite work. An abandoned future can
/// leave a pending intent. Another call for that intent does not invoke the peer.
///
/// # Errors
///
/// Returns a refusal if the context could not be built or the journal operation failed.
/// A failure from the peer after reservation is a persisted response.
pub async fn plan_preview<P, F>(
    journal: &mut PreviewJournal,
    root: &Path,
    input: PreviewInput,
    peer: P,
) -> Result<Response>
where
    P: FnOnce(ContextPacket) -> F + Send + 'static,
    F: Future<Output = Result<PeerReply>> + Send + 'static,
{
    let started = Instant::now();
    let deadline = started + Duration::from_millis(input.manifest.limits.planning_ms);
    let async_deadline =
        tokio::time::Instant::now() + deadline.saturating_duration_since(Instant::now());
    let worker = journal.worker();
    let root = root.to_path_buf();
    // This stage has no write authority. It may safely drain after expiry.
    let setup = tokio::task::spawn_blocking(move || {
        worker.require_state_outside(&root)?;
        let intent = make_intent(&root, input, deadline)?;
        Ok::<_, Refusal>((worker, root, intent))
    });
    let (mut worker, root, intent) = tokio::time::timeout_at(async_deadline, setup)
        .await
        .map_err(|_| Refusal::PlanningTimeout)?
        .map_err(|_| Refusal::IncompatibleReplay)??;
    let prepared = tokio::task::spawn_blocking(move || {
        let key = intent.context.key();
        ensure(Instant::now() < deadline, Refusal::PlanningTimeout)?;
        if !worker.reserve(&intent, deadline)? {
            return Ok(Err(worker.response(&key, false)?));
        }
        Ok::<_, Refusal>(Ok((worker, root, intent, key)))
    });
    // Keep ownership through COMMIT. A commit that crosses the deadline
    // must be settled as a refusal, never abandoned as an unowned intent.
    let prepared = prepared.await.map_err(|_| Refusal::IncompatibleReplay)??;
    let (mut worker, root, intent, key) = match prepared {
        Ok(job) => job,
        Err(response) => return Ok(response),
    };
    let packet = ContextPacket {
        context: intent.context.clone(),
        context_digest: intent.context_digest.clone(),
    };
    let reply = async {
        ensure(Instant::now() < deadline, Refusal::PlanningTimeout)?;
        // A peer may need blocking setup, including reading a bounded fixture.
        // Its asynchronous reply remains cancellable by dropping the future.
        let owner = worker.worker();
        let setup = tokio::task::spawn_blocking(move || {
            let _owner = owner;
            ensure(Instant::now() < deadline, Refusal::PlanningTimeout)?;
            Ok::<_, Refusal>(peer(packet))
        });
        let future = tokio::time::timeout_at(async_deadline, setup)
            .await
            .map_err(|_| Refusal::PlanningTimeout)?
            .map_err(|_| Refusal::PeerUnavailable)??;
        tokio::time::timeout_at(async_deadline, future)
            .await
            .map_err(|_| Refusal::PlanningTimeout)?
    }
    .await;
    tokio::task::spawn_blocking(move || {
        let result = reply.and_then(|reply| {
            ensure(Instant::now() < deadline, Refusal::PlanningTimeout)?;
            let outcome = check_reply(reply, &intent, started)?;
            verify_current(&root, &intent, deadline)?;
            Ok(outcome)
        });
        let outcome = result.unwrap_or_else(|reason| Outcome::Refusal {
            reason: if Instant::now() >= deadline {
                Refusal::PlanningTimeout
            } else {
                reason
            },
        });
        worker.finish(&key, &outcome)
    })
    .await
    .map_err(|_| Refusal::IncompatibleReplay)?
}

fn check_reply(reply: PeerReply, intent: &Intent, started: Instant) -> Result<Outcome> {
    ensure(reply.valid(), Refusal::InvalidReply)?;
    let received = match &reply {
        PeerReply::Proposal { context_digest, .. }
        | PeerReply::Question { context_digest, .. }
        | PeerReply::Refusal { context_digest, .. } => context_digest,
    };
    ensure(received == &intent.context_digest, Refusal::ContextMismatch)?;
    match reply {
        PeerReply::Proposal { plan, .. } => {
            let limits = plan.limits;
            let order = plan_order(&plan, &intent.context)?;
            let plan_digest = Digest::from_bytes(canonical::encode(&plan)?);
            ensure(
                started.elapsed() < Duration::from_millis(limits.planning_ms),
                Refusal::Budget,
            )?;
            Ok(Outcome::Proposal {
                plan,
                plan_digest,
                order,
            })
        }
        PeerReply::Question { question, .. } => Ok(Outcome::Question { question }),
        PeerReply::Refusal { .. } => Ok(Outcome::Refusal {
            reason: Refusal::OutsideScope,
        }),
    }
}

fn make_intent(root: &Path, input: PreviewInput, deadline: Instant) -> Result<Intent> {
    let PreviewInput {
        brief,
        manifest,
        brief_digest,
        suite_digest,
    } = input;
    ensure(brief.case_id == manifest.case_id, Refusal::InvalidInput)?;
    ensure(
        manifest
            .checks
            .iter()
            .all(|check| check.timeout_ms <= manifest.limits.execution_ms),
        Refusal::Budget,
    )?;

    let repo = inspect(root, &brief.project, deadline)?;
    verify_branch(&repo, &brief.branch, brief.base_sha.as_str(), deadline)?;
    let files = manifest
        .files
        .iter()
        .map(|file| {
            let bytes = repo
                .read_blob(brief.base_sha.as_str(), file.path.as_str())
                .map_err(|_| {
                    if Instant::now() >= deadline {
                        Refusal::PlanningTimeout
                    } else {
                        Refusal::FileScope
                    }
                })?;
            ensure(
                std::str::from_utf8(&bytes).is_ok() && !bytes.contains(&0),
                Refusal::FileScope,
            )?;
            Ok(ContextFile {
                path: file.path.clone(),
                writable: file.writable,
                digest: Digest::from_bytes(bytes),
            })
        })
        .collect::<Result<_>>()?;

    let provenance = Provenance::default();
    let context = Context {
        run_id: brief.run_id,
        revision: brief.revision,
        version: Version,
        role: Role::Value,
        profile: manifest.profile,
        provenance,
        case: Case {
            version: Version,
            case_id: brief.case_id,
            base_sha: brief.base_sha,
            brief_digest,
            suite_digest,
            environment_digest: manifest.environment_digest.clone(),
        },
        policy_digest: policy_digest(&manifest, &provenance)?,
        limits: manifest.limits,
        objective: brief.objective,
        constraints: brief.constraints,
        criteria: brief.criteria,
        files,
        checks: manifest
            .checks
            .iter()
            .map(|check| ContextCheck {
                id: check.id.clone(),
                timeout_ms: check.timeout_ms,
            })
            .collect(),
    };
    let intent = Intent {
        version: Version,
        context_digest: Digest::from_bytes(canonical::encode(&context)?),
        context,
        manifest,
        project: brief.project,
        branch: brief.branch,
        root_scope: Digest::try_from(repo.scope()).map_err(|_| Refusal::RepositoryUnavailable)?,
        repository_identity: Digest::try_from(repo.identity())
            .map_err(|_| Refusal::RepositoryUnavailable)?,
    };
    verify_current(root, &intent, deadline)?;
    Ok(intent)
}

fn inspect(root: &Path, project: &PreviewId, deadline: Instant) -> Result<Repository> {
    ensure(Instant::now() < deadline, Refusal::PlanningTimeout)?;
    let root = files::directory(root, Refusal::RepositoryUnavailable)?;
    let repo = root.join(project.as_str());
    if let Ok(executable) = std::env::current_exe()
        && executable.starts_with(&repo)
    {
        return Err(Refusal::RepositoryUnavailable);
    }
    if repo.parent() != Some(&root) || root.parent().is_none() {
        return Err(Refusal::RepositoryUnavailable);
    }
    Repository::inspect_before(&repo, deadline).map_err(|_| {
        if Instant::now() >= deadline {
            Refusal::PlanningTimeout
        } else {
            Refusal::RepositoryUnavailable
        }
    })
}

pub(crate) fn verify_current(
    root: &Path,
    intent: &Intent,
    deadline: Instant,
) -> Result<Repository> {
    let repo = inspect(root, &intent.project, deadline)?;
    ensure(
        repo.scope() == intent.root_scope.as_str()
            && repo.identity() == intent.repository_identity.as_str(),
        Refusal::RepositoryUnavailable,
    )?;
    verify_branch(
        &repo,
        &intent.branch,
        intent.context.case.base_sha.as_str(),
        deadline,
    )?;
    Ok(repo)
}

fn verify_branch(
    repo: &Repository,
    branch: &Branch,
    expected: &str,
    deadline: Instant,
) -> Result<()> {
    repo.require_local().map_err(|_| {
        if Instant::now() >= deadline {
            Refusal::PlanningTimeout
        } else {
            Refusal::RepositoryUnavailable
        }
    })?;
    let head = repo.head(branch.as_str()).map_err(|_| {
        if Instant::now() >= deadline {
            Refusal::PlanningTimeout
        } else {
            Refusal::BaseDrift
        }
    })?;
    ensure(head == expected, Refusal::BaseDrift)?;
    ensure(Instant::now() < deadline, Refusal::PlanningTimeout)
}

pub(crate) fn policy_digest(manifest: &Manifest, provenance: &Provenance) -> Result<Digest> {
    #[derive(Serialize)]
    struct Policy<'a> {
        manifest: &'a Manifest,
        provenance: &'a Provenance,
    }
    Ok(Digest::from_bytes(canonical::encode(&Policy {
        manifest,
        provenance,
    })?))
}

/// Validates a plan against a context and produces its canonical digest and topological order.
///
/// # Errors
///
/// Returns a refusal when a plan exceeds the context's authority, leaves a criterion
/// uncovered or contains invalid dependencies.
pub fn validate_plan(plan: Plan, context: &Context) -> Result<Outcome> {
    let order = plan_order(&plan, context)?;
    let plan_digest = Digest::from_bytes(canonical::encode(&plan)?);
    Ok(Outcome::Proposal {
        plan: Box::new(plan),
        plan_digest,
        order,
    })
}

pub(crate) fn plan_order(plan: &Plan, context: &Context) -> Result<Vec<PreviewId>> {
    ensure(plan.valid(), Refusal::InvalidReply)?;
    ensure(
        plan.run_id == context.run_id
            && plan.revision == context.revision
            && plan.policy_digest == context.policy_digest
            && plan.case == context.case,
        Refusal::PlanBinding,
    )?;
    ensure(
        plan.limits.within(context.limits)
            && plan.nodes.len() <= plan.limits.max_nodes
            && plan.nodes.len() + 2 <= plan.limits.max_attempts,
        Refusal::Budget,
    )?;

    let allowed_files: BTreeMap<_, _> = context
        .files
        .iter()
        .map(|file| (&file.path, file.writable))
        .collect();
    let checks: BTreeMap<_, _> = context
        .checks
        .iter()
        .map(|check| (&check.id, check.timeout_ms))
        .collect();
    let criteria: BTreeSet<_> = context
        .criteria
        .iter()
        .map(|criterion| &criterion.id)
        .collect();
    let nodes: BTreeMap<_, _> = plan.nodes.iter().map(|node| (&node.id, node)).collect();
    let mut covered = BTreeSet::new();
    let mut check_ms = 0;
    for node in &plan.nodes {
        ensure(
            node.needs.iter().all(|parent| nodes.contains_key(parent)),
            Refusal::MissingPredecessor,
        )?;
        ensure(
            node.reads
                .iter()
                .all(|file| allowed_files.contains_key(file))
                && node
                    .writes
                    .iter()
                    .all(|file| allowed_files.get(file) == Some(&true)),
            Refusal::FileScope,
        )?;
        for id in &node.check_ids {
            check_ms += checks.get(id).ok_or(Refusal::CheckScope)?;
        }
        for criterion in &node.criteria {
            ensure(criteria.contains(criterion), Refusal::CriterionCoverage)?;
            covered.insert(criterion);
        }
    }
    ensure(covered == criteria, Refusal::CriterionCoverage)?;
    ensure(check_ms <= plan.limits.execution_ms, Refusal::Budget)?;

    // The limit of three nodes bounds recursion. Each visited node contributes
    // its ancestors and is appended after its dependencies in source order.
    let mut graph = Graph {
        nodes,
        visiting: BTreeSet::new(),
        ancestors: BTreeMap::new(),
        order: Vec::new(),
    };
    for node in &plan.nodes {
        graph.visit(&node.id)?;
    }
    for (index, left) in plan.nodes.iter().enumerate() {
        for right in &plan.nodes[index + 1..] {
            if graph.related(&left.id, &right.id) {
                continue;
            }
            ensure(
                !left
                    .writes
                    .iter()
                    .any(|file| right.writes.contains(file) || right.reads.contains(file))
                    && !right.writes.iter().any(|file| left.reads.contains(file)),
                Refusal::UnorderedAccess,
            )?;
        }
    }
    Ok(graph.order.into_iter().cloned().collect())
}

struct Graph<'a> {
    nodes: BTreeMap<&'a PreviewId, &'a crate::PlanNode>,
    visiting: BTreeSet<&'a PreviewId>,
    ancestors: BTreeMap<&'a PreviewId, BTreeSet<&'a PreviewId>>,
    order: Vec<&'a PreviewId>,
}

impl<'a> Graph<'a> {
    fn visit(&mut self, id: &'a PreviewId) -> Result<()> {
        if self.ancestors.contains_key(id) {
            return Ok(());
        }
        ensure(self.visiting.insert(id), Refusal::Cycle)?;
        let node = self.nodes.get(id).ok_or(Refusal::MissingPredecessor)?;
        let mut ancestors = BTreeSet::new();
        for parent in &node.needs {
            self.visit(parent)?;
            ancestors.insert(parent);
            ancestors.extend(self.ancestors.get(parent).into_iter().flatten().copied());
        }
        self.visiting.remove(id);
        self.ancestors.insert(id, ancestors);
        self.order.push(id);
        Ok(())
    }

    fn related(&self, a: &PreviewId, b: &PreviewId) -> bool {
        self.ancestors.get(a).is_some_and(|set| set.contains(b))
            || self.ancestors.get(b).is_some_and(|set| set.contains(a))
    }
}
