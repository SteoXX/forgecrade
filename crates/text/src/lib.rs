//! Text profile coordinator for local deterministic work and exact-candidate delivery.

#![forbid(unsafe_code)]

mod coordinator;
mod engine;
mod git;
mod spec;

use forgecrade_domain::{IntakeRun, PlanSource, TextSelection};
use forgecrade_git::Repository;
use forgecrade_runtime::QaPhase;

pub use coordinator::TextWorkflow;

/// Verified diff and the separate write authority of its checkout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CandidateReview {
    /// Diff of the exact candidate against the project's base.
    pub diff: String,
    /// False for historical, observation-only checkouts.
    pub can_publish: bool,
}

/// A local Text operation failed before it could be verified.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TextError {
    /// Another coordinator owns the private Text workspace.
    #[error("another Text workflow is active")]
    Busy,
    /// The authorized repository or its committed flat file pair changed.
    #[error("the Text workflow source is unavailable or has changed")]
    Source,
    /// Command or evidence does not match the current persisted workflow.
    #[error("the Text workflow request or evidence no longer matches")]
    State,
    /// This workflow needs the qualified sandbox and the target project's Node executable.
    #[error("the isolated Text check tool is unavailable")]
    Unavailable,
    /// The operation was cancelled by the caller or a durable pause.
    #[error("the Text workflow stopped")]
    Stopped,
    /// The workflow reached its wall time limit.
    #[error("the Text workflow reached its deadline")]
    Timeout,
    /// QA could not attribute its observation to the exact candidate.
    #[error("Text QA could not verify the {0:?} stage")]
    Qa(QaPhase),
    /// The domain did not validate the requested workflow.
    #[error(transparent)]
    Domain(#[from] forgecrade_domain::DomainError),
    /// The journal could not verify or store a transition.
    #[error(transparent)]
    Journal(#[from] forgecrade_persistence::StoreError),
    /// Git provenance or publication could not be verified.
    #[error(transparent)]
    Git(#[from] forgecrade_git::GitError),
    /// The private application state path was unavailable.
    #[error("the private Text workspace is unavailable")]
    Io(#[from] std::io::Error),
    /// The synthetic suite could not be serialized.
    #[error("the Text test data could not be encoded")]
    Codec(#[from] serde_json::Error),
    /// The blocking worker stopped without a verified result.
    #[error("the Text workflow worker ended unexpectedly")]
    Worker(#[from] tokio::task::JoinError),
}

/// Private evidence for a proposal verified by this installation's offline T3 bridge.
pub fn planner_proof(
    state: &std::path::Path,
    attempt: forgecrade_domain::AttemptId,
) -> std::path::PathBuf {
    state.join(format!("t3-proposal-{attempt}.json"))
}

type Result<T> = std::result::Result<T, TextError>;

/// Classifies the exact committed Text fixture for a manual proposal.
///
/// This read-only check rejects unrelated files, remotes, ref drift, and executable
/// code in the baseline beyond the supported identity function. Call it outside
/// asynchronous executor threads.
///
/// # Errors
///
/// Returns an error if the authorized branch or fixture cannot be verified.
pub fn inspect_source(
    repo: &Repository,
    run: &IntakeRun,
    selection: &TextSelection,
) -> Result<PlanSource> {
    let names = spec::names(selection)?;
    let [module, suite] = git::read_source(repo, run, names)?;
    spec::source_kind(names, &module, &suite)
}
