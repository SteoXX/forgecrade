use std::collections::{BTreeMap, BTreeSet};

use forgecrade_domain::Sha;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Store, StoreError, positive_version, sha256, valid_hex};

pub(crate) const MAX_TIME: u64 = 8_640_000_000_000_000;
pub(crate) const APPROVAL_MS: u64 = 15 * 60 * 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
/// A supported M1 fixture scope.
pub enum FixtureProject {
    /// Primary synthetic project.
    AtlasDemo,
    /// Separate synthetic project used for isolation.
    LumenDemo,
}

impl FixtureProject {
    const fn db(self) -> &'static str {
        match self {
            Self::AtlasDemo => "atlas-demo",
            Self::LumenDemo => "lumen-demo",
        }
    }

    fn from_db(value: &str) -> Result<Self, StoreError> {
        match value {
            "atlas-demo" => Ok(Self::AtlasDemo),
            "lumen-demo" => Ok(Self::LumenDemo),
            _ => Err(StoreError::Invalid("fixture project scope")),
        }
    }
}

/// A request supported by the M1 synthetic fixture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FixtureTask {
    /// Export orders.
    ExportOrders,
    /// Produce theme tokens.
    ThemeTokens,
    /// Verify the cache.
    VerifyCache,
}

/// M1 run lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FixtureStatus {
    /// Intent recorded and ready to be claimed.
    Queued,
    /// Dispatch recorded with an optional observed runtime binding.
    Running,
    /// Evidence incomplete or mismatched.
    Paused,
    /// Completion observed and awaiting a bounded local decision.
    AwaitingApproval,
    /// Approved result.
    Completed,
    /// Cancelled by the runtime or rejected by the reviewer.
    Cancelled,
    /// Runtime failure.
    Failed,
}

impl FixtureStatus {
    const fn db(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::AwaitingApproval => "awaiting_approval",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }

    fn from_db(s: &str) -> Result<Self, StoreError> {
        match s {
            "queued" => Ok(Self::Queued),
            "running" => Ok(Self::Running),
            "paused" => Ok(Self::Paused),
            "awaiting_approval" => Ok(Self::AwaitingApproval),
            "completed" => Ok(Self::Completed),
            "cancelled" => Ok(Self::Cancelled),
            "failed" => Ok(Self::Failed),
            _ => Err(StoreError::Invalid("fixture status")),
        }
    }

    const fn reconcilable(self) -> bool {
        matches!(self, Self::Running | Self::Paused)
    }
}

/// Exact runtime identifiers returned by the qualified CLI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FixtureBinding {
    /// Correlated MCP thread identifier.
    pub thread_id: String,
    /// Opaque provider run identifier.
    pub runtime_run_id: String,
}

impl FixtureBinding {
    pub(crate) fn is_valid(&self) -> bool {
        Self::identifiers_valid(&self.thread_id, &self.runtime_run_id)
    }

    pub(crate) fn identifiers_valid(thread_id: &str, run_id: &str) -> bool {
        let Some(uuid) = thread_id.strip_prefix("mcp:") else {
            return false;
        };
        let Ok(parsed) = Uuid::parse_str(uuid) else {
            return false;
        };
        if parsed.hyphenated().to_string() != uuid {
            return false;
        }
        let bytes = run_id.as_bytes();
        let Some((&first, mut rest)) = bytes.split_first() else {
            return false;
        };
        if bytes.len() > 128 || !first.is_ascii_alphanumeric() {
            return false;
        }
        while let Some((&next, tail)) = rest.split_first() {
            if next == b'%' {
                let Some((encoded, next_rest)) = tail.split_at_checked(2) else {
                    return false;
                };
                if !encoded.iter().all(u8::is_ascii_hexdigit) {
                    return false;
                }
                rest = next_rest;
            } else if next.is_ascii_alphanumeric() || matches!(next, b'.' | b'_' | b':' | b'-') {
                rest = tail;
            } else {
                return false;
            }
        }
        true
    }
}

/// Closed set of operations approved by the fixture gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FixtureAction {
    /// Record the verified fixture result in the local journal.
    RecordResult,
}

/// Source of a recorded fixture transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuditActor {
    /// Runtime fixture.
    Fixture,
    /// Explicit local reviewer.
    LocalReviewer,
}

impl AuditActor {
    const fn db(self) -> &'static str {
        match self {
            Self::Fixture => "fixture",
            Self::LocalReviewer => "local-reviewer",
        }
    }
}

/// Approval gate recorded when a correlated runtime finishes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FixtureApproval {
    /// Unique single-use approval identity.
    pub id: Uuid,
    /// Approved action scope.
    pub action: FixtureAction,
    /// Expiration in milliseconds UTC.
    pub expires_at: u64,
}

/// Requested state of a fixture run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FixtureStart {
    /// Scope of this synthetic request.
    pub project_id: FixtureProject,
    /// Stable synthetic run identifier.
    pub run_id: String,
    /// Git commit on which the request is based.
    pub base_sha: Sha,
    /// Caller-supplied retry key.
    pub key: String,
    /// Task to perform.
    pub task: FixtureTask,
}

/// Decision on a valid approval gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FixtureChoice {
    /// Approve recording the result.
    Approve,
    /// Reject recording the result.
    Reject,
}

/// An explicit decision bound to the immutable gate and revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FixtureDecision {
    /// Scope of the original request.
    pub project_id: FixtureProject,
    /// Run to which the gate applies.
    pub run_id: String,
    /// Git commit to which the gate applies.
    pub base_sha: Sha,
    /// Caller-supplied retry key.
    pub key: String,
    /// Identity of the approval currently awaiting a decision.
    pub approval_id: Uuid,
    /// Reviewer identity.
    pub actor: AuditActor,
    /// Scoped action to authorize.
    pub action: FixtureAction,
    /// Explicit approve or reject choice.
    pub choice: FixtureChoice,
}

/// Durable state of an M1 fixture run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FixtureRun {
    /// Project scope.
    pub project_id: FixtureProject,
    /// Run identifier within the project.
    pub run_id: String,
    /// Exact base commit.
    pub base_sha: Sha,
    /// Requested task.
    pub task: FixtureTask,
    /// Current lifecycle state.
    pub status: FixtureStatus,
    /// Monotonic state version.
    pub version: u64,
    /// Runtime identifiers once observed.
    pub binding: Option<FixtureBinding>,
    /// Current approval if the run is awaiting a decision.
    pub approval: Option<FixtureApproval>,
}

/// State reported about one correlated runtime run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObservationStatus {
    /// Runtime is active.
    Running,
    /// Runtime reports completion. An approval is still required.
    Completed,
    /// Runtime stopped before completion.
    Cancelled,
    /// Runtime reported failure.
    Failed,
}

/// Result of inspecting the external runtime without sending another request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FixtureObservation {
    /// A correlated run and its status were confirmed.
    Observed {
        /// Runtime identifiers associated with the dispatch.
        binding: FixtureBinding,
        /// Confirmed state.
        status: ObservationStatus,
    },
    /// The effect could not be established.
    Uncertain,
}

/// Reconciliation returns the current durable record even when the caller's version is stale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciledRun {
    /// Current durable run.
    pub current: FixtureRun,
    /// Whether a writer advanced the state after the caller last read it.
    pub stale: bool,
}

/// Event kind in the M1 audit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditKind {
    /// Intent recorded.
    Requested,
    /// Single dispatch claimed.
    Dispatched,
    /// Indeterminate runtime effect.
    Uncertain,
    /// Runtime observation reconciled.
    Observed,
    /// Reviewer approved recording.
    Approved,
    /// Reviewer rejected recording.
    Rejected,
}

impl AuditKind {
    const fn db(self) -> &'static str {
        match self {
            Self::Requested => "requested",
            Self::Dispatched => "dispatched",
            Self::Uncertain => "uncertain",
            Self::Observed => "observed",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
        }
    }
    fn from_db(s: &str) -> Result<Self, StoreError> {
        match s {
            "requested" => Ok(Self::Requested),
            "dispatched" => Ok(Self::Dispatched),
            "uncertain" => Ok(Self::Uncertain),
            "observed" => Ok(Self::Observed),
            "approved" => Ok(Self::Approved),
            "rejected" => Ok(Self::Rejected),
            _ => Err(StoreError::Invalid("fixture audit event kind")),
        }
    }
}

/// Single immutable M1 audit record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AuditEvent {
    /// Global SQLite audit sequence.
    pub sequence: u64,
    /// Scope of the run.
    pub project_id: FixtureProject,
    /// Run identifier.
    pub run_id: String,
    /// Run version after the transition.
    pub version: u64,
    /// UTC timestamp in milliseconds.
    pub at: u64,
    /// Kind of transition.
    pub kind: AuditKind,
    /// Resulting state.
    pub status: FixtureStatus,
    /// Git baseline that the transition applies to.
    pub base_sha: Sha,
    /// Fixture or reviewer actor.
    pub actor: AuditActor,
    /// Gate issued or consumed by the transition.
    pub approval_id: Option<Uuid>,
}

/// Validated M1 projection of current runs and descending audit entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixtureProjection {
    /// Audited project scope.
    pub project_id: FixtureProject,
    /// Current states in descending run ID order.
    pub runs: Vec<FixtureRun>,
    /// Immutable events in descending sequence order.
    pub events: Vec<AuditEvent>,
}

impl Store {
    /// Reads the scoped M1 state and validates it against the entire audit.
    pub fn fixture_projection(
        &mut self,
        project: FixtureProject,
    ) -> Result<FixtureProjection, StoreError> {
        let tx = self.connection.transaction()?;
        let result = projection(&tx, project)?;
        tx.commit()?;
        Ok(result)
    }

    /// Records a fixture intent once for its idempotency key.
    pub fn fixture_request(
        &mut self,
        input: &FixtureStart,
        at: u64,
    ) -> Result<FixtureRun, StoreError> {
        let run = FixtureRun {
            project_id: input.project_id,
            run_id: input.run_id.clone(),
            base_sha: input.base_sha,
            task: input.task,
            status: FixtureStatus::Queued,
            version: 1,
            binding: None,
            approval: None,
        };
        let hash = sha256(serde_json::to_vec(&("start", input))?);
        command(
            &mut self.connection,
            input.project_id,
            &input.run_id,
            &input.key,
            &hash,
            at,
            |existing| {
                if existing.is_some() {
                    return Err(StoreError::Conflict("run already recorded"));
                }
                Ok((run, AuditKind::Requested, None))
            },
        )
    }

    /// Commits the dispatch marker before the application calls the runtime.
    pub fn fixture_claim(
        &mut self,
        expected: &FixtureRun,
        at: u64,
    ) -> Result<Option<FixtureRun>, StoreError> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let view = projection(&tx, expected.project_id)?;
        let current = view.runs.into_iter().find(|r| r.run_id == expected.run_id);
        let Some(mut current) =
            current.filter(|r| r == expected && r.status == FixtureStatus::Queued)
        else {
            return Ok(None);
        };
        let previous = current.version;
        current.status = FixtureStatus::Running;
        current.version = positive_version(previous)?;
        save(
            &tx,
            &current,
            Some(previous),
            AuditKind::Dispatched,
            None,
            at,
        )?;
        tx.commit()?;
        Ok(Some(current))
    }

    /// Reconciles an observed outcome using the caller's durable version.
    ///
    /// An uncertain result pauses the run. The caller must not resend a
    /// dispatch based solely on a paused result.
    pub fn fixture_reconcile(
        &mut self,
        expected: &FixtureRun,
        observation: FixtureObservation,
        at: u64,
    ) -> Result<ReconciledRun, StoreError> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let view = projection(&tx, expected.project_id)?;
        let mut current = view
            .runs
            .into_iter()
            .find(|r| r.run_id == expected.run_id)
            .ok_or(StoreError::Conflict("unknown run"))?;
        if expected.version != current.version {
            return Ok(ReconciledRun {
                current,
                stale: true,
            });
        }
        if !current.status.reconcilable() {
            return Err(StoreError::Conflict("run is not reconcilable"));
        }
        let previous = current.version;
        if let Some(kind) = reconcile(&mut current, observation, at)? {
            current.version = positive_version(previous)?;
            save(
                &tx,
                &current,
                Some(previous),
                kind,
                current.approval.as_ref().map(|gate| gate.id),
                at,
            )?;
        }
        tx.commit()?;
        Ok(ReconciledRun {
            current,
            stale: false,
        })
    }

    /// Consumes an existing decision gate exactly once.
    pub fn fixture_decide(
        &mut self,
        input: &FixtureDecision,
        at: u64,
    ) -> Result<FixtureRun, StoreError> {
        if input.actor != AuditActor::LocalReviewer || !valid_uuid(input.approval_id) {
            return Err(StoreError::Conflict(
                "invalid fixture reviewer or approval ID",
            ));
        }
        let hash = sha256(serde_json::to_vec(&("decision", input))?);
        command(
            &mut self.connection,
            input.project_id,
            &input.run_id,
            &input.key,
            &hash,
            at,
            |existing| {
                let mut run = existing.ok_or(StoreError::Conflict("unknown run"))?;
                let gate = run
                    .approval
                    .take()
                    .ok_or(StoreError::Conflict("no pending gate"))?;
                if run.status != FixtureStatus::AwaitingApproval
                    || run.base_sha != input.base_sha
                    || gate.id != input.approval_id
                    || gate.action != input.action
                    || gate
                        .expires_at
                        .checked_sub(APPROVAL_MS)
                        .is_none_or(|issued| at < issued)
                    || at >= gate.expires_at
                {
                    return Err(StoreError::Conflict("stale or mismatched approval"));
                }
                let kind = match input.choice {
                    FixtureChoice::Approve => {
                        run.status = FixtureStatus::Completed;
                        AuditKind::Approved
                    }
                    FixtureChoice::Reject => {
                        run.status = FixtureStatus::Cancelled;
                        AuditKind::Rejected
                    }
                };
                run.version = positive_version(run.version)?;
                Ok((run, kind, Some(gate.id)))
            },
        )
    }
}

fn reconcile(
    run: &mut FixtureRun,
    observation: FixtureObservation,
    at: u64,
) -> Result<Option<AuditKind>, StoreError> {
    let confirmed = match observation {
        FixtureObservation::Observed { binding, status }
            if binding.is_valid()
                && run
                    .binding
                    .as_ref()
                    .is_none_or(|current| current == &binding) =>
        {
            Some((binding, status))
        }
        _ => None,
    };
    let Some((binding, state)) = confirmed else {
        if run.status == FixtureStatus::Paused {
            return Ok(None);
        }
        run.status = FixtureStatus::Paused;
        return Ok(Some(AuditKind::Uncertain));
    };
    if run.binding.is_some()
        && run.status == FixtureStatus::Running
        && state == ObservationStatus::Running
    {
        return Ok(None);
    }
    run.binding = Some(binding);
    run.status = match state {
        ObservationStatus::Running => FixtureStatus::Running,
        ObservationStatus::Cancelled => FixtureStatus::Cancelled,
        ObservationStatus::Failed => FixtureStatus::Failed,
        ObservationStatus::Completed => {
            let expires_at = at
                .checked_add(APPROVAL_MS)
                .filter(|at| *at <= MAX_TIME)
                .ok_or(StoreError::Conflict("unrepresentable approval deadline"))?;
            run.approval = Some(FixtureApproval {
                id: Uuid::new_v4(),
                action: FixtureAction::RecordResult,
                expires_at,
            });
            FixtureStatus::AwaitingApproval
        }
    };
    Ok(Some(AuditKind::Observed))
}

fn command(
    db: &mut Connection,
    project: FixtureProject,
    id: &str,
    key: &str,
    hash: &str,
    at: u64,
    make: impl FnOnce(Option<FixtureRun>) -> Result<(FixtureRun, AuditKind, Option<Uuid>), StoreError>,
) -> Result<FixtureRun, StoreError> {
    if !valid_id(id) || !valid_key(key) || at > MAX_TIME {
        return Err(StoreError::Conflict("invalid fixture request context"));
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let view = projection(&tx, project)?;
    let current = view.runs.into_iter().find(|r| r.run_id == id);
    let receipt: Option<(String, String)> = tx
        .query_row(
            "SELECT run,hash FROM operations WHERE project=?1 AND key=?2",
            params![project.db(), key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((run, digest)) = receipt {
        if run != id || digest != hash {
            return Err(StoreError::Conflict("different fixture request for key"));
        }
        return current.ok_or(StoreError::Invalid("missing receipt owner"));
    }
    let previous = current.as_ref().map(|run| run.version);
    let (run, kind, approval) = make(current)?;
    save(&tx, &run, previous, kind, approval, at)?;
    tx.execute(
        "INSERT INTO operations(project,key,run,hash) VALUES (?1,?2,?3,?4)",
        params![project.db(), key, id, hash],
    )?;
    tx.commit()?;
    Ok(run)
}

fn save(
    db: &Connection,
    run: &FixtureRun,
    previous: Option<u64>,
    kind: AuditKind,
    approval: Option<Uuid>,
    at: u64,
) -> Result<(), StoreError> {
    if at > MAX_TIME || !valid_run(run) {
        return Err(StoreError::Conflict("invalid fixture transition"));
    }
    let body = serde_json::to_string(run)?;
    let affected = if let Some(previous) = previous {
        db.execute(
            "UPDATE runs SET version=?1,body=?2 WHERE project=?3 AND id=?4 AND version=?5",
            params![
                crate::sql_int(run.version)?,
                body,
                run.project_id.db(),
                run.run_id,
                crate::sql_int(previous)?
            ],
        )?
    } else {
        db.execute(
            "INSERT INTO runs(project,id,version,body) VALUES (?1,?2,?3,?4)",
            params![
                run.project_id.db(),
                run.run_id,
                crate::sql_int(run.version)?,
                body
            ],
        )?
    };
    if affected != 1 {
        return Err(StoreError::Conflict("fixture version changed"));
    }
    let actor = if matches!(kind, AuditKind::Approved | AuditKind::Rejected) {
        AuditActor::LocalReviewer
    } else {
        AuditActor::Fixture
    };
    db.execute(
        "INSERT INTO audit(project,run,version,at,kind,status,sha,actor,approval)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![
            run.project_id.db(),
            run.run_id,
            crate::sql_int(run.version)?,
            crate::sql_int(at)?,
            kind.db(),
            run.status.db(),
            run.base_sha.to_string(),
            actor.db(),
            approval.map(|id| id.to_string())
        ],
    )?;
    Ok(())
}

pub(crate) fn validate_journals(db: &Connection) -> Result<u64, StoreError> {
    let mut statement = db.prepare("SELECT DISTINCT project FROM runs ORDER BY project")?;
    let mut rows = statement.query([])?;
    let mut count = 0u64;
    while let Some(row) = rows.next()? {
        let project = FixtureProject::from_db(&row.get::<_, String>(0)?)?;
        let view = projection(db, project)?;
        count += u64::try_from(view.runs.len())
            .map_err(|_| StoreError::Invalid("fixture run count overflow"))?;
    }
    let mut statement =
        db.prepare("SELECT project,key,run,hash FROM operations ORDER BY project,key")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        FixtureProject::from_db(&row.get::<_, String>(0)?)?;
        if !valid_key(&row.get::<_, String>(1)?)
            || !valid_id(&row.get::<_, String>(2)?)
            || !valid_hex(&row.get::<_, String>(3)?, 64)
        {
            return Err(StoreError::Invalid("fixture operation receipt"));
        }
    }
    Ok(count)
}

fn projection(db: &Connection, project: FixtureProject) -> Result<FixtureProjection, StoreError> {
    let mut statement =
        db.prepare("SELECT id,version,body FROM runs WHERE project=?1 ORDER BY id DESC")?;
    let mut rows = statement.query([project.db()])?;
    let mut runs = Vec::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let version = crate::sql_uint(row.get(1)?)?;
        let body: String = row.get(2)?;
        let run: FixtureRun = serde_json::from_str(&body)?;
        if run.project_id != project
            || run.run_id != id
            || run.version != version
            || !valid_run(&run)
        {
            return Err(StoreError::Invalid("fixture run envelope"));
        }
        runs.push(run);
    }

    let mut statement = db.prepare(
        "SELECT sequence,run,version,at,kind,status,sha,actor,approval
         FROM audit WHERE project=?1 ORDER BY sequence DESC",
    )?;
    let mut rows = statement.query([project.db()])?;
    let mut events = Vec::new();
    while let Some(row) = rows.next()? {
        let actor = match row.get::<_, String>(7)?.as_str() {
            "fixture" => AuditActor::Fixture,
            "local-reviewer" => AuditActor::LocalReviewer,
            _ => return Err(StoreError::Invalid("fixture audit actor")),
        };
        let event = AuditEvent {
            sequence: crate::sql_uint(row.get(0)?)?,
            project_id: project,
            run_id: row.get(1)?,
            version: crate::sql_uint(row.get(2)?)?,
            at: crate::sql_uint(row.get(3)?)?,
            kind: AuditKind::from_db(&row.get::<_, String>(4)?)?,
            status: FixtureStatus::from_db(&row.get::<_, String>(5)?)?,
            base_sha: row
                .get::<_, String>(6)?
                .parse()
                .map_err(|_| StoreError::Invalid("fixture audit revision"))?,
            actor,
            approval_id: row
                .get::<_, Option<String>>(8)?
                .map(|value| parse_uuid(&value))
                .transpose()?,
        };
        if !valid_audit(&event) {
            return Err(StoreError::Invalid("fixture audit event"));
        }
        events.push(event);
    }
    validate_projection(&runs, &events)?;
    Ok(FixtureProjection {
        project_id: project,
        runs,
        events,
    })
}

fn validate_projection(runs: &[FixtureRun], events: &[AuditEvent]) -> Result<(), StoreError> {
    let run_index: BTreeMap<_, _> = runs.iter().map(|run| (run.run_id.as_str(), run)).collect();
    let mut latest = BTreeMap::<&str, &AuditEvent>::new();
    let mut observed = BTreeSet::new();
    let mut gates = BTreeSet::new();
    let mut sequence = 0;
    for event in events.iter().rev() {
        let id = event.run_id.as_str();
        let run = run_index
            .get(id)
            .ok_or(StoreError::Invalid("fixture audit owner"))?;
        if event.sequence <= sequence
            || event.base_sha != run.base_sha
            || !follows(latest.get(id).copied(), event)
        {
            return Err(StoreError::Invalid("fixture audit transition"));
        }
        if event.kind == AuditKind::Observed {
            observed.insert(id);
        }
        if event.status == FixtureStatus::AwaitingApproval && !gates.insert(event.approval_id) {
            return Err(StoreError::Invalid("reused fixture approval ID"));
        }
        sequence = event.sequence;
        latest.insert(id, event);
    }
    for (id, run) in run_index {
        let prior = latest
            .get(id)
            .ok_or(StoreError::Invalid("missing fixture audit history"))?;
        if run.status != prior.status
            || run.version != prior.version
            || observed.contains(id) != run.binding.is_some()
            || run.approval.as_ref().is_some_and(|gate| {
                Some(gate.id) != prior.approval_id
                    || Some(gate.expires_at) != prior.at.checked_add(APPROVAL_MS)
            })
        {
            return Err(StoreError::Invalid(
                "projection disagrees with fixture audit",
            ));
        }
    }
    Ok(())
}

fn follows(prior: Option<&AuditEvent>, current: &AuditEvent) -> bool {
    let Some(prior) = prior else {
        return current.kind == AuditKind::Requested && current.version == 1;
    };
    if Some(current.version) != prior.version.checked_add(1) {
        return false;
    }
    match current.kind {
        AuditKind::Requested => false,
        AuditKind::Dispatched => prior.status == FixtureStatus::Queued,
        AuditKind::Uncertain => prior.status == FixtureStatus::Running,
        AuditKind::Observed => {
            prior.status.reconcilable()
                && !(prior.kind == AuditKind::Observed && current.status == FixtureStatus::Running)
        }
        AuditKind::Approved | AuditKind::Rejected => {
            prior.status == FixtureStatus::AwaitingApproval
                && current.approval_id == prior.approval_id
                && current.at >= prior.at
                && prior
                    .at
                    .checked_add(APPROVAL_MS)
                    .is_some_and(|expiry| current.at < expiry)
        }
    }
}

fn valid_run(run: &FixtureRun) -> bool {
    valid_id(&run.run_id)
        && run.version > 0
        && (run.status == FixtureStatus::AwaitingApproval) == run.approval.is_some()
        && run
            .approval
            .as_ref()
            .is_none_or(|approval| valid_uuid(approval.id) && approval.expires_at <= MAX_TIME)
        && run.binding.as_ref().is_none_or(FixtureBinding::is_valid)
        && (matches!(
            run.status,
            FixtureStatus::Queued | FixtureStatus::Running | FixtureStatus::Paused
        ) || run.binding.is_some())
}

fn valid_audit(event: &AuditEvent) -> bool {
    use AuditKind::*;
    let decision = matches!(event.kind, Approved | Rejected);
    let correct_status = match event.kind {
        Requested => event.status == FixtureStatus::Queued,
        Dispatched => event.status == FixtureStatus::Running,
        Uncertain => event.status == FixtureStatus::Paused,
        Observed => matches!(
            event.status,
            FixtureStatus::Running
                | FixtureStatus::AwaitingApproval
                | FixtureStatus::Failed
                | FixtureStatus::Cancelled
        ),
        Approved => event.status == FixtureStatus::Completed,
        Rejected => event.status == FixtureStatus::Cancelled,
    };
    correct_status
        && valid_id(&event.run_id)
        && event.sequence > 0
        && event.version > 0
        && event.at <= MAX_TIME
        && (event.actor == AuditActor::LocalReviewer) == decision
        && (decision || event.status == FixtureStatus::AwaitingApproval)
            == event.approval_id.is_some()
}

pub(crate) fn parse_uuid(value: &str) -> Result<Uuid, StoreError> {
    Uuid::parse_str(value)
        .ok()
        .filter(|id| valid_uuid(*id) && id.hyphenated().to_string().eq_ignore_ascii_case(value))
        .ok_or(StoreError::Invalid("invalid fixture UUID"))
}

pub(crate) fn valid_uuid(id: Uuid) -> bool {
    id.is_nil()
        || id.is_max()
        || matches!(id.get_variant(), uuid::Variant::RFC4122)
            && (1..=8).contains(&id.get_version_num())
}

fn valid_id(value: &str) -> bool {
    value.strip_prefix("run-").is_some_and(|suffix| {
        (3..=8).contains(&suffix.len()) && suffix.bytes().all(|b| b.is_ascii_digit())
    })
}

pub(crate) fn valid_key(value: &str) -> bool {
    (3..=64).contains(&value.len())
        && value
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
