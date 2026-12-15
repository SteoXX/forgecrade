//! Discovery and scope validation for the pinned T3 Labs smoke workflow.
//!
//! The transport only exposes help. Validating a saved snapshot grants no
//! permission to enable Labs, load a workflow definition or signal a run.

use std::{collections::BTreeMap, time::Duration};

use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::{
    ProviderCommand, ProviderError, T3Transport,
    wire::{declares_flags, decode},
};

/// A public Labs help command from T3 0.1.16.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabsCli {
    /// Discover the stable start key contract.
    Start,
    /// Discover pagination and subject filtering.
    List,
    /// Discover a saved run and its checkpoint projection.
    Show,
    /// Discover the documented question listing.
    Questions,
    /// Discover the exact waiting run and stable signal ID options.
    Signal,
    /// Discover the scoped cancellation command.
    Cancel,
}

impl LabsCli {
    /// The literal subcommand spelling.
    pub fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::List => "list",
            Self::Show => "show",
            Self::Questions => "questions",
            Self::Signal => "signal",
            Self::Cancel => "cancel",
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|action| action.name() == name)
    }

    const ALL: [Self; 6] = [
        Self::Start,
        Self::List,
        Self::Show,
        Self::Questions,
        Self::Signal,
        Self::Cancel,
    ];

    fn flags(self) -> &'static [&'static str] {
        match self {
            Self::Start => &["base-dir", "input", "key", "json"],
            Self::List => &["base-dir", "subject", "limit", "before", "json"],
            Self::Show => &["base-dir", "json"],
            Self::Questions => &["base-dir", "kind", "json"],
            Self::Signal => &["base-dir", "run", "wait", "id"],
            Self::Cancel => &["base-dir", "reason", "json"],
        }
    }
}

/// Checks declared Labs CLI syntax without activating workflows.
///
/// # Errors
///
/// The result fails if any help output is missing, incompatible or unavailable.
pub async fn discover(
    transport: &impl T3Transport,
    cancel: &CancellationToken,
) -> Result<(), ProviderError> {
    for command in LabsCli::ALL {
        let reply = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(ProviderError::Cancelled),
            reply = tokio::time::timeout(Duration::from_secs(5), transport.execute(ProviderCommand::LabsHelp(command), cancel)) => {
                reply.map_err(|_| ProviderError::Expired)??
            }
        };
        declares_flags(&reply, command.flags())?;
    }
    Ok(())
}

/// The distinct identities used for the original approval and cancel fixtures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixtureKind {
    /// The review run with its one authorized synthetic answer.
    Review,
    /// The separate run used to test cancellation without changing the prior task.
    Cancel,
}

impl FixtureKind {
    /// Stable key used for the original start and later read-only correlation.
    pub fn key(self) -> &'static str {
        match self {
            Self::Review => "fixture-review",
            Self::Cancel => "fixture-cancel",
        }
    }
}

/// The one verified checkpoint from the original Labs workflow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabsObservation {
    scope: LabsScope,
    checkpoint: BTreeMap<String, serde_json::Value>,
    state: LabsState,
}

impl LabsObservation {
    /// The status confirmed by the show and questions projections together.
    pub fn state(&self) -> LabsState {
        self.state
    }
}

/// Reconciled status of the archived fixture workflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LabsState {
    /// Review is waiting for its single scoped question.
    Waiting,
    /// The exact bound evidence was recorded and no question remains.
    Completed,
    /// The separate cancellation fixture is terminal.
    #[serde(alias = "canceled")]
    Cancelled,
    /// The exact fixture stopped without recording evidence.
    Stopped,
}

/// Claims enforced against archived or synthetic Labs responses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabsScope {
    fixture: FixtureKind,
    thread_id: String,
    run_id: String,
}

impl LabsScope {
    /// Retains only a syntactically valid public thread ID and exact Labs run ID.
    ///
    /// # Errors
    ///
    /// Unscoped identifiers are rejected before interpreting any response.
    pub fn new(fixture: FixtureKind, thread_id: &str, run_id: &str) -> Result<Self, ProviderError> {
        if !crate::m2::thread_id(thread_id)
            || run_id.len() != 32
            || !run_id
                .bytes()
                .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(ProviderError::Scope);
        }
        Ok(Self {
            fixture,
            thread_id: thread_id.into(),
            run_id: run_id.into(),
        })
    }

    /// The stable start key associated with this run.
    pub fn key(&self) -> &'static str {
        self.fixture.key()
    }

    /// Checks the original and same-key start replies contain the same run ID.
    ///
    /// # Errors
    ///
    /// A replay attributed to some other run is ambiguous.
    pub fn verify_start_replay(&self, original: &[u8], replay: &[u8]) -> Result<(), ProviderError> {
        for bytes in [original, replay] {
            let item: StartReply = decode(bytes)?;
            if item.run.run_id != self.run_id {
                return Err(ProviderError::Conflict);
            }
        }
        Ok(())
    }

    /// Binds the archived list, show and questions responses to a single run
    /// and the exact source thread. If supplied, the previous checkpoint must
    /// still agree byte-for-value with the current one.
    ///
    /// # Errors
    ///
    /// Missing, duplicate, inconsistent or out-of-scope records fail closed.
    pub fn observe(
        &self,
        listing: &[u8],
        show: &[u8],
        questions: &[u8],
        previous: Option<&LabsObservation>,
    ) -> Result<LabsObservation, ProviderError> {
        let rows: Vec<RunId> = decode(listing)?;
        let [row] = rows.as_slice() else {
            return Err(ProviderError::Conflict);
        };
        let report: ShowReply = decode(show)?;
        let asks: Vec<Question> = decode(questions)?;
        if row.run_id != self.run_id || report.run.run_id != self.run_id {
            return Err(ProviderError::Conflict);
        }
        let Some((step, following)) = report.steps.split_first() else {
            return Err(ProviderError::Conflict);
        };
        if !is_step(step, "snapshot", "completed") {
            return Err(ProviderError::Conflict);
        }
        // The live pinned CLI projects ask() as a second step. Older archived
        // smoke evidence included only the isolated snapshot checkpoint.
        let review_status = match report.run.status {
            LabsState::Waiting => "running",
            LabsState::Completed | LabsState::Stopped => "completed",
            LabsState::Cancelled => "failed",
        };
        match following {
            [] => {}
            [review] if is_step(review, "review", review_status) => {}
            _ => return Err(ProviderError::Conflict),
        }
        let valid = match (
            report.run.status,
            self.fixture,
            asks.as_slice(),
            report.run.result.as_ref(),
        ) {
            (LabsState::Waiting, _, [question], None) => {
                question.run_id == self.run_id && question.name == "review"
            }
            (LabsState::Completed, FixtureKind::Review, [], Some(evidence)) => {
                evidence.approved && evidence.evidence == self.thread_id
            }
            (LabsState::Cancelled, FixtureKind::Cancel, [], None)
            | (LabsState::Stopped, FixtureKind::Review, [], None) => true,
            _ => false,
        };
        if !valid || previous.is_some_and(|known| &known.scope != self || &known.checkpoint != step)
        {
            return Err(ProviderError::Conflict);
        }
        Ok(LabsObservation {
            scope: self.clone(),
            checkpoint: step.clone(),
            state: report.run.status,
        })
    }
}

fn is_step(step: &BTreeMap<String, serde_json::Value>, name: &str, status: &str) -> bool {
    step.get("name").and_then(serde_json::Value::as_str) == Some(name)
        && step.get("status").and_then(serde_json::Value::as_str) == Some(status)
        && step.get("attempts").and_then(serde_json::Value::as_u64) == Some(1)
}

#[derive(Deserialize)]
struct StartReply {
    run: RunId,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunId {
    run_id: String,
}

#[derive(Deserialize)]
struct ShowReply {
    run: WorkflowRun,
    steps: Vec<BTreeMap<String, serde_json::Value>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkflowRun {
    run_id: String,
    status: LabsState,
    result: Option<WorkflowResult>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkflowResult {
    evidence: String,
    approved: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Question {
    run_id: String,
    name: String,
}
