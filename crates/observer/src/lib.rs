//! Observation-only diagnostics for a paused synthetic Text author.

#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod overlay;
#[cfg(target_os = "linux")]
#[doc(hidden)]
pub use overlay::overlay_entry;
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

/// Trust settings for an opt-in observation of archived T3 state.
/// The supplied observer executable is entered only inside Bubblewrap.
#[derive(Clone, Debug)]
pub struct OverlayRuntime {
    /// Canonical executable in the qualified T3 0.1.16 release bundle.
    pub t3_binary: PathBuf,
    /// Canonical path to the packaged ForgeCrade observer executable.
    pub helper: PathBuf,
}

/// Stable outcomes of observation. None changes the worker's paused state.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// The established state lock could not be acquired.
    StateBusy,
    /// The source database or its WAL could not be verified and copied.
    SnapshotUnavailable,
    /// The selected runtime failed its pinned digest check.
    BundleMismatch,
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
    /// The saved provider report identified a rate limit.
    RateLimit,
    /// The saved provider report identified a quota stop.
    Quota,
    /// The saved provider report identified an authentication stop.
    Auth,
    /// The saved provider report identified an unavailable provider or model.
    Provider,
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
    observe(request, None, cancel).await
}

#[cfg(target_os = "linux")]
async fn resolve_binary(
    cancel: &CancellationToken,
    operation: impl FnOnce() -> std::io::Result<PathBuf> + Send + 'static,
) -> Result<Option<PathBuf>, Reason> {
    tokio::select! {
        biased;
        ()=cancel.cancelled()=>Err(Reason::Timeout),
        result=tokio::task::spawn_blocking(operation)=>Ok(result.ok().and_then(Result::ok)),
    }
}

#[cfg(all(test, target_os = "linux"))]
#[tokio::test(flavor = "current_thread")]
async fn delayed_resolution_can_be_cancelled_before_staging() {
    let (ready, entered) = tokio::sync::oneshot::channel();
    let (release, latch) = std::sync::mpsc::channel();
    let cancel = CancellationToken::new();
    let signal = cancel.clone();
    let task = tokio::spawn(async move {
        resolve_binary(&signal, move || {
            ready.send(()).unwrap();
            latch
                .recv_timeout(std::time::Duration::from_secs(3))
                .map_err(std::io::Error::other)?;
            Ok(PathBuf::new())
        })
        .await
    });
    entered.await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    cancel.cancel();
    assert!(matches!(task.await.unwrap(), Err(Reason::Timeout)));
    release.send(()).unwrap();
}

/// Verify the operator-selected executable and all of its runtime assets before
/// the first invocation. An unavailable or substituted bundle never falls back
/// to an observation with weaker requirements.
#[cfg(target_os = "linux")]
pub async fn observe_worker_with_bundle(
    request: &ObserverRequest,
    configuration: &OverlayRuntime,
    cancel: CancellationToken,
) -> ObserverReport {
    let binary = &configuration.t3_binary;
    let Some(source) = binary.parent() else {
        return ObserverReport::paused(Reason::Unavailable);
    };
    let path = binary.clone();
    let Ok(canonical) = resolve_binary(&cancel, move || path.canonicalize()).await else {
        return ObserverReport::paused(Reason::Timeout);
    };
    if binary.file_name() != Some(std::ffi::OsStr::new("t3"))
        || !binary.is_absolute()
        || canonical.as_ref() != Some(binary)
    {
        return ObserverReport::paused(Reason::Unavailable);
    }
    let bundle = match forgecrade_t3::VerifiedBundle::stage(source.to_owned(), &cancel).await {
        Ok(bundle) => bundle,
        Err(error) => {
            return ObserverReport::paused(if cancel.is_cancelled() {
                Reason::Timeout
            } else {
                staging_reason(error)
            });
        }
    };
    let staged = OverlayRuntime {
        t3_binary: bundle.path().join("t3"),
        helper: configuration.helper.clone(),
    };
    observe_worker_with_overlay(request, &staged, cancel).await
}

/// Observe the saved turn through a caller-authenticated CLI in a Linux overlay.
/// This lower-level transport also accepts explicitly injected synthetic peers.
/// Use `observe_worker_with_bundle` for all operator-selected executables on Linux.
/// The CLI reads a bounded copy and has no access to the original database,
/// original checkout, provider, credentials or host network.
pub async fn observe_worker_with_overlay(
    request: &ObserverRequest,
    configuration: &OverlayRuntime,
    cancel: CancellationToken,
) -> ObserverReport {
    observe(request, Some(configuration), cancel).await
}

async fn observe(
    request: &ObserverRequest,
    configuration: Option<&OverlayRuntime>,
    cancel: CancellationToken,
) -> ObserverReport {
    if cancel.is_cancelled() {
        return ObserverReport::paused(Reason::Timeout);
    }
    #[cfg(target_os = "linux")]
    return linux::observe(request.clone(), configuration.cloned(), cancel).await;

    #[cfg(not(target_os = "linux"))]
    {
        let _ = (request, configuration);
        ObserverReport::paused(Reason::Unavailable)
    }
}

#[cfg(target_os = "linux")]
fn staging_reason(error: forgecrade_t3::ProviderError) -> Reason {
    use forgecrade_t3::ProviderError::*;
    match error {
        Cancelled | Expired => Reason::Timeout,
        Storage => Reason::SnapshotUnavailable,
        StagingBusy => Reason::StateBusy,
        Protocol => Reason::BundleMismatch,
        _ => Reason::Unavailable,
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn runtime_staging_preserves_diagnostic_categories() {
    use forgecrade_t3::ProviderError as E;
    for (error, reason) in [
        (E::Storage, Reason::SnapshotUnavailable),
        (E::StagingBusy, Reason::StateBusy),
        (E::Protocol, Reason::BundleMismatch),
        (E::Unavailable, Reason::Unavailable),
        (E::Cancelled, Reason::Timeout),
    ] {
        assert_eq!(staging_reason(error), reason);
    }
}
