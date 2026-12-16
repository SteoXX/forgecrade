use forgecrade_domain::Sha;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::fixture_run::{
    APPROVAL_MS, AuditActor, FixtureAction, FixtureBinding, FixtureChoice, MAX_TIME, valid_uuid,
};
use crate::{Append, Store, StoreError, positive_version, sha256, valid_hex};

/// Runtime selected for the single M2 task fixture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskRuntime {
    /// Deterministic local peer.
    Fixture,
    /// External T3 runtime.
    T3,
}

/// Why the M2 fixture failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskFailure {
    /// Runtime submission or execution failed.
    Runtime,
    /// Required checks did not pass.
    Tests,
    /// The observed worktree or diff was outside scope.
    Isolation,
}

/// Identity of the provider process and its assigned M2 worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskBinding {
    /// Exact thread identifier.
    pub thread_id: String,
    /// Runtime run identifier.
    pub runtime_run_id: String,
    /// Runtime project identifier.
    pub runtime_project: String,
    /// Scoped worktree name.
    pub worktree: String,
}

impl TaskBinding {
    fn valid(&self) -> bool {
        FixtureBinding::identifiers_valid(&self.thread_id, &self.runtime_run_id)
            && (1..=128).contains(&self.runtime_project.len())
            && self
                .runtime_project
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            && self
                .runtime_project
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'-'))
            && self
                .worktree
                .strip_prefix("factory-m2-task-")
                .is_some_and(|suffix| {
                    (1..=64).contains(&suffix.len()) && valid_hex(suffix, suffix.len())
                })
    }
}

/// Single-use approval issued for the exact M2 task evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskGate {
    project_id: TaskProject,
    run_id: TaskRun,
    task: TaskName,
    attempt: u8,
    branch: TaskBranch,
    /// Unique approval ID.
    pub id: Uuid,
    /// Exact base commit.
    pub base_sha: Sha,
    /// SHA-256 of the confirmed synthetic diff.
    pub diff_hash: String,
    action: FixtureAction,
    destination: TaskDestination,
    risk: TaskRisk,
    actor: AuditActor,
    /// Expiration in UTC milliseconds.
    pub expires_at: u64,
}

impl TaskGate {
    /// Constructs the fixture's exact diff approval for the checked commit.
    pub fn from_diff(base_sha: Sha, diff: &str, at: u64) -> Result<Self, StoreError> {
        if !valid_diff(diff) {
            return Err(StoreError::Conflict("not the task fixture diff"));
        }
        let expires_at = at
            .checked_add(APPROVAL_MS)
            .filter(|expires_at| *expires_at <= MAX_TIME)
            .ok_or(StoreError::Conflict("unrepresentable task approval expiry"))?;
        Ok(Self {
            project_id: TaskProject::AtlasToy,
            run_id: TaskRun::Run001,
            task: TaskName::WriteEvidence,
            attempt: 1,
            branch: TaskBranch::FactoryTask,
            id: Uuid::new_v4(),
            base_sha,
            diff_hash: sha256(diff),
            action: FixtureAction::RecordResult,
            destination: TaskDestination::LocalAudit,
            risk: TaskRisk::Low,
            actor: AuditActor::LocalReviewer,
            expires_at,
        })
    }

    fn valid(&self) -> bool {
        self.attempt == 1
            && self.actor == AuditActor::LocalReviewer
            && valid_uuid(self.id)
            && valid_hex(&self.diff_hash, 64)
            && self.expires_at <= MAX_TIME
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum TaskProject {
    AtlasToy,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum TaskRun {
    #[serde(rename = "run-001")]
    Run001,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum TaskName {
    WriteEvidence,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum TaskBranch {
    #[serde(rename = "factory/m2/task")]
    FactoryTask,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum TaskDestination {
    LocalAudit,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum TaskRisk {
    Low,
}

/// A keyed operator request for the M2 fixture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskCommand<'a> {
    /// Register the fixture and pin the freshly provisioned Git commit.
    Register {
        /// Retry key supplied by the caller.
        key: &'a str,
    },
    /// Queue the already registered task once.
    Start {
        /// Retry key supplied by the caller.
        key: &'a str,
        /// Registered commit agreed by the operator.
        base_sha: Sha,
    },
    /// Act on the exact pending gate.
    Decide {
        /// Retry key supplied by the caller.
        key: &'a str,
        /// Complete gate supplied with the decision.
        gate: &'a TaskGate,
        /// Approve or reject.
        choice: FixtureChoice,
    },
}

impl TaskCommand<'_> {
    fn key(&self) -> &str {
        match self {
            Self::Register { key } | Self::Start { key, .. } | Self::Decide { key, .. } => key,
        }
    }

    fn supports(&self, before: &TaskState, after: &TaskTransition, at: u64) -> bool {
        match (self, after) {
            (Self::Register { .. }, TaskTransition::Registered { .. }) => before.events.is_empty(),
            (Self::Start { base_sha, .. }, TaskTransition::Queued) => matches!(
                before.events.last().map(|event| &event.transition),
                Some(TaskTransition::Registered { base_sha: registered, .. }) if registered == base_sha
            ),
            (Self::Decide { gate, choice, .. }, decision) => {
                let Some(TaskEvent {
                    at: issued,
                    transition: TaskTransition::AwaitingApproval { gate: current, .. },
                    ..
                }) = before.events.last()
                else {
                    return false;
                };
                if current != *gate || at < *issued || at >= current.expires_at {
                    return false;
                }
                match (choice, decision) {
                    (_, TaskTransition::Invalidated) => true,
                    (FixtureChoice::Approve, TaskTransition::Approved { approval_id, actor })
                    | (FixtureChoice::Reject, TaskTransition::Rejected { approval_id, actor }) => {
                        current.id == *approval_id && current.actor == *actor
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }
}

impl Serialize for TaskCommand<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Keep the legacy Zod field order. The SQLite receipts hash these bytes.
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("projectId", &TaskProject::AtlasToy)?;
        map.serialize_entry("runId", &TaskRun::Run001)?;
        map.serialize_entry("task", &TaskName::WriteEvidence)?;
        map.serialize_entry("attempt", &1)?;
        map.serialize_entry("branch", &TaskBranch::FactoryTask)?;
        map.serialize_entry("key", self.key())?;
        match self {
            Self::Register { .. } => {
                map.serialize_entry("op", "register")?;
            }
            Self::Start { base_sha, .. } => {
                map.serialize_entry("op", "start")?;
                map.serialize_entry("baseSha", base_sha)?;
            }
            Self::Decide { gate, choice, .. } => {
                map.serialize_entry("op", "decide")?;
                map.serialize_entry("gate", gate)?;
                map.serialize_entry("choice", choice)?;
            }
        }
        map.end()
    }
}

/// Status payload of an M2 task transition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum TaskTransition {
    /// Provisioned on the exact base SHA using the selected runtime.
    Registered {
        /// Exact provisioned commit.
        base_sha: Sha,
        /// Configured runtime.
        runtime: TaskRuntime,
    },
    /// Queued after matching the base and authority.
    Queued,
    /// The single dispatch intent is durably claimed.
    Dispatched,
    /// Runtime outcome is uncertain.
    Paused,
    /// Runtime result confirmed and eligible for the read-only check.
    Testing {
        /// Correlated runtime identities.
        binding: TaskBinding,
    },
    /// Failure with a bounded reason.
    Failed {
        /// Origin of the failure.
        reason: TaskFailure,
    },
    /// The test and isolated diff are eligible for a review decision.
    AwaitingApproval {
        /// Scoped approval.
        gate: TaskGate,
        /// Exact synthetic Git diff.
        diff: String,
    },
    /// Original approval evidence is no longer available.
    Invalidated,
    /// A valid decision approved recording the result.
    Approved {
        /// Approval consumed by the decision.
        approval_id: Uuid,
        /// Reviewer identity.
        actor: AuditActor,
    },
    /// A valid decision rejected recording the result.
    Rejected {
        /// Approval consumed by the decision.
        approval_id: Uuid,
        /// Reviewer identity.
        actor: AuditActor,
    },
}

/// A task event with its durable sequence and observation time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskEvent {
    /// One-based event number and optimistic fencing version.
    pub sequence: u64,
    /// UTC timestamp in milliseconds.
    pub at: u64,
    /// Observed or requested transition.
    #[serde(flatten)]
    pub transition: TaskTransition,
}

/// Validated history of the M2 fixture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskState {
    /// Events ordered by durable sequence.
    pub events: Vec<TaskEvent>,
}

impl Store {
    /// Reads the task journal and checks ordering, transitions, bindings and approvals.
    pub fn task_state(&self) -> Result<TaskState, StoreError> {
        read_task(&self.connection)
    }

    /// Checks the task receipt before an application touches external Git state.
    ///
    /// The keyed write repeats this verification under its exclusive lock.
    pub fn replayed_task_command(
        &mut self,
        command: &TaskCommand<'_>,
    ) -> Result<Option<TaskState>, StoreError> {
        if !task_key(command.key()) {
            return Err(StoreError::Conflict("invalid task command"));
        }
        let hash = sha256(serde_json::to_vec(command)?);
        let tx = self.connection.transaction()?;
        let state = read_task(&tx)?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT hash FROM task_events WHERE key=?1",
                [command.key()],
                |row| row.get(0),
            )
            .optional()?;
        let result = match existing {
            None => None,
            Some(existing) if existing == hash => Some(state),
            Some(_) => return Err(StoreError::Conflict("different task request for key")),
        };
        tx.commit()?;
        Ok(result)
    }

    /// Records a keyed command exactly once.
    ///
    /// The caller checks any external repository evidence before reaching the
    /// SQLite transaction. The transition callback computes a pure outcome with
    /// the current replayed state. Existing receipts short-circuit the callback.
    pub fn task_command(
        &mut self,
        command: &TaskCommand<'_>,
        at: u64,
        transition: impl FnOnce(&TaskState) -> Result<TaskTransition, StoreError>,
    ) -> Result<Append<TaskState>, StoreError> {
        let key = command.key();
        if !task_key(key) || at > MAX_TIME {
            return Err(StoreError::Conflict("invalid task command"));
        }
        let hash = sha256(serde_json::to_vec(command)?);
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = read_task(&tx)?;
        let existing: Option<String> = tx
            .query_row("SELECT hash FROM task_events WHERE key=?1", [key], |row| {
                row.get(0)
            })
            .optional()?;
        if let Some(existing) = existing {
            if hash != existing {
                return Err(StoreError::Conflict("different task request for key"));
            }
            return Ok(Append::Replayed(task));
        }

        let event = transition(&task)?;
        if !command.supports(&task, &event, at) {
            return Err(StoreError::Conflict(
                "task command does not authorize transition",
            ));
        }
        append_task(&tx, &mut task, event, at, Some((key, &hash)))?;
        tx.commit()?;
        Ok(Append::Added(task))
    }

    /// Appends a runtime observation when the caller still owns the expected sequence.
    ///
    /// Externally observed evidence must be verified by the application before
    /// invoking this method. Returns None if another owner advanced the journal.
    pub fn advance_task(
        &mut self,
        expected_sequence: u64,
        at: u64,
        transition: TaskTransition,
    ) -> Result<Option<TaskState>, StoreError> {
        if matches!(
            transition,
            TaskTransition::Registered { .. }
                | TaskTransition::Queued
                | TaskTransition::Approved { .. }
                | TaskTransition::Rejected { .. }
        ) {
            return Err(StoreError::Conflict(
                "task transition requires a keyed command",
            ));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task = read_task(&tx)?;
        let sequence = task.events.last().map_or(0, |event| event.sequence);
        if sequence != expected_sequence {
            return Ok(None);
        }
        append_task(&tx, &mut task, transition, at, None)?;
        tx.commit()?;
        Ok(Some(task))
    }
}

pub(crate) fn read_task(db: &Connection) -> Result<TaskState, StoreError> {
    let mut statement =
        db.prepare("SELECT sequence,body,key,hash FROM task_events ORDER BY sequence")?;
    let mut result = statement.query([])?;
    let mut events = Vec::new();
    while let Some(row) = result.next()? {
        let sequence = crate::sql_uint(row.get(0)?)?;
        let body: String = row.get(1)?;
        let key: Option<String> = row.get(2)?;
        let hash: Option<String> = row.get(3)?;
        let receipt_valid = match (&key, &hash) {
            (None, None) => true,
            (Some(key), Some(hash)) => task_key(key) && valid_hex(hash, 64),
            _ => false,
        };
        let event: TaskEvent = serde_json::from_str(&body)?;
        if event.sequence != sequence || !receipt_valid {
            return Err(StoreError::Invalid("task event envelope"));
        }
        events.push(event);
    }
    validate(&events)?;
    Ok(TaskState { events })
}

fn append_task(
    db: &Connection,
    task: &mut TaskState,
    transition: TaskTransition,
    at: u64,
    receipt: Option<(&str, &str)>,
) -> Result<(), StoreError> {
    let sequence = positive_version(task.events.last().map_or(0, |event| event.sequence))?;
    let event = TaskEvent {
        sequence,
        at,
        transition,
    };
    let body = serde_json::to_string(&event)?;
    task.events.push(event);
    validate(&task.events).map_err(|_| StoreError::Conflict("invalid task transition"))?;
    let (key, hash) = receipt.unzip();
    db.execute(
        "INSERT INTO task_events(sequence,body,key,hash) VALUES (?1,?2,?3,?4)",
        params![crate::sql_int(sequence)?, body, key, hash],
    )?;
    Ok(())
}

fn validate(events: &[TaskEvent]) -> Result<(), StoreError> {
    let Some(first) = events.first() else {
        return Ok(());
    };
    let TaskTransition::Registered { base_sha, .. } = first.transition else {
        return Err(StoreError::Invalid("task registration missing"));
    };
    if events.len() > 8 {
        return Err(StoreError::Invalid("task history exceeds limit"));
    }
    let mut prev = None;
    for (index, current) in events.iter().enumerate() {
        let position =
            u64::try_from(index).map_err(|_| StoreError::Invalid("task sequence overflow"))?;
        if current.sequence != positive_version(position)?
            || current.at > MAX_TIME
            || prev.is_some_and(|prev: &TaskEvent| current.at < prev.at || !follows(prev, current))
        {
            return Err(StoreError::Invalid("task history transition"));
        }
        match &current.transition {
            TaskTransition::Testing { binding } if !binding.valid() => {
                return Err(StoreError::Invalid("task runtime binding"));
            }
            TaskTransition::AwaitingApproval { gate, diff }
                if !gate.valid()
                    || gate.base_sha != base_sha
                    || Some(gate.expires_at) != current.at.checked_add(APPROVAL_MS)
                    || !valid_diff(diff)
                    || gate.diff_hash != sha256(diff) =>
            {
                return Err(StoreError::Invalid("task gate evidence"));
            }
            _ => {}
        }
        prev = Some(current);
    }
    Ok(())
}

fn follows(prev: &TaskEvent, current: &TaskEvent) -> bool {
    use TaskTransition::*;
    match (&prev.transition, &current.transition) {
        (Registered { .. }, Queued)
        | (Queued, Dispatched)
        | (Dispatched, Paused | Testing { .. } | Failed { .. })
        | (Paused, Testing { .. } | Failed { .. })
        | (Testing { .. }, Failed { .. } | AwaitingApproval { .. })
        | (AwaitingApproval { .. }, Invalidated) => true,
        (
            AwaitingApproval { gate, .. },
            Approved { approval_id, actor } | Rejected { approval_id, actor },
        ) => {
            *actor == AuditActor::LocalReviewer
                && gate.id == *approval_id
                && current.at < gate.expires_at
        }
        _ => false,
    }
}

fn valid_diff(diff: &str) -> bool {
    let prefix = concat!(
        "diff --git a/evidence.txt b/evidence.txt\n",
        "new file mode 100644\nindex 0000000000000000000000000000000000000000.."
    );
    let suffix = concat!(
        "\n--- /dev/null\n+++ b/evidence.txt\n@@ -0,0 +1 @@\n",
        "+forgecrade · synthetic M2 fixture\n"
    );
    diff.strip_prefix(prefix)
        .and_then(|middle| middle.strip_suffix(suffix))
        .is_some_and(|hash| valid_hex(hash, 40))
}

fn task_key(key: &str) -> bool {
    (3..=64).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
