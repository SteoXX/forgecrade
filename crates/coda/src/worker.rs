//! Internal Linux QA worker. It owns a duplicate lease while reaping adopted
//! children, including when the caller dies during namespace teardown.

use std::{fs::File, time::Duration};

use forgecrade_runtime::{CodaError, CodaInvocation, CodaOutput};
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "linux")]
mod linux {
    use std::fs::{File, Metadata, symlink_metadata};
    use std::io::{BufWriter, Read, Write};
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::process::Stdio;
    use std::time::Duration;

    use forgecrade_runtime::{CodaError, CodaInvocation, CodaOutput, run_coda_leased};
    use rustix::fs::{Mode, OFlags, open};
    use rustix::io::{Errno, dup};
    use rustix::process::{WaitOptions, getpid, set_child_subreaper, wait};
    use rustix::time::{ClockId, clock_gettime};
    use serde::{Deserialize, Serialize};
    use tokio::io::AsyncReadExt;
    use tokio::process::Command;
    use tokio_util::sync::CancellationToken;

    const HELPER: &str = "forgecrade-coda";
    const PREFIX: &str = "forgecrade-coda-worker-";
    const MAX_REQUEST: u64 = 512 * 1024;
    const MAX_RESPONSE: u64 = 512 * 1024;
    const MAX_INVOCATION: Duration = Duration::from_secs(2);

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Request {
        files: Vec<(String, Vec<u8>)>,
        command: Invocation,
        deadline_ns: u64,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
    enum Invocation {
        Unit,
        CliTests,
        Cli { args: Vec<String>, input: Vec<u8> },
    }

    impl From<CodaInvocation<'_>> for Invocation {
        fn from(value: CodaInvocation<'_>) -> Self {
            match value {
                CodaInvocation::Unit => Self::Unit,
                CodaInvocation::CliTests => Self::CliTests,
                CodaInvocation::Cli { args, stdin } => Self::Cli {
                    args: args.iter().map(|arg| (*arg).to_owned()).collect(),
                    input: stdin.to_vec(),
                },
            }
        }
    }

    #[derive(Serialize, Deserialize)]
    #[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
    enum Reply {
        Result {
            exit: u8,
            stdout: Vec<u8>,
            stderr: Vec<u8>,
        },
        Invalid,
        Unavailable,
        Interrupted,
    }

    impl From<Result<CodaOutput, CodaError>> for Reply {
        fn from(result: Result<CodaOutput, CodaError>) -> Self {
            match result {
                Ok(CodaOutput {
                    exit,
                    stdout,
                    stderr,
                }) => Self::Result {
                    exit,
                    stdout,
                    stderr,
                },
                Err(CodaError::InvalidInput) => Self::Invalid,
                Err(CodaError::Unavailable) => Self::Unavailable,
                Err(CodaError::Interrupted) => Self::Interrupted,
            }
        }
    }

    impl From<Reply> for Result<CodaOutput, CodaError> {
        fn from(value: Reply) -> Self {
            match value {
                Reply::Result {
                    exit,
                    stdout,
                    stderr,
                } => Ok(CodaOutput {
                    exit,
                    stdout,
                    stderr,
                }),
                Reply::Invalid => Err(CodaError::InvalidInput),
                Reply::Unavailable => Err(CodaError::Unavailable),
                Reply::Interrupted => Err(CodaError::Interrupted),
            }
        }
    }

    pub(super) fn helper() -> Result<PathBuf, CodaError> {
        let own = std::env::current_exe().map_err(|_| CodaError::Unavailable)?;
        let parent = own.parent().ok_or(CodaError::Unavailable)?;
        // Cargo runs integration test executables from the adjacent deps folder.
        let bin = if parent.file_name().and_then(|name| name.to_str()) == Some("deps") {
            parent.parent().ok_or(CodaError::Unavailable)?
        } else {
            parent
        };
        let path = bin
            .join(HELPER)
            .canonicalize()
            .map_err(|_| CodaError::Unavailable)?;
        if !path.is_file() {
            return Err(CodaError::Unavailable);
        }
        Ok(path)
    }

    fn now_ns() -> Result<u64, CodaError> {
        let clock = clock_gettime(ClockId::Monotonic);
        let seconds = u64::try_from(clock.tv_sec).map_err(|_| CodaError::Unavailable)?;
        let nanos = u64::try_from(clock.tv_nsec).map_err(|_| CodaError::Unavailable)?;
        seconds
            .checked_mul(1_000_000_000)
            .and_then(|seconds| seconds.checked_add(nanos))
            .ok_or(CodaError::Unavailable)
    }

    async fn prepare<T: Send + 'static>(
        cancel: &CancellationToken,
        deadline: u64,
        operation: impl FnOnce() -> Result<T, CodaError> + Send + 'static,
    ) -> Result<T, CodaError> {
        let signal = cancel.clone();
        let value = tokio::task::spawn_blocking(move || {
            if signal.is_cancelled() || now_ns()? >= deadline {
                return Err(CodaError::Interrupted);
            }
            let value = operation()?;
            if signal.is_cancelled() || now_ns()? >= deadline {
                return Err(CodaError::Interrupted);
            }
            Ok(value)
        })
        .await
        .map_err(|_| CodaError::Unavailable)??;
        if cancel.is_cancelled() || now_ns()? >= deadline {
            return Err(CodaError::Interrupted);
        }
        Ok(value)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn delayed_staging_rechecks_cancellation_and_deadline() {
        for abort in [false, true] {
            let (send, receive) = tokio::sync::oneshot::channel();
            let (release, latch) = std::sync::mpsc::channel();
            let cancel = CancellationToken::new();
            let deadline = now_ns().unwrap() + if abort { 2_000_000_000 } else { 20_000_000 };
            let signal = cancel.clone();
            let work = tokio::spawn(async move {
                prepare(&signal, deadline, move || {
                    send.send(()).unwrap();
                    latch.recv_timeout(Duration::from_secs(3)).unwrap();
                    Ok(())
                })
                .await
            });
            receive.await.unwrap();
            tokio::time::sleep(Duration::from_millis(30)).await;
            if abort {
                cancel.cancel();
            }
            release.send(()).unwrap();
            assert!(matches!(work.await.unwrap(), Err(CodaError::Interrupted)));
        }
    }

    pub(super) async fn launch(
        files: &[(&str, &[u8])],
        invocation: CodaInvocation<'_>,
        budget: Duration,
        cancel: &CancellationToken,
        lease: &File,
    ) -> Result<CodaOutput, CodaError> {
        if cancel.is_cancelled() || budget.is_zero() {
            return Err(CodaError::Interrupted);
        }
        let nanos = u64::try_from(budget.min(MAX_INVOCATION).as_nanos())
            .map_err(|_| CodaError::InvalidInput)?;
        let deadline_ns = now_ns()?
            .checked_add(nanos)
            .ok_or(CodaError::InvalidInput)?;
        let request = Request {
            files: files
                .iter()
                .map(|(name, bytes)| ((*name).into(), bytes.to_vec()))
                .collect(),
            command: invocation.into(),
            deadline_ns,
        };
        let (staging, program) = prepare(cancel, deadline_ns, move || {
            let mut staging = tempfile::Builder::new()
                .prefix(PREFIX)
                .tempfile_in("/tmp")
                .map_err(|_| CodaError::Unavailable)?;
            let wire = serde_json::to_vec(&request).map_err(|_| CodaError::InvalidInput)?;
            if wire.len() as u64 > MAX_REQUEST {
                return Err(CodaError::InvalidInput);
            }
            staging
                .write_all(&wire)
                .map_err(|_| CodaError::Unavailable)?;
            Ok((staging, helper()?))
        })
        .await?;
        let path = staging.path();
        let mut child = Command::new(program)
            .arg("--qa-worker")
            .arg(path)
            .env_clear()
            .envs(
                ["FORGECRADE_CODA_NODE", "FORGECRADE_CODA_NODE_SHA256"]
                    .into_iter()
                    .filter_map(|name| std::env::var_os(name).map(|value| (name, value))),
            )
            .process_group(0)
            .stdin(lease.try_clone().map_err(|_| CodaError::Unavailable)?)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // The guardian must survive cancellation of this future or caller.
            .kill_on_drop(false)
            .spawn()
            .map_err(|_| CodaError::Unavailable)?;
        let stdout = child.stdout.take().ok_or(CodaError::Unavailable)?;
        let mut frame = Vec::new();
        let read = stdout.take(MAX_RESPONSE + 1).read_to_end(&mut frame).await;
        let status = child.wait().await.map_err(|_| CodaError::Interrupted)?;
        if cancel.is_cancelled() {
            return Err(CodaError::Interrupted);
        }
        read.map_err(|_| CodaError::Interrupted)?;
        if !status.success() || frame.len() as u64 > MAX_RESPONSE {
            return Err(CodaError::Interrupted);
        }
        serde_json::from_slice::<Reply>(&frame)
            .map_err(|_| CodaError::Interrupted)?
            .into()
    }

    fn matching_inode(left: &Metadata, right: &Metadata) -> bool {
        left.dev() == right.dev() && left.ino() == right.ino()
    }

    fn inherited_lease() -> Result<File, CodaError> {
        let file = File::from(dup(std::io::stdin()).map_err(|_| CodaError::Unavailable)?);
        let uid = get_uid();
        let path = format!("/tmp/forgecrade-m17-qa-{uid}.lock");
        let probe = File::from(
            open(
                path.as_str(),
                OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::RDONLY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|_| CodaError::Unavailable)?,
        );
        let expected = probe.metadata().map_err(|_| CodaError::Unavailable)?;
        if !expected.is_file()
            || expected.uid() != uid
            || expected.nlink() != 1
            || expected.mode() & 0o077 != 0
            || !matching_inode(
                &file.metadata().map_err(|_| CodaError::Unavailable)?,
                &expected,
            )
            || !matches!(probe.try_lock(), Err(std::fs::TryLockError::WouldBlock))
        {
            return Err(CodaError::Unavailable);
        }
        // The lock must belong to this inherited open file description.
        file.try_lock().map_err(|_| CodaError::Unavailable)?;
        Ok(file)
    }

    fn get_uid() -> u32 {
        rustix::process::getuid().as_raw()
    }

    fn read_request(path: &Path) -> Result<Request, CodaError> {
        if path.parent() != Some(Path::new("/tmp"))
            || !path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(PREFIX))
        {
            return Err(CodaError::InvalidInput);
        }
        let file = File::from(
            open(
                path,
                OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::RDONLY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|_| CodaError::InvalidInput)?,
        );
        let metadata = file.metadata().map_err(|_| CodaError::InvalidInput)?;
        if !metadata.is_file()
            || metadata.uid() != get_uid()
            || metadata.nlink() != 1
            || metadata.mode() & 0o077 != 0
            || metadata.len() > MAX_REQUEST
        {
            return Err(CodaError::InvalidInput);
        }
        let current = symlink_metadata(path).map_err(|_| CodaError::InvalidInput)?;
        if !matching_inode(&current, &metadata) {
            return Err(CodaError::InvalidInput);
        }
        std::fs::remove_file(path).map_err(|_| CodaError::Unavailable)?;
        let mut frame = Vec::new();
        file.take(MAX_REQUEST + 1)
            .read_to_end(&mut frame)
            .map_err(|_| CodaError::InvalidInput)?;
        if frame.len() as u64 > MAX_REQUEST {
            return Err(CodaError::InvalidInput);
        }
        serde_json::from_slice(&frame).map_err(|_| CodaError::InvalidInput)
    }

    fn reap_adopted_children() {
        loop {
            match wait(WaitOptions::empty()) {
                Ok(Some(_)) | Err(Errno::INTR) => {}
                Err(Errno::CHILD) | Ok(None) => return,
                // On an unexpected kernel error keep the lease and fail closed.
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    pub(super) async fn serve(path: &Path) -> bool {
        let report = run(path).await;
        let reply = Reply::from(report);
        tokio::task::spawn_blocking(move || {
            let mut stdout = BufWriter::new(std::io::stdout().lock());
            serde_json::to_writer(&mut stdout, &reply).is_ok() && stdout.flush().is_ok()
        })
        .await
        .unwrap_or(false)
    }

    async fn run(path: &Path) -> Result<CodaOutput, CodaError> {
        let path = path.to_owned();
        let (lease, request) = tokio::task::spawn_blocking(move || {
            Ok::<_, CodaError>((inherited_lease()?, read_request(&path)?))
        })
        .await
        .map_err(|_| CodaError::Unavailable)??;
        let remaining = |deadline: u64| -> Result<Duration, CodaError> {
            let duration = Duration::from_nanos(deadline.saturating_sub(now_ns()?));
            if duration > MAX_INVOCATION {
                return Err(CodaError::InvalidInput);
            }
            if duration.is_zero() {
                return Err(CodaError::Interrupted);
            }
            Ok(duration)
        };
        set_child_subreaper(Some(getpid())).map_err(|_| CodaError::Unavailable)?;
        let files = request
            .files
            .iter()
            .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
            .collect::<Vec<_>>();
        let mut argv = Vec::new();
        let invocation = match &request.command {
            Invocation::Unit => CodaInvocation::Unit,
            Invocation::CliTests => CodaInvocation::CliTests,
            Invocation::Cli { args, input } => {
                argv.extend(args.iter().map(String::as_str));
                CodaInvocation::Cli {
                    args: &argv,
                    stdin: input,
                }
            }
        };
        let report = run_coda_leased(
            &files,
            invocation,
            remaining(request.deadline_ns)?,
            CancellationToken::new(),
            &lease,
        )
        .await;
        // A killed namespace's init may close inherited files before its
        // children are reaped. This supervisor stays alive and retains the
        // lease until Linux confirms the entire adopted child set is gone.
        tokio::task::spawn_blocking(reap_adopted_children)
            .await
            .map_err(|_| CodaError::Interrupted)?;
        drop(lease);
        report
    }
}

pub(crate) fn available() -> bool {
    #[cfg(target_os = "linux")]
    return linux::helper().is_ok();

    #[cfg(not(target_os = "linux"))]
    false
}

pub(crate) async fn launch(
    files: &[(&str, &[u8])],
    invocation: CodaInvocation<'_>,
    budget: Duration,
    cancel: &CancellationToken,
    lease: &File,
) -> Result<CodaOutput, CodaError> {
    #[cfg(target_os = "linux")]
    return linux::launch(files, invocation, budget, cancel, lease).await;

    #[cfg(not(target_os = "linux"))]
    {
        let _ = (files, invocation, budget, cancel, lease);
        Err(CodaError::Unavailable)
    }
}

/// Internal child entry point. The caller supplies the transferable QA lock on
/// stdin and a bounded private request. This worker has no journal authority.
#[doc(hidden)]
pub async fn serve_qa_worker(path: &std::path::Path) -> bool {
    #[cfg(target_os = "linux")]
    return linux::serve(path).await;

    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        false
    }
}
