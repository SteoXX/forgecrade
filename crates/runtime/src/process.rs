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

/// The command must launch the PID-namespace owner. A kill then tears down the
/// whole namespace through Bubblewrap's parent-death signal.
pub(crate) async fn run(
    mut command: Command,
    input: &[u8],
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<Output, RunError> {
    if cancel.is_cancelled() || Instant::now() >= deadline {
        return Err(RunError::Stopped);
    }
    let mut child = command
        .kill_on_drop(true)
        .stdin(if input.is_empty() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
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
    let _ = child.kill().await;
    Err(RunError::Stopped)
}
