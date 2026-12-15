//! Standalone check reports and the runtime availability probe.

pub use forgecrade_domain::{CheckOutcome, CheckResult as CheckReport};
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// The closed set of standalone checks that may be authorized for an intake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckKind {
    /// Run `node --test index.test.mjs` on a private copy.
    Test,
    /// Run `node build.mjs` with a disposable bounded output directory.
    Build,
}

pub(crate) fn elapsed_ms(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_nanos().div_ceil(1_000_000)).unwrap_or(u64::MAX)
}

#[derive(Clone, Copy)]
#[cfg_attr(
    not(target_os = "linux"),
    expect(dead_code, reason = "only Linux can stage the allowed filenames")
)]
pub(crate) enum NodeProfile {
    Intake(CheckKind),
    Text(ModuleFile),
    MinutesSuite,
    MinutesOracle,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModuleFile {
    Index,
    Label,
}

impl ModuleFile {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Index => "index.mjs",
            Self::Label => "label.mjs",
        }
    }
}

pub(crate) struct NodeResult {
    pub(crate) exit: u8,
    pub(crate) stdout: Vec<u8>,
}

pub(crate) enum NodeError {
    Unavailable,
    Interrupted,
}

pub(crate) async fn run_node(
    profile: NodeProfile,
    module: &[u8],
    script: &[u8],
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<NodeResult, NodeError> {
    if cancel.is_cancelled() || Instant::now() >= deadline {
        return Err(NodeError::Interrupted);
    }
    #[cfg(target_os = "linux")]
    return crate::linux::run_node(profile, module, script, deadline, cancel).await;

    #[cfg(not(target_os = "linux"))]
    {
        let _ = (profile, module, script);
        Err(NodeError::Unavailable)
    }
}

/// Run the selected command using two authorized blobs read from an exact Git
/// commit. The caller must enforce that approval and the project scope before
/// handing the blobs to this function. The wall budget covers staging and
/// execution. Only the Linux namespace sandbox can execute repository code.
pub async fn run_check(
    kind: CheckKind,
    module: &[u8],
    script: &[u8],
    budget: Duration,
    cancel: CancellationToken,
) -> CheckReport {
    let start = Instant::now();
    let result = if let Some(deadline) = start.checked_add(budget) {
        run_node(NodeProfile::Intake(kind), module, script, deadline, &cancel).await
    } else {
        Err(NodeError::Unavailable)
    };
    let duration_ms = elapsed_ms(start);
    let (exit, outcome) = match result {
        Ok(_) if cancel.is_cancelled() || u128::from(duration_ms) > budget.as_millis() => {
            (-1, CheckOutcome::Interrupted)
        }
        Ok(NodeResult { exit: 0, .. }) => (0, CheckOutcome::Passed),
        Ok(NodeResult { exit, .. }) => (i16::from(exit), CheckOutcome::Failed),
        Err(NodeError::Interrupted) => (-1, CheckOutcome::Interrupted),
        Err(NodeError::Unavailable) => (-1, CheckOutcome::Unavailable),
    };
    CheckReport {
        exit,
        outcome,
        duration_ms,
    }
}

/// Verify the fixed Linux command path with a confined native probe. The return
/// value applies to this host at the time of the probe.
pub async fn probe_check_support() -> bool {
    #[cfg(target_os = "linux")]
    return crate::linux::probe().await;

    #[cfg(not(target_os = "linux"))]
    false
}
