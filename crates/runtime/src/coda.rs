//! Confined Node invocations for Coda's known test and observation commands.

use std::collections::BTreeSet;
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

const FILES: &[&str] = &[
    "cli.mjs",
    "package.json",
    "src/select.mjs",
    "src/summary.mjs",
    "test/cli.test.mjs",
    "test/select.test.mjs",
    "test/summary.test.mjs",
];

/// Coda accepts only the commands of the versioned fixture profile.
#[derive(Clone, Copy, Debug)]
pub enum CodaInvocation<'a> {
    /// Run both bounded visible unit suites with TAP reporting.
    Unit,
    /// Run only the bounded visible CLI suite with TAP reporting.
    CliTests,
    /// Feed a single evaluator-owned vector to the target CLI.
    Cli {
        /// Arguments passed after the fixed Node entry point.
        args: &'a [&'a str],
        /// Bounded input specific to this one execution.
        stdin: &'a [u8],
    },
}

/// Captured Coda output for interpretation within the evaluator.
pub struct CodaOutput {
    /// Verified process status code.
    pub exit: u8,
    /// Bounded output bytes. Keep inside the oracle and do not write to logs.
    pub stdout: Vec<u8>,
    /// Bounded error bytes. Keep inside the oracle and do not write to logs.
    pub stderr: Vec<u8>,
}

/// Reason the application could not obtain a Coda process result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodaError {
    /// Unsupported paths, duplicate files, or an overlong input vector.
    InvalidInput,
    /// Node or the sandbox could not be opened safely.
    Unavailable,
    /// Cancellation, timeout or excessive output interrupted the invocation.
    Interrupted,
}

impl From<crate::checks::NodeError> for CodaError {
    fn from(error: crate::checks::NodeError) -> Self {
        match error {
            crate::checks::NodeError::Unavailable => Self::Unavailable,
            crate::checks::NodeError::Interrupted => Self::Interrupted,
        }
    }
}

/// Evaluate one authorized Coda invocation on staged candidate bytes.
/// Bridge only already-verified Git blobs to this boundary. Host-level QA
/// arbitration and digest checks belong to the workflow coordinator.
///
/// # Errors
///
/// Refuses unknown paths, absent prerequisites and interrupted execution.
pub async fn run_coda(
    files: &[(&str, &[u8])],
    invocation: CodaInvocation<'_>,
    budget: Duration,
    cancel: CancellationToken,
) -> Result<CodaOutput, CodaError> {
    run_impl(files, invocation, budget, cancel, None).await
}

/// Run a Coda check while the sandbox itself retains the already held host QA lease.
/// Bubblewrap owns a duplicate until the PID namespace finishes, including after
/// the coordinator is killed. The caller must acquire the lock before invoking this.
pub async fn run_coda_leased(
    files: &[(&str, &[u8])],
    invocation: CodaInvocation<'_>,
    budget: Duration,
    cancel: CancellationToken,
    lease: &std::fs::File,
) -> Result<CodaOutput, CodaError> {
    run_impl(files, invocation, budget, cancel, Some(lease)).await
}

async fn run_impl(
    files: &[(&str, &[u8])],
    invocation: CodaInvocation<'_>,
    budget: Duration,
    cancel: CancellationToken,
    lease: Option<&std::fs::File>,
) -> Result<CodaOutput, CodaError> {
    let mut paths = BTreeSet::new();
    if files.is_empty()
        || files.len() > FILES.len()
        || files.iter().any(|(path, bytes)| {
            !FILES.contains(path) || !paths.insert(*path) || bytes.len() > 256 * 1024
        })
        || matches!(invocation, CodaInvocation::Cli { args, stdin }
            if args.len() > 32 || stdin.len() > 65_536
                || args.iter().any(|arg| arg.len() > 256 || arg.contains('\0')))
    {
        return Err(CodaError::InvalidInput);
    }
    let deadline = Instant::now()
        .checked_add(budget)
        .ok_or(CodaError::InvalidInput)?;
    if cancel.is_cancelled() || Instant::now() >= deadline {
        return Err(CodaError::Interrupted);
    }

    #[cfg(target_os = "linux")]
    return crate::linux::run_coda(files, invocation, deadline, &cancel, lease).await;

    #[cfg(not(target_os = "linux"))]
    {
        let _ = lease;
        Err(CodaError::Unavailable)
    }
}

/// Verify the Coda executable inside the same read-only namespaces as QA.
/// The fingerprint includes the selected bytes and version without the host path.
pub async fn coda_node_identity() -> Option<String> {
    #[cfg(target_os = "linux")]
    return crate::linux::coda_identity().await;
    #[cfg(not(target_os = "linux"))]
    None
}
