//! Observation-only diagnostics for a paused synthetic Text author.

#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod snapshot;

use forgecrade_domain::{AttemptId, ProjectId, RunId, Sha};
use serde::Serialize;
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

/// Scope and exact recorded attempt to observe.
#[derive(Clone, Debug)]
pub struct ObserverRequest {
    /// Canonical existing ForgeCrade state directory.
    pub state_dir: PathBuf,
    /// Canonical directory containing the registered projects.
    pub projects_dir: PathBuf,
    /// Registered project identifier.
    pub project: ProjectId,
    /// Scoped workflow run.
    pub run: RunId,
    /// Scoped author attempt.
    pub attempt: AttemptId,
}

/// Stable outcomes of observation. None changes the worker's paused state.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// The established state lock could not be acquired.
    StateBusy,
    /// The source database or its WAL could not be verified and copied.
    SnapshotUnavailable,
    /// An eligible paused attempt or required executable is unavailable.
    Unavailable,
    /// The registered source or its recorded provenance changed.
    IdentityChanged,
    /// The original turn is still active.
    TurnPending,
    /// The original turn or its confirmation could not be authenticated.
    TurnUnconfirmed,
    /// The retained commit or its exact checkout could not be authenticated.
    WorkUnconfirmed,
    /// The worktree has no retained attempt ref.
    NoAttemptCommit,
    /// Both the turn and the exact retained candidate were verified.
    EvidenceVerified,
    /// The observation budget elapsed or the caller interrupted it.
    Timeout,
}

/// Output containing only public diagnostic codes and confirmed identifiers.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ObserverReport {
    /// The original workflow remains paused.
    pub status: &'static str,
    /// Why the worker could or could not be verified.
    pub reason: Reason,
    /// Present only on positive verification.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempt: Option<AttemptId>,
    /// Present only on positive verification.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<Sha>,
}

impl ObserverReport {
    fn paused(reason: Reason) -> Self {
        Self {
            status: "paused",
            reason,
            attempt: None,
            commit: None,
        }
    }

    /// The maintenance command reports a verified result with exit code zero.
    pub const fn exit_code(&self) -> u8 {
        if matches!(self.reason, Reason::EvidenceVerified) {
            0
        } else {
            2
        }
    }
}

/// Observe existing evidence without taking any authority to dispatch or publish.
pub async fn observe_worker(
    request: &ObserverRequest,
    cancel: CancellationToken,
) -> ObserverReport {
    if cancel.is_cancelled() {
        return ObserverReport::paused(Reason::Timeout);
    }
    #[cfg(target_os = "linux")]
    return linux::observe(request.clone(), cancel).await;

    #[cfg(not(target_os = "linux"))]
    {
        let _ = request;
        ObserverReport::paused(Reason::Unavailable)
    }
}
