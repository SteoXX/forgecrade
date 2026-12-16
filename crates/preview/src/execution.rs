//! Durable execution protocol for the offline M17 DAG through candidate QA.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Digest, FilePath, GitSha, Plan, PlanNode, PreviewId, PreviewKey, Refusal, Result, Version,
    canonical_digest, files,
    wire::{MAX_SAFE, between, ensure, unique},
};

/// Role bound to an attempt reservation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionRole {
    Setup,
    Author,
    Aggregate,
}

/// Stable terminal reason for the offline execution.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionReason {
    Completed,
    Stopped,
    Deadline,
    BaseDrift,
    RevisionConflict,
    Workspace,
    Collision,
    PeerMismatch,
    CheckFailed,
    UnknownResult,
    Budget,
}

/// Producer's verdict on a single authorized check.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Pass,
    Fail,
    Timeout,
    Error,
    Skipped,
}

/// Redacted receipt for a check on a particular candidate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Check {
    pub version: Version,
    pub case_id: PreviewId,
    pub candidate_sha: GitSha,
    pub suite_digest: Digest,
    pub check_id: PreviewId,
    #[serde(deserialize_with = "nullable")]
    pub exit_code: Option<i64>,
    #[serde(deserialize_with = "nullable")]
    pub passed: Option<u64>,
    #[serde(deserialize_with = "nullable")]
    pub total: Option<u64>,
    #[serde(deserialize_with = "nullable")]
    pub duration_ms: Option<u64>,
    #[serde(deserialize_with = "nullable")]
    pub reason: Option<PreviewId>,
    pub status: CheckStatus,
}

fn nullable<'de, D, T>(deserializer: D) -> std::result::Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(deserializer)
}

impl Check {
    fn valid(&self) -> bool {
        if self
            .passed
            .is_some_and(|passed| self.total.is_none_or(|total| passed > total))
        {
            return false;
        }
        let counted = self.passed.is_some()
            && self.total.is_some_and(|total| total > 0)
            && self.duration_ms.is_some();
        match self.status {
            CheckStatus::Pass => {
                counted
                    && self.exit_code == Some(0)
                    && self.reason.is_none()
                    && self.passed == self.total
            }
            CheckStatus::Fail => {
                counted
                    && self.exit_code == Some(1)
                    && self.reason.is_some()
                    && self.passed < self.total
            }
            CheckStatus::Timeout => self.exit_code.is_none() && self.reason.is_some(),
            CheckStatus::Error => self.reason.is_some(),
            CheckStatus::Skipped => {
                self.reason.is_some()
                    && self.duration_ms.is_none()
                    && self.passed.is_none()
                    && self.total.is_none()
                    && self.exit_code.is_none()
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
enum OfflineRuntime {
    #[serde(rename = "offline-file-v1")]
    FilePeer,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
enum DispatchStatus {
    #[serde(rename = "dispatched")]
    Dispatched,
}

/// Immutable dispatch binding for an offline author.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Attempt {
    pub run_id: PreviewId,
    pub revision: u64,
    version: Version,
    pub node_id: PreviewId,
    pub attempt_id: Uuid,
    runtime: OfflineRuntime,
    status: DispatchStatus,
    pub input_sha: GitSha,
    pub parent_shas: Vec<GitSha>,
    pub context_digest: Digest,
}

impl Attempt {
    /// Binds an author attempt to its input commit and exact planner context.
    #[must_use]
    pub fn dispatched(
        key: PreviewKey,
        node_id: PreviewId,
        attempt_id: Uuid,
        input_sha: GitSha,
        parent_shas: Vec<GitSha>,
        context_digest: Digest,
    ) -> Self {
        Self {
            run_id: key.run_id,
            revision: key.revision,
            version: Version,
            node_id,
            attempt_id,
            runtime: OfflineRuntime::FilePeer,
            status: DispatchStatus::Dispatched,
            input_sha,
            parent_shas,
            context_digest,
        }
    }
}

/// One event in the append-only execution history.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ExecutionEvent {
    Authorize {
        at: u64,
        owner: Uuid,
        operator_digest: Digest,
        plan_digest: Digest,
        peer_digest: Digest,
        expires_at: u64,
        aggregate_checks: Vec<PreviewId>,
    },
    Reserve {
        at: u64,
        attempt_id: Uuid,
        role: ExecutionRole,
        node_id: PreviewId,
        parent_shas: Vec<GitSha>,
    },
    Dispatch {
        at: u64,
        attempt: Attempt,
    },
    PeerReceipt {
        at: u64,
        attempt_id: Uuid,
        input_sha: GitSha,
        parent_shas: Vec<GitSha>,
        context_digest: Digest,
        reply_digest: Digest,
    },
    Commit {
        at: u64,
        attempt_id: Uuid,
        sha: GitSha,
        paths: Vec<FilePath>,
    },
    CheckIntent {
        at: u64,
        attempt_id: Uuid,
        check_id: PreviewId,
        sha: GitSha,
    },
    CheckReceipt {
        at: u64,
        attempt_id: Uuid,
        check: Check,
    },
    Settle {
        at: u64,
        attempt_id: Uuid,
        passed: bool,
    },
    AttemptFailure {
        at: u64,
        attempt_id: Uuid,
        reason: ExecutionReason,
    },
    Stop {
        at: u64,
    },
    Finish {
        at: u64,
        reason: ExecutionReason,
        #[serde(deserialize_with = "nullable")]
        candidate: Option<GitSha>,
    },
}

impl ExecutionEvent {
    fn at(&self) -> u64 {
        match self {
            Self::Authorize { at, .. }
            | Self::Reserve { at, .. }
            | Self::Dispatch { at, .. }
            | Self::PeerReceipt { at, .. }
            | Self::Commit { at, .. }
            | Self::CheckIntent { at, .. }
            | Self::CheckReceipt { at, .. }
            | Self::Settle { at, .. }
            | Self::AttemptFailure { at, .. }
            | Self::Stop { at }
            | Self::Finish { at, .. } => *at,
        }
    }
}

/// A file peer's observations for a single author.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TapeNode {
    pub node_id: PreviewId,
    pub reads: Vec<TapeRead>,
    pub edits: Vec<TapeEdit>,
}

/// A digest bound to one observed input file.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TapeRead {
    pub path: FilePath,
    pub digest: Digest,
}

/// A replacement bound to one original file version.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TapeEdit {
    pub path: FilePath,
    pub before: Digest,
    pub text: String,
}

/// Deterministic peer inputs for an offline fixture execution.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionTape {
    pub version: Version,
    pub nodes: Vec<TapeNode>,
}

impl ExecutionTape {
    /// Reads a bounded tape and verifies its v1 shape.
    ///
    /// The scheduler still binds every read and edit to the committed plan.
    ///
    /// # Errors
    ///
    /// Returns [Refusal::InvalidInput] for malformed tapes or unreadable files.
    pub fn from_file(path: &Path) -> Result<Self> {
        let tape: Self = files::read_json(path)?.0;
        ensure(tape.valid(), Refusal::InvalidInput)?;
        Ok(tape)
    }

    /// Checks v1 shape and the exact per-node file scope of a validated plan.
    ///
    /// # Errors
    ///
    /// Returns a refusal if a node or declared file is missing, duplicated or out of scope.
    pub fn validate_for(&self, plan: &Plan) -> Result<()> {
        ensure(self.valid(), Refusal::InvalidInput)?;
        ensure(
            self.nodes.len() == plan.nodes.len()
                && plan.nodes.iter().all(|node| {
                    self.nodes.iter().any(|entry| {
                        entry.node_id == node.id
                            && entry.reads.len() == node.reads.len()
                            && entry.edits.len() == node.writes.len()
                            && node
                                .reads
                                .iter()
                                .all(|path| entry.reads.iter().any(|read| &read.path == path))
                            && node
                                .writes
                                .iter()
                                .all(|path| entry.edits.iter().any(|edit| &edit.path == path))
                    })
                }),
            Refusal::FileScope,
        )
    }

    fn valid(&self) -> bool {
        between(self.nodes.len(), 1, 3)
            && self.nodes.iter().all(|node| {
                node.reads.len() <= 64
                    && between(node.edits.len(), 1, 64)
                    && node.edits.iter().all(|edit| {
                        edit.text.encode_utf16().count() <= 16_384 && !edit.text.contains('\0')
                    })
            })
    }
}

/// Operator-facing status derived from the durable history.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionStatus {
    Running,
    Stopping,
    QaPassed,
    Stopped,
    Paused,
    Failed,
}

/// A versioned execution status with sequenced receipts.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionResult {
    pub version: Version,
    kind: ResultKind,
    pub run_id: PreviewId,
    pub revision: u64,
    pub plan_digest: Digest,
    pub status: ExecutionStatus,
    pub reason: Option<ExecutionReason>,
    pub candidate_sha: Option<GitSha>,
    pub events: Vec<SequencedEvent>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
enum ResultKind {
    #[serde(rename = "result")]
    Result,
}

/// One execution receipt with its stable sequence.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SequencedEvent {
    pub sequence: usize,
    #[serde(flatten)]
    pub event: ExecutionEvent,
}

/// Projects a journal history into the CLI status shape.
///
/// # Errors
///
/// Returns [Refusal::ExecutionUnavailable] before any execution is authorized.
pub fn execution_result(key: &PreviewKey, events: Vec<ExecutionEvent>) -> Result<ExecutionResult> {
    let Some(ExecutionEvent::Authorize { plan_digest, .. }) = events.first() else {
        return Err(Refusal::ExecutionUnavailable);
    };
    let (status, reason, candidate_sha) = if let Some(ExecutionEvent::Finish {
        reason,
        candidate,
        ..
    }) = events.last()
    {
        let status = match reason {
            ExecutionReason::Completed => ExecutionStatus::QaPassed,
            ExecutionReason::Stopped => ExecutionStatus::Stopped,
            ExecutionReason::PeerMismatch | ExecutionReason::CheckFailed => ExecutionStatus::Failed,
            ExecutionReason::Deadline
            | ExecutionReason::BaseDrift
            | ExecutionReason::RevisionConflict
            | ExecutionReason::Workspace
            | ExecutionReason::Collision
            | ExecutionReason::UnknownResult
            | ExecutionReason::Budget => ExecutionStatus::Paused,
        };
        (status, Some(*reason), candidate.clone())
    } else if events
        .iter()
        .any(|event| matches!(event, ExecutionEvent::Stop { .. }))
    {
        (ExecutionStatus::Stopping, None, None)
    } else {
        (ExecutionStatus::Running, None, None)
    };
    Ok(ExecutionResult {
        version: Version,
        kind: ResultKind::Result,
        run_id: key.run_id.clone(),
        revision: key.revision,
        plan_digest: plan_digest.clone(),
        status,
        reason,
        candidate_sha,
        events: events
            .into_iter()
            .enumerate()
            .map(|(index, event)| SequencedEvent {
                sequence: index + 1,
                event,
            })
            .collect(),
    })
}

pub(crate) fn validate_history(events: &[ExecutionEvent], plan: &Plan) -> Result<()> {
    for event in events {
        require(event.at() <= MAX_SAFE)?;
        canonical_digest(event)?;
    }
    let Some(ExecutionEvent::Authorize {
        at,
        plan_digest,
        expires_at,
        aggregate_checks,
        ..
    }) = events.first()
    else {
        return Err(Refusal::IncompatibleReplay);
    };
    require(
        *plan_digest == canonical_digest(plan)?
            && expires_at > at
            && expires_at - at <= plan.limits.execution_ms
            && between(aggregate_checks.len(), 1, 64)
            && unique(aggregate_checks),
    )?;
    let mut replay = Replay::new(plan, aggregate_checks);
    for event in &events[1..] {
        replay.accept(event)?;
    }
    Ok(())
}

fn require(condition: bool) -> Result<()> {
    ensure(condition, Refusal::IncompatibleReplay)
}

struct Work<'a> {
    role: ExecutionRole,
    node: &'a PreviewId,
    parents: &'a [GitSha],
    dispatch: Option<&'a Attempt>,
    received: bool,
    commit: Option<&'a GitSha>,
    pending: Option<(&'a PreviewId, &'a GitSha)>,
    check_count: usize,
    checks_passed: bool,
    settled: Option<bool>,
    failed: bool,
}

impl<'a> Work<'a> {
    fn new(role: ExecutionRole, node: &'a PreviewId, parents: &'a [GitSha]) -> Self {
        Self {
            role,
            node,
            parents,
            dispatch: None,
            received: false,
            commit: None,
            pending: None,
            check_count: 0,
            checks_passed: true,
            settled: None,
            failed: false,
        }
    }

    fn active_checks(&self) -> bool {
        !self.failed && self.pending.is_none() && self.settled.is_none()
    }
}

struct Replay<'a> {
    plan: &'a Plan,
    aggregate_checks: &'a [PreviewId],
    attempts: BTreeMap<Uuid, Work<'a>>,
    outputs: BTreeMap<&'a PreviewId, &'a GitSha>,
    nodes: BTreeMap<&'a PreviewId, &'a PlanNode>,
    reserved_nodes: BTreeSet<&'a PreviewId>,
    leaves: BTreeSet<&'a PreviewId>,
    stopped: bool,
    finished: bool,
    uncertain: bool,
    setup: Option<Uuid>,
    aggregate: Option<Uuid>,
    open_authors: usize,
}

impl<'a> Replay<'a> {
    fn new(plan: &'a Plan, aggregate_checks: &'a [PreviewId]) -> Self {
        Self {
            plan,
            aggregate_checks,
            attempts: BTreeMap::new(),
            outputs: BTreeMap::new(),
            nodes: plan.nodes.iter().map(|node| (&node.id, node)).collect(),
            reserved_nodes: BTreeSet::new(),
            leaves: plan.nodes.iter().flat_map(|node| &node.needs).collect(),
            stopped: false,
            finished: false,
            uncertain: false,
            setup: None,
            aggregate: None,
            open_authors: 0,
        }
    }

    fn accept(&mut self, event: &'a ExecutionEvent) -> Result<()> {
        require(!self.finished)?;
        match event {
            ExecutionEvent::Authorize { .. } => return Err(Refusal::IncompatibleReplay),
            ExecutionEvent::Reserve {
                attempt_id,
                role,
                node_id,
                parent_shas,
                ..
            } => self.reserve(*attempt_id, *role, node_id, parent_shas)?,
            ExecutionEvent::Dispatch { attempt, .. } => self.dispatch(attempt)?,
            ExecutionEvent::PeerReceipt {
                attempt_id,
                input_sha,
                parent_shas,
                context_digest,
                ..
            } => {
                let work = self
                    .attempts
                    .get_mut(attempt_id)
                    .ok_or(Refusal::IncompatibleReplay)?;
                let dispatch = work.dispatch.ok_or(Refusal::IncompatibleReplay)?;
                require(
                    !self.stopped
                        && !work.received
                        && !work.failed
                        && dispatch.context_digest == *context_digest
                        && dispatch.input_sha == *input_sha
                        && dispatch.parent_shas == *parent_shas,
                )?;
                work.received = true;
            }
            ExecutionEvent::Commit {
                attempt_id,
                sha,
                paths,
                ..
            } => self.commit(*attempt_id, sha, paths)?,
            ExecutionEvent::CheckIntent {
                attempt_id,
                check_id,
                sha,
                ..
            } => {
                let work = self
                    .attempts
                    .get_mut(attempt_id)
                    .ok_or(Refusal::IncompatibleReplay)?;
                require(
                    !self.stopped
                        && work.role != ExecutionRole::Setup
                        && work.commit == Some(sha)
                        && work.active_checks()
                        && work.checks_passed,
                )?;
                let expected = checks(&self.nodes, self.aggregate_checks, work)?;
                require(expected.get(work.check_count) == Some(check_id))?;
                work.pending = Some((check_id, sha));
            }
            ExecutionEvent::CheckReceipt {
                attempt_id, check, ..
            } => {
                let work = self
                    .attempts
                    .get_mut(attempt_id)
                    .ok_or(Refusal::IncompatibleReplay)?;
                require(
                    work.pending == Some((&check.check_id, &check.candidate_sha))
                        && !work.failed
                        && check.case_id == self.plan.case.case_id
                        && check.valid(),
                )?;
                work.pending = None;
                work.check_count += 1;
                work.checks_passed = check.status == CheckStatus::Pass;
            }
            ExecutionEvent::Settle {
                attempt_id, passed, ..
            } => self.settle(*attempt_id, *passed)?,
            ExecutionEvent::AttemptFailure {
                attempt_id, reason, ..
            } => {
                let work = self
                    .attempts
                    .get_mut(attempt_id)
                    .ok_or(Refusal::IncompatibleReplay)?;
                require(
                    *reason != ExecutionReason::Completed
                        && work.role == ExecutionRole::Author
                        && !work.failed
                        && work.settled != Some(true),
                )?;
                work.failed = true;
                self.uncertain |= *reason == ExecutionReason::UnknownResult;
            }
            ExecutionEvent::Stop { .. } => {
                require(!self.stopped)?;
                self.stopped = true;
            }
            ExecutionEvent::Finish {
                reason, candidate, ..
            } => self.finish(*reason, candidate.as_ref())?,
        }
        Ok(())
    }

    fn reserve(
        &mut self,
        attempt_id: Uuid,
        role: ExecutionRole,
        node_id: &'a PreviewId,
        parent_shas: &'a [GitSha],
    ) -> Result<()> {
        require(
            !self.stopped && !self.attempts.contains_key(&attempt_id) && parent_shas.len() <= 3,
        )?;
        match role {
            ExecutionRole::Setup => {
                require(
                    self.setup.is_none() && self.attempts.is_empty() && parent_shas.is_empty(),
                )?;
                self.setup = Some(attempt_id);
            }
            ExecutionRole::Author => {
                require(
                    self.setup
                        .and_then(|id| self.attempts.get(&id))
                        .is_some_and(|setup| setup.commit.is_some())
                        && self.aggregate.is_none()
                        && self.reserved_nodes.insert(node_id),
                )?;
                let node = self.nodes.get(node_id).ok_or(Refusal::IncompatibleReplay)?;
                require(
                    parent_shas
                        .iter()
                        .map(Some)
                        .eq(node.needs.iter().map(|id| self.outputs.get(id).copied())),
                )?;
                self.open_authors += 1;
                require(self.open_authors <= self.plan.limits.max_authors)?;
            }
            ExecutionRole::Aggregate => {
                require(self.aggregate.is_none() && self.outputs.len() == self.plan.nodes.len())?;
                let leaves = self
                    .plan
                    .nodes
                    .iter()
                    .filter(|node| !self.leaves.contains(&node.id));
                require(
                    parent_shas
                        .iter()
                        .map(Some)
                        .eq(leaves.map(|node| self.outputs.get(&node.id).copied())),
                )?;
                self.aggregate = Some(attempt_id);
            }
        }
        self.attempts
            .insert(attempt_id, Work::new(role, node_id, parent_shas));
        Ok(())
    }

    fn dispatch(&mut self, attempt: &'a Attempt) -> Result<()> {
        let work = self
            .attempts
            .get_mut(&attempt.attempt_id)
            .ok_or(Refusal::IncompatibleReplay)?;
        require(
            !self.stopped
                && work.role == ExecutionRole::Author
                && work.dispatch.is_none()
                && !work.failed
                && work.node == &attempt.node_id
                && attempt.run_id == self.plan.run_id
                && attempt.revision == self.plan.revision
                && work.parents == attempt.parent_shas,
        )?;
        let parents = &attempt.parent_shas;
        if parents.len() <= 1 {
            require(&attempt.input_sha == parents.first().unwrap_or(&self.plan.case.base_sha))?;
        }
        work.dispatch = Some(attempt);
        Ok(())
    }

    fn commit(&mut self, id: Uuid, sha: &'a GitSha, paths: &'a [FilePath]) -> Result<()> {
        let work = self
            .attempts
            .get_mut(&id)
            .ok_or(Refusal::IncompatibleReplay)?;
        require(work.commit.is_none() && !work.failed && paths.len() <= 64 && unique(paths))?;
        match work.role {
            ExecutionRole::Setup => require(sha == &self.plan.case.base_sha && paths.is_empty())?,
            ExecutionRole::Author => {
                let node = self
                    .nodes
                    .get(work.node)
                    .ok_or(Refusal::IncompatibleReplay)?;
                require(
                    work.received
                        && !paths.is_empty()
                        && paths.iter().all(|path| node.writes.contains(path)),
                )?;
            }
            ExecutionRole::Aggregate => require(paths.iter().all(|path| {
                self.plan
                    .nodes
                    .iter()
                    .any(|node| node.writes.contains(path))
            }))?,
        }
        work.commit = Some(sha);
        Ok(())
    }

    fn settle(&mut self, id: Uuid, passed: bool) -> Result<()> {
        let work = self
            .attempts
            .get_mut(&id)
            .ok_or(Refusal::IncompatibleReplay)?;
        let commit = work.commit.ok_or(Refusal::IncompatibleReplay)?;
        require(
            work.active_checks()
                && work.check_count > 0
                && work.checks_passed == passed
                && work.role != ExecutionRole::Setup,
        )?;
        if passed {
            require(work.check_count == checks(&self.nodes, self.aggregate_checks, work)?.len())?;
        }
        work.settled = Some(passed);
        if work.role == ExecutionRole::Author {
            self.open_authors = self
                .open_authors
                .checked_sub(1)
                .ok_or(Refusal::IncompatibleReplay)?;
            if passed {
                self.outputs.insert(work.node, commit);
            }
        }
        Ok(())
    }

    fn finish(&mut self, reason: ExecutionReason, candidate: Option<&GitSha>) -> Result<()> {
        require(!self.uncertain || reason == ExecutionReason::UnknownResult)?;
        if reason == ExecutionReason::Completed {
            let qa = self
                .aggregate
                .and_then(|id| self.attempts.get(&id))
                .ok_or(Refusal::IncompatibleReplay)?;
            require(
                !self.stopped
                    && qa.settled == Some(true)
                    && candidate.is_some()
                    && qa.commit == candidate,
            )?;
        } else {
            require(candidate.is_none())?;
        }
        self.finished = true;
        Ok(())
    }
}

fn checks<'a>(
    nodes: &BTreeMap<&PreviewId, &'a PlanNode>,
    aggregate: &'a [PreviewId],
    work: &Work<'_>,
) -> Result<&'a [PreviewId]> {
    match work.role {
        ExecutionRole::Author => Ok(&nodes
            .get(work.node)
            .ok_or(Refusal::IncompatibleReplay)?
            .check_ids),
        ExecutionRole::Aggregate => Ok(aggregate),
        ExecutionRole::Setup => Err(Refusal::IncompatibleReplay),
    }
}
