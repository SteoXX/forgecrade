use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::Uuid;

pub(crate) const LEASE_MS: u64 = 8_000;
pub(crate) const APPROVAL_MS: u64 = 900_000;
const MAX_TIME: u64 = 8_640_000_000_000_000;

/// The journal does not describe a permitted Invoice plan.
#[derive(Debug, Error, PartialEq, Eq)]
#[error("inconsistent Invoice plan")]
pub struct PlanError;

pub(crate) fn require(condition: bool) -> Result<(), PlanError> {
    condition.then_some(()).ok_or(PlanError)
}

/// An exact lowercase Git SHA-1 object identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Oid([u8; 20]);

impl Oid {
    /// Parses a full lowercase identifier.
    ///
    /// # Errors
    ///
    /// Returns an error for an abbreviated, uppercase or malformed identifier.
    pub fn parse(text: &str) -> Result<Self, PlanError> {
        require(
            text.len() == 40
                && text
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        )?;
        let mut bytes = [0; 20];
        let (pairs, _) = text.as_bytes().as_chunks::<2>();
        for (byte, pair) in bytes.iter_mut().zip(pairs) {
            let from_hex = |digit: u8| {
                if digit <= b'9' {
                    digit - b'0'
                } else {
                    digit - b'a' + 10
                }
            };
            *byte = from_hex(pair[0]) << 4 | from_hex(pair[1]);
        }
        Ok(Self(bytes))
    }

    pub(crate) fn from_bytes(bytes: [u8; 20]) -> Self {
        Self(bytes)
    }
}

impl fmt::Display for Oid {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(out, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl Serialize for Oid {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Oid {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let input = String::deserialize(deserializer)?;
        Self::parse(&input).map_err(serde::de::Error::custom)
    }
}

/// A module in the fixed Invoice fixture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Module {
    Net,
    Tax,
    Total,
    Summary,
}

impl Module {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Net => "net",
            Self::Tax => "tax",
            Self::Total => "total",
            Self::Summary => "summary",
        }
    }

    pub(crate) fn expected(self) -> u16 {
        match self {
            Self::Net => 100,
            Self::Tax => 22,
            Self::Total => 122,
            Self::Summary => 200,
        }
    }
}

/// An Invoice graph node and its pinned dependencies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: Module,
    pub needs: Vec<Module>,
}

/// The deterministic Invoice dependency graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Graph {
    pub limit: u8,
    pub nodes: Vec<Node>,
}

impl Graph {
    /// The fixed graph of the local synthetic fixture.
    pub fn local() -> Self {
        Self::invoice(None)
    }

    pub(crate) fn invoice(runtime: Option<Runtime>) -> Self {
        use Module::{Net, Summary, Tax, Total};
        let mut nodes = vec![
            Node {
                id: Net,
                needs: vec![],
            },
            Node {
                id: Tax,
                needs: vec![],
            },
            Node {
                id: Total,
                needs: vec![Net, Tax],
            },
        ];
        if runtime.is_none() {
            nodes.push(Node {
                id: Summary,
                needs: vec![Net],
            });
        }
        Self { limit: 2, nodes }
    }

    /// Returns a stable topological ordering.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid sizes, repeated IDs or edges, unknown parents or cycles.
    pub fn ordered(mut self) -> Result<Self, PlanError> {
        require((1..=2).contains(&self.limit) && (1..=4).contains(&self.nodes.len()))?;
        let ids: BTreeSet<_> = self.nodes.iter().map(|node| node.id).collect();
        require(ids.len() == self.nodes.len())?;
        for node in &self.nodes {
            let unique: BTreeSet<_> = node.needs.iter().copied().collect();
            require(
                unique.len() <= 2 && unique.len() == node.needs.len() && unique.is_subset(&ids),
            )?;
        }
        let mut pending = std::mem::take(&mut self.nodes);
        let mut emitted = BTreeSet::new();
        while !pending.is_empty() {
            let (ready, waiting): (Vec<_>, Vec<_>) = pending
                .into_iter()
                .partition(|node| node.needs.iter().all(|id| emitted.contains(id)));
            require(!ready.is_empty())?;
            emitted.extend(ready.iter().map(|node| node.id));
            self.nodes.extend(ready);
            pending = waiting;
        }
        Ok(self)
    }
}

/// Synthetic worker behavior selected before the run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scenario {
    #[default]
    Standard,
    Conflict,
    Exhausted,
}

/// Per-run concurrency, dispatch and time limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Limits {
    pub concurrency: u8,
    pub turns: u8,
    pub duration_ms: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            concurrency: 2,
            turns: 8,
            duration_ms: 300_000,
        }
    }
}

impl Limits {
    /// Reject requests outside the supported per-run budget.
    pub fn validate(self) -> Result<(), PlanError> {
        require(
            (1..=2).contains(&self.concurrency)
                && (1..=8).contains(&self.turns)
                && (1..=900_000).contains(&self.duration_ms),
        )
    }
}

/// The owner of a legacy external execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Runtime {
    T3,
}

/// Immutable metadata recorded in the first event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Seed {
    pub at: u64,
    pub run: Uuid,
    pub base_sha: Oid,
    pub scenario: Scenario,
    pub graph: Graph,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<Limits>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime: Option<Runtime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dispatch_version: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviewer_lease: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs: Option<crate::InvoiceInputs>,
}

impl Seed {
    /// Expected arithmetic result for this exact seed and module.
    pub fn expected(&self, task: Module) -> u16 {
        let Some(inputs) = self.inputs else {
            return task.expected();
        };
        match task {
            Module::Net => inputs.net,
            Module::Tax => inputs.tax,
            Module::Total => inputs.net.saturating_add(inputs.tax),
            Module::Summary => task.expected(),
        }
    }
    fn validate(&self) -> Result<(), PlanError> {
        require(
            self.inputs
                .is_none_or(|i| self.runtime == Some(Runtime::T3) && i.valid()),
        )?;
        require(self.graph.clone().ordered()? == Graph::invoice(self.runtime))?;
        require(
            self.dispatch_version.is_none_or(|v| v == 2) && self.reviewer_lease.is_none_or(|v| v),
        )?;
        self.limits.map_or(Ok(()), Limits::validate)
    }
}

/// A single attempt and its exact parent objects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub task: Module,
    pub attempt: u8,
    pub parents: Vec<Oid>,
}

impl Job {
    pub(crate) fn name(&self) -> String {
        format!("{}-{}", self.task.name(), self.attempt)
    }
}

/// The outcome of one independent check bound to the reviewed SHA.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Vote {
    pub sha: Oid,
    pub pass: bool,
}

/// The thread and exact checkout identity of a legacy T3 turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Turn {
    pub project_id: String,
    pub thread_id: String,
    pub run_id: String,
    pub worktree: String,
    pub input_sha: Oid,
    pub started_at: u64,
    pub completed_at: u64,
}

impl Turn {
    fn validate(&self) -> Result<(), PlanError> {
        let valid_id = |id: &str| {
            (1..=100).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'%' | b'-'))
        };
        require(
            valid_id(&self.project_id)
                && valid_id(&self.thread_id)
                && valid_id(&self.run_id)
                && (1..=160).contains(&self.worktree.len())
                && self
                    .worktree
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && self.started_at <= MAX_TIME
                && self.completed_at <= MAX_TIME,
        )
    }
}

/// A review of the final T3 candidate and its arithmetic test.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateReview {
    pub sha: Oid,
    pub tests: String,
    pub pass: bool,
    pub turn: Turn,
}

/// Independent scope and arithmetic checks on one attempt commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub task: Module,
    pub attempt: u8,
    pub parents: Vec<Oid>,
    pub sha: Oid,
    pub scope: Vote,
    pub arithmetic: Vote,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unchanged: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<Turn>,
}

impl Review {
    pub(crate) fn job(&self) -> Job {
        Job {
            task: self.task,
            attempt: self.attempt,
            parents: self.parents.clone(),
        }
    }

    /// Returns the council verdict for this exact revision.
    ///
    /// # Errors
    ///
    /// Returns an error if either vote names a different revision or a no-op contradicts the verdict.
    pub fn passed(&self) -> Result<bool, PlanError> {
        require(self.scope.sha == self.sha && self.arithmetic.sha == self.sha)?;
        require(
            self.unchanged
                .is_none_or(|v| v && self.attempt == 2 && !self.arithmetic.pass),
        )?;
        Ok(self.scope.pass && self.arithmetic.pass)
    }
}

/// An exact reviewed source accepted into an integration request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub task: Module,
    pub attempt: u8,
    pub parents: Vec<Oid>,
    pub sha: Oid,
}

/// The sole supported Invoice project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Project {
    #[serde(rename = "invoice-toy")]
    Invoice,
}

/// The approval action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalAction {
    Integrate,
}

/// The only publication destination permitted by the Invoice profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Destination {
    #[serde(rename = "refs/forgecrade/private/invoice")]
    Invoice,
}

impl Destination {
    /// The exact Git reference updated after approval.
    pub const REF: &'static str = "refs/forgecrade/private/invoice";
}

/// Risk category of the synthetic local integration effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    Local,
}

/// The authorized reviewer for the synthetic Invoice run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Actor {
    LocalReviewer,
}

/// Approval bound to the actor, attempt commits, exact base, destination and validity window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Approval {
    pub run: Uuid,
    pub base_sha: Oid,
    pub destination: Destination,
    pub sources: Vec<Source>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate_sha: Option<Oid>,
    pub schema: u8,
    pub id: Uuid,
    project: Project,
    pub actor: Actor,
    pub action: ApprovalAction,
    pub risk: Risk,
    pub command_hash: String,
    pub expires_at: u64,
}

/// Operator choice for the displayed exact approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Choice {
    Approve,
    Reject,
}

/// One explicit action on a bound integration gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub gate: Approval,
    pub choice: Choice,
}

/// A command that pauses, resumes or cancels an active Invoice plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ControlAction {
    Pause,
    Resume,
    Cancel,
}

/// An idempotent control request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Control {
    pub run: Uuid,
    pub key: Uuid,
    pub actor: Actor,
    pub action: ControlAction,
}

/// A historical command recorded by the legacy beta dashboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DashboardCommand {
    project: Project,
    pub run: Uuid,
    pub key: Uuid,
    pub action: DashboardAction,
}

/// Available historical dashboard commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DashboardAction {
    Start,
    Reconcile,
    Cancel,
}

/// A reservation fenced by event sequence and process identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lease {
    pub token: u64,
    pub pid: u32,
}

impl Lease {
    fn active(self, at: u64) -> Result<ActiveLease, PlanError> {
        require(self.token > 0 && (1..=4_194_304).contains(&self.pid))?;
        let expires_at = at + LEASE_MS;
        require(expires_at <= MAX_TIME)?;
        Ok(ActiveLease {
            token: self.token,
            pid: self.pid,
            expires_at,
        })
    }
}

/// Replayed lease. The process ID remains local to recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveLease {
    pub token: u64,
    #[serde(skip_serializing)]
    pub(crate) pid: u32,
    pub expires_at: u64,
}

/// Reason why a lease ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StopReason {
    Uncertain,
    Expired,
    Interrupted,
    Cancel,
}

/// Unresolved state of an abandoned or expired reservation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Hold {
    Unconfirmed,
    Uncertain,
    Interrupted,
    Expired,
}

/// Exhausted dimension of the execution budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BudgetLimit {
    Turns,
    Duration,
}

/// Strict legacy-compatible events stored in the Invoice journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum PlanEvent {
    Planned(Seed),
    Reserved {
        at: u64,
        jobs: Vec<Job>,
        #[serde(skip_serializing_if = "Option::is_none")]
        lease: Option<Lease>,
    },
    DashboardRequested {
        at: u64,
        command: DashboardCommand,
    },
    CandidateReserved {
        at: u64,
        lease: Lease,
    },
    Unconfirmed {
        at: u64,
        token: u64,
    },
    Heartbeat {
        at: u64,
        token: u64,
    },
    Reclaimed {
        at: u64,
        lease: Lease,
    },
    Controlled {
        at: u64,
        command: Control,
    },
    Stopped {
        at: u64,
        token: u64,
        reason: StopReason,
    },
    Limited {
        at: u64,
        reason: BudgetLimit,
    },
    Reviewed {
        at: u64,
        reviews: Vec<Review>,
    },
    CandidateReviewed {
        at: u64,
        review: CandidateReview,
    },
    CandidatePaused {
        at: u64,
    },
    Requested {
        at: u64,
        gate: Approval,
    },
    Decided {
        at: u64,
        decision: Decision,
        #[serde(skip_serializing_if = "Option::is_none")]
        snapshot: Option<String>,
    },
    Conflict {
        at: u64,
    },
    Invalidated {
        at: u64,
    },
    Integrated {
        at: u64,
        sha: Oid,
    },
}

/// Timeline event labels without process IDs, internal keys or raw payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EventKind {
    Planned,
    Reserved,
    DashboardRequested,
    CandidateReserved,
    Unconfirmed,
    Heartbeat,
    Reclaimed,
    Controlled,
    Stopped,
    Limited,
    Reviewed,
    CandidateReviewed,
    CandidatePaused,
    Requested,
    Decided,
    Conflict,
    Invalidated,
    Integrated,
}

/// Safe command correlation without actor or authorization payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditCommand {
    pub run: Uuid,
    pub key: Uuid,
    pub action: ControlAction,
}

/// Decision summary excludes snapshots, paths and approval material.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AuditDecision {
    pub run: Uuid,
    pub gate_id: Uuid,
    pub choice: Choice,
}

/// Typed cause of a terminal or budget event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AuditReason {
    Stop(StopReason),
    Limit(BudgetLimit),
}

/// Correlation only. The process identifier is deliberately excluded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditLease {
    pub token: u64,
}

/// The candidate verdict excludes the provider session and worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditVerdict {
    pub sha: Oid,
    pub pass: bool,
    pub tests: String,
}

/// A read-only audit entry with its original journal order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AuditEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_sha: Option<Oid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scenario: Option<Scenario>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub graph: Option<Graph>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime: Option<Runtime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<Limits>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jobs: Option<Vec<Job>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lease: Option<AuditLease>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviews: Option<Vec<Review>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<AuditVerdict>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gate_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sources: Option<Vec<Source>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate_sha: Option<Oid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha: Option<Oid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dashboard: Option<DashboardCommand>,
    pub sequence: u64,
    pub at: u64,
    pub kind: EventKind,
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<AuditCommand>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<AuditDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<AuditReason>,
}

impl PlanEvent {
    pub(crate) fn audit(&self, sequence: u64) -> AuditEntry {
        use EventKind as K;
        let (at, kind, detail) = match self {
            Self::Planned(seed) => (seed.at, K::Planned, None),
            Self::Reserved { at, .. } => (*at, K::Reserved, None),
            Self::DashboardRequested { at, .. } => (*at, K::DashboardRequested, None),
            Self::CandidateReserved { at, .. } => (*at, K::CandidateReserved, None),
            Self::Unconfirmed { at, .. } => (*at, K::Unconfirmed, None),
            Self::Heartbeat { at, .. } => (*at, K::Heartbeat, None),
            Self::Reclaimed { at, .. } => (*at, K::Reclaimed, None),
            Self::Controlled { at, command } => (
                *at,
                K::Controlled,
                Some(format!("{:?}", command.action).to_ascii_lowercase()),
            ),
            Self::Stopped { at, reason, .. } => (
                *at,
                K::Stopped,
                Some(format!("{reason:?}").to_ascii_lowercase()),
            ),
            Self::Limited { at, reason } => (
                *at,
                K::Limited,
                Some(format!("{reason:?}").to_ascii_lowercase()),
            ),
            Self::Reviewed { at, .. } => (*at, K::Reviewed, None),
            Self::CandidateReviewed { at, .. } => (*at, K::CandidateReviewed, None),
            Self::CandidatePaused { at } => (*at, K::CandidatePaused, None),
            Self::Requested { at, .. } => (*at, K::Requested, None),
            Self::Decided { at, decision, .. } => (
                *at,
                K::Decided,
                Some(format!("{:?}", decision.choice).to_ascii_lowercase()),
            ),
            Self::Conflict { at } => (*at, K::Conflict, None),
            Self::Invalidated { at } => (*at, K::Invalidated, None),
            Self::Integrated { at, .. } => (*at, K::Integrated, None),
        };
        let mut entry = AuditEntry {
            run: None,
            base_sha: None,
            scenario: None,
            graph: None,
            runtime: None,
            limits: None,
            jobs: None,
            lease: None,
            token: None,
            reviews: None,
            review: None,
            gate_id: None,
            expires_at: None,
            sources: None,
            candidate_sha: None,
            sha: None,
            dashboard: None,
            at,
            kind,
            sequence,
            command: match self {
                Self::Controlled { command, .. } => Some(AuditCommand {
                    run: command.run,
                    key: command.key,
                    action: command.action,
                }),
                _ => None,
            },
            decision: match self {
                Self::Decided { decision, .. } => Some(AuditDecision {
                    run: decision.gate.run,
                    gate_id: decision.gate.id,
                    choice: decision.choice,
                }),
                _ => None,
            },
            reason: match self {
                Self::Limited { reason, .. } => Some(AuditReason::Limit(*reason)),
                Self::Stopped { reason, .. } => Some(AuditReason::Stop(*reason)),
                _ => None,
            },
            detail,
        };
        match self {
            Self::Planned(seed) => {
                entry.run = Some(seed.run);
                entry.base_sha = Some(seed.base_sha);
                entry.scenario = Some(seed.scenario);
                entry.graph = Some(seed.graph.clone());
                entry.runtime = seed.runtime;
                entry.limits = seed.limits;
            }
            Self::Reserved { jobs, lease, .. } => {
                entry.jobs = Some(jobs.clone());
                entry.lease = lease.map(|l| AuditLease { token: l.token });
            }
            Self::DashboardRequested { command, .. } => entry.dashboard = Some(*command),
            Self::CandidateReserved { lease, .. } | Self::Reclaimed { lease, .. } => {
                entry.lease = Some(AuditLease { token: lease.token })
            }
            Self::Unconfirmed { token, .. }
            | Self::Heartbeat { token, .. }
            | Self::Stopped { token, .. } => entry.token = Some(*token),
            Self::Reviewed { reviews, .. } => {
                entry.reviews = Some(
                    reviews
                        .iter()
                        .cloned()
                        .map(|mut review| {
                            review.turn = None;
                            review
                        })
                        .collect(),
                )
            }
            Self::CandidateReviewed { review, .. } => {
                entry.review = Some(AuditVerdict {
                    sha: review.sha,
                    pass: review.pass,
                    tests: review.tests.clone(),
                })
            }
            Self::Requested { gate, .. } => {
                entry.run = Some(gate.run);
                entry.gate_id = Some(gate.id);
                entry.base_sha = Some(gate.base_sha);
                entry.expires_at = Some(gate.expires_at);
                entry.sources = Some(gate.sources.clone());
                entry.candidate_sha = gate.candidate_sha;
            }
            Self::Integrated { sha, .. } => entry.sha = Some(*sha),
            Self::Controlled { .. }
            | Self::Limited { .. }
            | Self::CandidatePaused { .. }
            | Self::Decided { .. }
            | Self::Conflict { .. }
            | Self::Invalidated { .. } => {}
        }
        entry
    }

    fn at(&self) -> u64 {
        match self {
            Self::Planned(seed) => seed.at,
            Self::Reserved { at, .. }
            | Self::DashboardRequested { at, .. }
            | Self::CandidateReserved { at, .. }
            | Self::Unconfirmed { at, .. }
            | Self::Heartbeat { at, .. }
            | Self::Reclaimed { at, .. }
            | Self::Controlled { at, .. }
            | Self::Stopped { at, .. }
            | Self::Limited { at, .. }
            | Self::Reviewed { at, .. }
            | Self::CandidateReviewed { at, .. }
            | Self::CandidatePaused { at }
            | Self::Requested { at, .. }
            | Self::Decided { at, .. }
            | Self::Conflict { at }
            | Self::Invalidated { at }
            | Self::Integrated { at, .. } => *at,
        }
    }
}

/// The active or terminal disposition of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Running,
    Cancelling,
    Cancelled,
    BudgetExhausted,
    Reserved,
    Exhausted,
    AwaitingApproval,
    Approved,
    Rejected,
    Invalidated,
    Conflict,
    Integrated,
}

/// The validated, read-only projection of an Invoice journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    #[serde(serialize_with = "serialize_seed")]
    pub seed: Seed,
    pub status: Status,
    pub paused: bool,
    pub turns: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lease: Option<ActiveLease>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hold: Option<Hold>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<BudgetLimit>,
    pub reviews: Vec<Review>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate: Option<CandidateReview>,
    pub pending: Vec<Job>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gate: Option<Approval>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<Decision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integrated_sha: Option<Oid>,
}

fn serialize_seed<S: serde::Serializer>(seed: &Seed, serializer: S) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct Planned<'a> {
        kind: &'static str,
        #[serde(flatten)]
        seed: &'a Seed,
    }
    Planned {
        kind: "planned",
        seed,
    }
    .serialize(serializer)
}

impl Plan {
    fn new(seed: Seed) -> Self {
        Self {
            seed,
            status: Status::Running,
            paused: false,
            turns: 0,
            lease: None,
            hold: None,
            limit: None,
            reviews: Vec::new(),
            candidate: None,
            pending: Vec::new(),
            gate: None,
            decision: None,
            snapshot: None,
            integrated_sha: None,
        }
    }

    fn latest(&self, task: Module) -> Option<&Review> {
        self.reviews.iter().rev().find(|review| review.task == task)
    }

    /// Returns the next deterministic wave of ready jobs in graph order.
    ///
    /// # Errors
    ///
    /// Returns an error for an incoherent review chain or an exhausted retry.
    pub fn next_wave(&self) -> Result<Vec<Job>, PlanError> {
        let mut jobs = Vec::new();
        for node in &self.seed.graph.nodes {
            let prior = self.latest(node.id);
            if let Some(review) = prior
                && review.passed()?
            {
                continue;
            }
            let mut parents = Vec::with_capacity(node.needs.len());
            for id in &node.needs {
                if let Some(review) = self.latest(*id)
                    && review.passed()?
                {
                    parents.push(review.sha);
                }
            }
            if parents.len() != node.needs.len() {
                continue;
            }
            let attempt = if let Some(review) = prior {
                require(review.attempt == 1)?;
                parents = vec![review.sha];
                2
            } else {
                if parents.is_empty() {
                    parents.push(self.seed.base_sha);
                }
                1
            };
            jobs.push(Job {
                task: node.id,
                attempt,
                parents,
            });
            if jobs.len()
                == usize::from(
                    self.seed
                        .limits
                        .map_or(self.seed.graph.limit, |l| l.concurrency),
                )
            {
                break;
            }
        }
        Ok(jobs)
    }

    pub(crate) fn limit_reason(&self, at: u64, jobs: usize) -> Option<BudgetLimit> {
        let limit = self.seed.limits?;
        if at.saturating_sub(self.seed.at) >= limit.duration_ms {
            Some(BudgetLimit::Duration)
        } else if usize::from(self.turns) + jobs > usize::from(limit.turns) {
            Some(BudgetLimit::Turns)
        } else {
            None
        }
    }

    pub(crate) fn lease_expired(&self, at: u64) -> bool {
        self.lease
            .is_some_and(|lease| at >= lease.expires_at || self.limit_reason(at, 0).is_some())
    }

    pub(crate) fn needs_reviewer(&self) -> Result<bool, PlanError> {
        Ok(self.seed.runtime.is_some() && self.candidate.is_none() && self.next_wave()?.is_empty())
    }

    pub(crate) fn approval(&self, id: Uuid, at: u64) -> Result<Approval, PlanError> {
        require(self.seed.runtime.is_none() || self.candidate.as_ref().is_some_and(|c| c.pass))?;
        let sources = self
            .seed
            .graph
            .nodes
            .iter()
            .map(|node| {
                let review = self.latest(node.id).ok_or(PlanError)?;
                require(review.passed()?)?;
                Ok(Source {
                    task: review.task,
                    attempt: review.attempt,
                    parents: review.parents.clone(),
                    sha: review.sha,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let candidate_sha = self.candidate.as_ref().map(|review| review.sha);
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Command<'a> {
            run: Uuid,
            base_sha: Oid,
            destination: Destination,
            sources: &'a [Source],
            #[serde(skip_serializing_if = "Option::is_none")]
            candidate_sha: Option<Oid>,
        }
        let command = Command {
            run: self.seed.run,
            base_sha: self.seed.base_sha,
            destination: Destination::Invoice,
            sources: &sources,
            candidate_sha,
        };
        let bytes = serde_json::to_vec(&command).map_err(|_| PlanError)?;
        let expires_at = at
            .checked_add(APPROVAL_MS)
            .filter(|time| *time <= MAX_TIME)
            .ok_or(PlanError)?;
        Ok(Approval {
            run: command.run,
            base_sha: command.base_sha,
            destination: command.destination,
            sources,
            candidate_sha,
            schema: 1,
            id,
            project: Project::Invoice,
            actor: Actor::LocalReviewer,
            action: ApprovalAction::Integrate,
            risk: Risk::Local,
            command_hash: Sha256::digest(bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
            expires_at,
        })
    }
}

/// Validate an event sequence and reconstruct a single Invoice plan.
///
/// # Errors
///
/// Returns an error when the history is empty or violates a schema or transition invariant.
pub fn replay(events: &[PlanEvent]) -> Result<Plan, PlanError> {
    let Some(PlanEvent::Planned(seed)) = events.first() else {
        return Err(PlanError);
    };
    seed.validate()?;
    require(seed.at <= MAX_TIME)?;
    let mut plan = Plan::new(seed.clone());
    let mut keys = BTreeSet::new();
    let mut last_time = seed.at;
    let mut reviewer_reserved = false;

    for (index, event) in events.iter().enumerate().skip(1) {
        let at = event.at();
        let sequence = index as u64 + 1;
        require(at >= last_time && at <= MAX_TIME)?;
        last_time = at;
        match event {
            PlanEvent::Planned(_) => return Err(PlanError),
            PlanEvent::DashboardRequested { command, .. } => {
                require(command.run == seed.run && keys.insert(command.key))?;
                require(match command.action {
                    DashboardAction::Start => index == 1,
                    DashboardAction::Cancel => seed.runtime.is_some(),
                    DashboardAction::Reconcile => plan.hold.is_some(),
                })?;
            }
            PlanEvent::CandidateReserved { lease, .. } => {
                require(plan.status == Status::Running && !plan.paused && plan.needs_reviewer()?)?;
                require(plan.limit_reason(at, 1).is_none() && lease.token == sequence)?;
                reviewer_reserved = true;
                plan.turns += 1;
                plan.hold = None;
                plan.lease = Some(lease.active(at)?);
                plan.status = Status::Reserved;
            }
            PlanEvent::Unconfirmed { token, .. } => {
                require(
                    seed.runtime.is_some() && plan.lease.is_some_and(|lease| lease.token == *token),
                )?;
                plan.lease = None;
                plan.hold = Some(Hold::Unconfirmed);
            }
            PlanEvent::Controlled { command, .. } => {
                require(command.run == seed.run && keys.insert(command.key))?;
                require(matches!(
                    plan.status,
                    Status::Running | Status::Reserved | Status::AwaitingApproval
                ))?;
                match command.action {
                    ControlAction::Cancel => {
                        plan.status = if plan.lease.is_some()
                            || (seed.runtime.is_some() && plan.status == Status::Reserved)
                        {
                            Status::Cancelling
                        } else {
                            Status::Cancelled
                        };
                        plan.paused = false;
                    }
                    ControlAction::Pause | ControlAction::Resume => {
                        require(plan.paused == (command.action == ControlAction::Resume))?;
                        plan.paused = command.action == ControlAction::Pause;
                    }
                }
            }
            PlanEvent::Heartbeat { token, .. } => {
                let mut lease = plan.lease.ok_or(PlanError)?;
                require(
                    plan.status == Status::Reserved
                        && lease.token == *token
                        && !plan.lease_expired(at),
                )?;
                lease.expires_at = at + LEASE_MS;
                require(lease.expires_at <= MAX_TIME)?;
                plan.lease = Some(lease);
            }
            PlanEvent::Reclaimed { lease, .. } => {
                require(
                    seed.runtime.is_some()
                        && plan.status == Status::Reserved
                        && plan.lease.is_none()
                        && !plan.paused,
                )?;
                require(plan.limit_reason(at, 0).is_none() && lease.token == sequence)?;
                plan.hold = None;
                plan.lease = Some(lease.active(at)?);
            }
            PlanEvent::Stopped { token, reason, .. } => {
                let cancellation_without_owner = plan.status == Status::Cancelling
                    && plan.lease.is_none()
                    && *reason == StopReason::Cancel
                    && *token == sequence;
                require(
                    plan.lease.is_some_and(|lease| lease.token == *token)
                        || cancellation_without_owner,
                )?;
                if *reason == StopReason::Cancel {
                    require(plan.status == Status::Cancelling)?;
                    plan.hold = None;
                    plan.status = Status::Cancelled;
                } else {
                    require(plan.status == Status::Reserved)?;
                    plan.hold = Some(match reason {
                        StopReason::Uncertain => Hold::Uncertain,
                        StopReason::Interrupted => Hold::Interrupted,
                        StopReason::Expired => {
                            require(plan.lease.is_some_and(|lease| at >= lease.expires_at))?;
                            Hold::Expired
                        }
                        StopReason::Cancel => return Err(PlanError),
                    });
                }
                plan.lease = None;
            }
            PlanEvent::Limited { reason, .. } => {
                require(
                    plan.lease.is_none()
                        && matches!(plan.status, Status::Running | Status::Reserved),
                )?;
                let jobs = if plan.status == Status::Running {
                    if plan.needs_reviewer()? {
                        1
                    } else {
                        plan.next_wave()?.len()
                    }
                } else {
                    0
                };
                require(plan.limit_reason(at, jobs) == Some(*reason))?;
                plan.status = Status::BudgetExhausted;
                plan.limit = Some(*reason);
            }
            PlanEvent::Reserved { jobs, lease, .. } => {
                require(
                    plan.status == Status::Running
                        && !plan.paused
                        && !jobs.is_empty()
                        && *jobs == plan.next_wave()?,
                )?;
                if let Some(lease) = lease {
                    require(
                        plan.limit_reason(at, jobs.len()).is_none() && lease.token == sequence,
                    )?;
                    plan.lease = Some(lease.active(at)?);
                } else {
                    require(seed.limits.is_none())?;
                }
                plan.turns += u8::try_from(jobs.len()).map_err(|_| PlanError)?;
                plan.pending.clone_from(jobs);
                plan.status = Status::Reserved;
            }
            PlanEvent::Reviewed { reviews, .. } => {
                require(
                    plan.status == Status::Reserved
                        && !plan.lease_expired(at)
                        && !reviews.is_empty()
                        && plan.pending.len() == reviews.len(),
                )?;
                plan.lease = None;
                plan.hold = None;
                let mut scope_failed = false;
                let mut retry_failed = false;
                for (job, review) in plan.pending.drain(..).zip(reviews) {
                    require(
                        job == review.job() && !plan.reviews.iter().any(|r| r.sha == review.sha),
                    )?;
                    require(seed.runtime.is_some() == review.turn.is_some())?;
                    if let Some(turn) = &review.turn {
                        turn.validate()?;
                    }
                    scope_failed |= !review.scope.pass;
                    retry_failed |= !review.passed()? && review.attempt == 2;
                    plan.reviews.push(review.clone());
                }
                plan.status = if scope_failed {
                    Status::Invalidated
                } else if retry_failed {
                    Status::Exhausted
                } else {
                    Status::Running
                };
            }
            PlanEvent::CandidateReviewed { review, .. } => {
                if plan.status == Status::Running {
                    require(seed.reviewer_lease.is_none() && !reviewer_reserved)?;
                    plan.turns += 1;
                } else {
                    require(
                        plan.status == Status::Reserved
                            && plan.lease.is_some()
                            && plan.pending.is_empty()
                            && !plan.lease_expired(at),
                    )?;
                    plan.lease = None;
                    plan.status = Status::Running;
                }
                require(
                    seed.runtime.is_some()
                        && plan.status == Status::Running
                        && plan.needs_reviewer()?,
                )?;
                require(
                    review.tests == "invoice-arithmetic"
                        && plan
                            .latest(Module::Total)
                            .is_some_and(|total| total.sha == review.sha)
                        && review.turn.input_sha == review.sha
                        && !plan.reviews.iter().any(|module| {
                            module
                                .turn
                                .as_ref()
                                .is_some_and(|turn| turn.thread_id == review.turn.thread_id)
                        }),
                )?;
                review.turn.validate()?;
                plan.hold = None;
                plan.candidate = Some(review.clone());
                if !review.pass {
                    plan.status = Status::Invalidated;
                }
            }
            PlanEvent::CandidatePaused { .. } => {
                require(
                    seed.runtime.is_some()
                        && plan.status == Status::Running
                        && plan.candidate.is_none(),
                )?;
                plan.hold = Some(Hold::Uncertain);
            }
            PlanEvent::Requested { gate, .. } => {
                require(
                    plan.status == Status::Running
                        && !plan.paused
                        && plan.limit_reason(at, 0).is_none()
                        && *gate == plan.approval(gate.id, at)?,
                )?;
                plan.gate = Some(gate.clone());
                plan.status = Status::AwaitingApproval;
            }
            PlanEvent::Decided {
                decision, snapshot, ..
            } => {
                require(
                    plan.status == Status::AwaitingApproval
                        && !plan.paused
                        && plan.gate.as_ref() == Some(&decision.gate)
                        && at < decision.gate.expires_at,
                )?;
                if let Some(snapshot) = snapshot {
                    let hash = snapshot.strip_prefix("v2:").unwrap_or(snapshot);
                    require(
                        hash.len() == 64
                            && hash
                                .bytes()
                                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                    )?;
                }
                plan.snapshot.clone_from(snapshot);
                plan.decision = Some(decision.clone());
                plan.status = match decision.choice {
                    Choice::Approve => Status::Approved,
                    Choice::Reject => Status::Rejected,
                };
            }
            PlanEvent::Invalidated { .. } => {
                require(
                    !plan.lease_expired(at)
                        && matches!(
                            plan.status,
                            Status::Running
                                | Status::Reserved
                                | Status::AwaitingApproval
                                | Status::Approved
                        ),
                )?;
                plan.lease = None;
                plan.status = Status::Invalidated;
            }
            PlanEvent::Integrated { sha, .. } => {
                require(
                    plan.status == Status::Approved
                        && plan
                            .gate
                            .as_ref()
                            .and_then(|gate| gate.candidate_sha)
                            .is_none_or(|expected| expected == *sha),
                )?;
                plan.status = Status::Integrated;
                plan.integrated_sha = Some(*sha);
            }
            PlanEvent::Conflict { .. } => {
                require(plan.status == Status::Approved)?;
                plan.status = Status::Conflict;
            }
        }
        require(plan.turns <= 8 && plan.reviews.len() <= 8)?;
    }
    Ok(plan)
}

impl Control {
    /// Creates a control command with a fresh idempotency key.
    pub fn new(run: Uuid, action: ControlAction) -> Self {
        Self {
            run,
            key: Uuid::new_v4(),
            actor: Actor::LocalReviewer,
            action,
        }
    }
}
