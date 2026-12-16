//! Bounded process output and explicit child lifetime for the Linux sandbox.

#![cfg(target_os = "linux")]

use std::io;
use std::process::{ExitStatus, Stdio};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{ChildStdin, Command};
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;

const STREAM_BYTES: u64 = 65_536;

pub(crate) struct Output {
    pub(crate) status: ExitStatus,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
}

pub(crate) enum RunError {
    Spawn,
    Stopped,
    Unreaped,
}

async fn capture(reader: impl AsyncRead + Unpin) -> io::Result<Vec<u8>> {
    let mut buffer = Vec::new();
    reader
        .take(STREAM_BYTES + 1)
        .read_to_end(&mut buffer)
        .await?;
    if buffer.len() as u64 > STREAM_BYTES {
        return Err(io::Error::other("process output limit exceeded"));
    }
    Ok(buffer)
}

async fn send_input(pipe: Option<ChildStdin>, input: &[u8]) -> io::Result<()> {
    let Some(mut pipe) = pipe else {
        return Ok(());
    };
    match pipe.write_all(input).await {
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result,
    }
}

enum Input<'a> {
    Bytes(&'a [u8]),
    Lease(&'a std::fs::File),
}

/// Launches the PID namespace owner with bounded output and optional input.
pub(crate) async fn run(
    command: Command,
    input: &[u8],
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<Output, RunError> {
    run_with_input(command, Input::Bytes(input), deadline, cancel).await
}

/// Starts Bubblewrap with the QA lease transferred as FD 0.
pub(crate) async fn run_leased(
    command: Command,
    lease: &std::fs::File,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<Output, RunError> {
    run_with_input(command, Input::Lease(lease), deadline, cancel).await
}

/// The command launches the PID namespace owner. Parent-death signalling
/// tears down the sandbox when the coordinator or Bubblewrap is killed.
async fn run_with_input(
    mut command: Command,
    input: Input<'_>,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<Output, RunError> {
    if cancel.is_cancelled() || Instant::now() >= deadline {
        return Err(RunError::Stopped);
    }
    let (stdio, input) = match input {
        Input::Bytes([]) => (Stdio::null(), &[][..]),
        Input::Bytes(bytes) => (Stdio::piped(), bytes),
        Input::Lease(lease) => (
            Stdio::from(lease.try_clone().map_err(|_| RunError::Spawn)?),
            &[][..],
        ),
    };
    let mut child = command
        .kill_on_drop(true)
        .stdin(stdio)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| RunError::Spawn)?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().ok_or(RunError::Stopped)?;
    let stderr = child.stderr.take().ok_or(RunError::Stopped)?;
    let output = tokio::select! {
        biased;
        () = cancel.cancelled() => None,
        () = sleep_until(deadline) => None,
        result = async { tokio::try_join!(child.wait(), capture(stdout), capture(stderr), send_input(stdin, input)) } =>
            result.ok(),
    };
    if let Some((status, stdout, stderr, ())) = output {
        return Ok(Output {
            status,
            stdout,
            stderr,
        });
    }
    // Await the child explicitly on both timeout and cancellation. The guard
    // also kills it if the entire future is abandoned before this completes.
    if child.kill().await.is_err() && !matches!(child.try_wait(), Ok(Some(_))) {
        let _ = crate::TEXT_OWNER.try_with(|(_, uncertain)| {
            uncertain.store(true, std::sync::atomic::Ordering::Release);
        });
        return Err(RunError::Unreaped);
    }
    Err(RunError::Stopped)
}
