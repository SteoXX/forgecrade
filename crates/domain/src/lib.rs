//! Pure replay, planning and authorization rules for the local Git project journal.

#![forbid(unsafe_code)]

mod evidence;
mod identity;
pub use evidence::{DispatchClaim, TurnEvidence};
mod model;
mod replay;
mod suggestion;
mod validation;
mod workflow;

pub use identity::{AttemptId, Branch, Digest, GateId, OperationId, ProjectId, RunId, Sha};
pub use model::{
    Answer, CheckOutcome, CheckProfile, CheckResult, Choice, CommandScope, IntakeRequest,
    IntakeRun, IntakeStatus, LocalBranch, PlanBinding, PlanNode, PlanSource, PlanTurn, Priority,
    Profile, ProjectAction, ProjectAudit, ProjectEvent, ProjectEventKind, ProjectRegistration,
    ProjectView, SelectionIssue, TextOperation, TextSelection, WorkFile, WorkGate, WorkMode,
    WorkResolution, WorkStep, WorkTask,
};
pub use replay::project_state;
pub use suggestion::{
    Confirmation, PlannerInput, Planning, PlanningIssue, PlanningVersion, Reservation, Suggestion,
    SuggestionFiles, SuggestionObservation, SuggestionOutput, SuggestionProposal, SuggestionResult,
    UnclearReply, parse_suggestion, planner_context, planner_input, suggestion_digest,
};
pub use workflow::{
    ApprovalPhase, AttemptRecord, QaChecks, RepairReason, WorkAttempt, WorkHold, WorkJob,
    WorkOutcome, WorkPlan, WorkVerdict, Workflow, WorkflowStatus, format_example, propose_work,
    ready_tasks, review_verdict, selection_issue, validate_work, work_ref,
};

/// Lifetime of an exact-candidate delivery approval in milliseconds.
pub const APPROVAL_LIFETIME_MS: u64 = 15 * 60 * 1000;

/// Maximum wall time for one planning reservation in milliseconds.
pub const PLANNER_MS: u64 = 180_000;

/// Maximum wall time for one text workflow in milliseconds.
pub const PLAN_MS: u64 = 720_000;

/// Maximum number of simultaneous standalone checks in the local service.
pub const STANDALONE_CHECKS: usize = 2;

/// Maximum number of QA corrections across source and test writers.
pub const REPAIRS: u8 = 2;

/// Maximum number of recorded work attempts.
pub const ATTEMPTS: usize = 9;

/// The journal or request could not be applied to the scoped project.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum DomainError {
    /// An identifier or a wire field did not match its contract.
    #[error("invalid {0}")]
    Invalid(&'static str),
    /// The project, journal version or state did not permit this operation.
    #[error("stale intake")]
    StaleIntake,
    /// The workflow failed validation.
    #[error("invalid workflow")]
    Workflow,
    /// The planner reservation, reply or confirmation could not be verified.
    #[error("unconfirmed planner evidence")]
    Planner,
    /// The planner wire reply could not be decoded or encoded.
    #[error("invalid planner payload")]
    PlannerCodec(#[source] serde_json::Error),
}

type Result<T> = std::result::Result<T, DomainError>;
