//! Offline M17 plan preview and its SQLite v2 journal.
//!
//! The crate keeps repository reads and operator confirmation separate from future execution.

#![forbid(unsafe_code)]

mod canonical;
mod execution;
mod files;
mod journal;
mod planning;
mod wire;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use execution::{
    Attempt, Check, CheckStatus, ExecutionEvent, ExecutionReason, ExecutionResult, ExecutionRole,
    ExecutionStatus, ExecutionTape, SequencedEvent, TapeEdit, TapeNode, TapeRead, execution_result,
};
pub use journal::{JournalMode, PreviewJournal, PreviewRecord};
pub use planning::{PreviewInput, context, plan_preview, validate_plan};
pub use wire::{
    Branch, Brief, Case, Context, ContextCheck, ContextFile, ContextPacket, Criterion, Digest,
    FilePath, GitSha, Intent, Limits, Manifest, ManifestCheck, ManifestFile, Outcome, PeerReply,
    Phase, Plan, PlanNode, PreviewId, PreviewKey, Question, Receipt, Response, ResultResponse,
    SourceDigests, SuiteDigests,
};

#[doc(hidden)]
pub use wire::{NeedsInput, OutsideScope, Version};

/// Errors returned by preview operations.
pub type Result<T> = std::result::Result<T, Refusal>;

/// Stable v1 refusal reason. Diagnostic and filesystem details stay private.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, Error)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    #[error("invalid_input")]
    InvalidInput,
    #[error("repository_unavailable")]
    RepositoryUnavailable,
    #[error("base_drift")]
    BaseDrift,
    #[error("invalid_reply")]
    InvalidReply,
    #[error("context_mismatch")]
    ContextMismatch,
    #[error("plan_binding")]
    PlanBinding,
    #[error("budget")]
    Budget,
    #[error("missing_predecessor")]
    MissingPredecessor,
    #[error("cycle")]
    Cycle,
    #[error("file_scope")]
    FileScope,
    #[error("check_scope")]
    CheckScope,
    #[error("criterion_coverage")]
    CriterionCoverage,
    #[error("unordered_access")]
    UnorderedAccess,
    #[error("outside_scope")]
    OutsideScope,
    #[error("unknown_preview")]
    UnknownPreview,
    #[error("incompatible_replay")]
    IncompatibleReplay,
    #[error("journal_busy")]
    JournalBusy,
    #[error("revision_conflict")]
    RevisionConflict,
    #[error("planning_pending")]
    PlanningPending,
    #[error("planning_timeout")]
    PlanningTimeout,
    #[error("peer_unavailable")]
    PeerUnavailable,
    #[error("digest_mismatch")]
    DigestMismatch,
    #[error("execution_busy")]
    ExecutionBusy,
    #[error("execution_unavailable")]
    ExecutionUnavailable,
    #[error("preview_unconfirmed")]
    PreviewUnconfirmed,
}

impl PeerReply {
    /// Reads a bounded JSON file. Invalid syntax, schema or duplicate keys fail closed.
    pub fn from_file(path: &std::path::Path) -> Result<Self> {
        let reply: Self = files::read_json(path).map_err(|_| Refusal::InvalidReply)?.0;
        wire::ensure(reply.valid(), Refusal::InvalidReply)?;
        Ok(reply)
    }
}

/// Serializes a v1 value with safe integers and recursively sorted object keys.
///
/// # Errors
///
/// Returns [Refusal::IncompatibleReplay] if the value cannot be encoded as v1 JSON.
pub fn canonical_json<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    canonical::encode(value)
}

/// Returns SHA-256 over the canonical v1 JSON bytes of a value.
///
/// # Errors
///
/// Returns [Refusal::IncompatibleReplay] if canonicalization fails.
pub fn canonical_digest<T: Serialize + ?Sized>(value: &T) -> Result<Digest> {
    canonical_json(value).map(Digest::from_bytes)
}
