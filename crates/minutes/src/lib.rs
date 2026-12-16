//! The Minutes synthetic fixture with isolated QA and a single private delivery.

#![forbid(unsafe_code)]

mod journal;
mod legacy;
mod service;
pub use journal::MinutesCheckpoint;

pub use legacy::Reason as VetoReason;
pub use service::Minutes;

/// Independently verified historical review rejection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewVeto {
    /// Exact reviewed candidate.
    pub sha: Sha,
    /// Optional reason supplied by the reviewer.
    pub reason: Option<VetoReason>,
}

use forgecrade_domain::Sha;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Local-only delivery target for the fixture.
pub const DESTINATION: &str = "refs/forgecrade/private/minutes";
/// Request from the fixture's fixed brief.
pub const REQUEST: &str =
    "Implementa formatMinutes(minutes) in format.mjs e aggiungi test in format.test.mjs.";
/// Acceptance criteria from the fixture's fixed brief.
pub const CRITERION: &str = "Per minuti interi da 0 a 5999 restituisci HH:MM con due cifre per campo. Verifica 0, 65 e 5999.";
/// The single permitted target test command.
pub const COMMAND: &str = "node --test format.test.mjs";

/// Scope of one Minutes fixture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MinutesProject {
    /// Stable run identifier.
    pub run: Uuid,
    /// Immutable starting commit.
    pub base: Sha,
}

/// Approval returned only after QA and the independent review pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MinutesGate {
    /// Exact run and base granted by this approval.
    pub project: MinutesProject,
    /// Verified candidate commit.
    pub candidate: Sha,
    /// Unix milliseconds after which publication is unauthorized.
    pub expires_at: u64,
}

/// Redacted evidence read from the exact candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MinutesEvidence {
    /// Candidate commit observed in QA.
    pub candidate: Sha,
    /// Bounded and checked ASCII diff of the two allowed files.
    pub diff: String,
    /// Exit code from the target test suite.
    pub exit: i16,
    /// Numeric TAP summary.
    pub output: String,
}

/// Observable phases of the fixture and its historical results.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MinutesStatus {
    /// No fixture registered in the current state directory.
    Empty,
    /// Brief and base are available for operator authorization.
    Registered,
    /// The authorized fixture currently has an owner.
    Running,
    /// No safely attributable result or worker state could be resumed.
    Paused,
    /// QA or the independent review failed.
    Failed,
    /// A valid decision is available.
    Review,
    /// The decision window passed.
    Expired,
    /// Previously observed evidence no longer matches the checkout.
    Invalidated,
    /// The operator denied the delivery.
    Rejected,
    /// The exact private ref, reflog and Git objects were verified.
    Delivered,
    /// A consumed approval exists without a verified delivery.
    Uncertain,
}

/// Safe presentation of a fixture, without paths or raw process output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinutesView {
    /// Current observable phase.
    pub status: MinutesStatus,
    /// Registered fixture scope, when present.
    pub project: Option<MinutesProject>,
    /// Historical QA evidence, retained after gate invalidation.
    pub evidence: Option<MinutesEvidence>,
    /// A veto appears only when the independent receipt matches.
    pub veto: Option<ReviewVeto>,
    /// Decision scope, present only for a currently valid review.
    pub gate: Option<MinutesGate>,
    /// A historical gate requires explicit verification of its original project.
    pub reassociation_available: bool,
    /// An existing authorization can resume without repeating an uncertain role.
    #[serde(default)]
    pub offline_recovery: bool,
    /// The original working files no longer match their initial local draft.
    pub draft_changed: bool,
}

impl MinutesView {
    pub(crate) fn new(status: MinutesStatus) -> Self {
        Self {
            status,
            project: None,
            evidence: None,
            veto: None,
            gate: None,
            reassociation_available: false,
            offline_recovery: false,
            draft_changed: false,
        }
    }
}

/// Failures at the fixture boundary. Messages leave out private paths and file bytes.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum MinutesError {
    /// Filesystem or journal failure.
    #[error("Minutes state is unavailable")]
    State,
    /// A different local operation is holding the fixture.
    #[error("Minutes fixture is busy")]
    Busy,
    /// The requested operation did not match the authorized state.
    #[error("Minutes authorization or evidence has changed")]
    Stale,
    /// Execution was stopped before the result could be confirmed.
    #[error("Minutes execution was interrupted")]
    Interrupted,
    /// The isolated Git operation failed.
    #[error("Minutes Git operation failed")]
    Git(#[from] forgecrade_git::GitError),
}

impl From<std::io::Error> for MinutesError {
    fn from(_: std::io::Error) -> Self {
        Self::State
    }
}
