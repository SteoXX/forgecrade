//! Native Linux transport for the external T3 CLI and a deterministic offline peer.

use std::{
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    process::{Child, Command},
    sync::Semaphore,
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

use crate::{
    DispatchLease, ProviderCommand, ProviderError, QUALIFIED_T3_VERSION, T3Transport, TurnIntent,
    journal::{Journal, check_directory, create_private_directory},
    types::runtime_id_valid,
    wire::{MAX_REPLY, decode},
};

const T3: &str = "/opt/t3/t3";
const SOCKET: &str = "/control/t3.sock";
const CONTROL_LIMIT: usize = 36_000;
const CLI_DEADLINE: Duration = Duration::from_secs(14);
const SYSTEM_PATH: &str = "/usr/bin:/bin";

/// A Linux process and its private Unix control socket. The process owns the T3
/// runtime and its synthetic peer in a networkless PID and mount namespace.
pub struct OfflineT3Session {
    runtime: Child,
    socket: tempfile::TempDir,
    worktrees: PathBuf,
}

impl OfflineT3Session {
    /// Starts external T3 0.1.16 on an existing, canonical, disposable synthetic
    /// repository at `state/repo`. Pass the current build's sidecar executable.
    /// No environment variables, host home directory or credential files are mounted.
    ///
    /// Call [Self::shutdown] for a confirmed stop, or drop the handle to request termination.
    ///
    /// # Errors
    ///
    /// Fails if Bubblewrap, the pinned runtime, the sidecar or scope checks are unavailable.
    pub async fn launch(
        state: &Path,
        bundle: &Path,
        sidecar: &Path,
        cancel: &CancellationToken,
    ) -> Result<Self, ProviderError> {
        check_directory(state)?;
        check_directory(bundle)?;
        if state.parent().is_none()
            || !bundle.join("t3").is_file()
            || !sidecar.is_file()
            || canonical_file(sidecar)? != sidecar
            || state.starts_with(bundle)
        {
            return Err(ProviderError::Scope);
        }
        let repo = state.join("repo");
        check_directory(&repo)?;
        check_directory(&repo.join(".git"))?;
        if repo.join(".git/objects/info/alternates").exists() {
            return Err(ProviderError::Scope);
        }
        for directory in ["t3-runtime", "intervals", "t3-receipts"] {
            create_private_directory(&state.join(directory))?;
        }
        let worktrees_root = state.join("t3-runtime/worktrees");
        create_private_directory(&worktrees_root)?;
        let worktrees = worktrees_root.join("repo");
        create_private_directory(&worktrees)?;
        let socket = tempfile::Builder::new()
            .prefix("forgecrade-t3-")
            .tempdir_in("/tmp")
            .map_err(|_| ProviderError::Storage)?;

        let mut command = Command::new("/usr/bin/bwrap");
        command
            .env_clear()
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .args([
                "--unshare-all",
                "--die-with-parent",
                "--new-session",
                "--clearenv",
            ])
            .args(["--ro-bind", "/usr", "/usr", "--symlink", "usr/bin", "/bin"])
            .args([
                "--symlink",
                "usr/lib",
                "/lib",
                "--symlink",
                "usr/lib64",
                "/lib64",
            ])
            .args(["--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp"])
            .args([
                "--setenv",
                "HOME",
                "/tmp",
                "--setenv",
                "PATH",
                "/runtime:/usr/bin:/bin",
            ])
            .args([
                "--setenv",
                "LANG",
                "C.UTF-8",
                "--setenv",
                "T3CODE_CLI_NON_INTERACTIVE",
                "1",
            ])
            .args([
                "--setenv",
                "GIT_CONFIG_NOSYSTEM",
                "1",
                "--setenv",
                "GIT_CONFIG_GLOBAL",
                "/dev/null",
            ])
            .args([
                "--setenv",
                "GIT_TERMINAL_PROMPT",
                "0",
                "--setenv",
                "GIT_NO_REPLACE_OBJECTS",
                "1",
            ])
            .args([
                "--setenv",
                "GIT_NO_LAZY_FETCH",
                "1",
                "--setenv",
                "FORGECRADE_OFFLINE_ROOT",
            ])
            .arg(state)
            .arg("--ro-bind")
            .arg(bundle)
            .arg("/opt/t3")
            .arg("--ro-bind")
            .arg(sidecar)
            .arg("/runtime/forgecrade-t3-sidecar")
            .args(["--symlink", "forgecrade-t3-sidecar", "/runtime/codex"])
            .arg("--bind")
            .arg(socket.path())
            .arg("/control");
        for (mode, source) in [
            ("--bind", repo.as_path()),
            ("--bind", state.join("t3-runtime").as_path()),
            ("--bind", state.join("intervals").as_path()),
            ("--ro-bind", state.join("t3-receipts").as_path()),
        ] {
            command.arg(mode).arg(source).arg(source);
        }
        command
            .arg("--chdir")
            .arg(&repo)
            .args(["--", "/runtime/forgecrade-t3-sidecar", "serve"]);
        let runtime = command.spawn().map_err(|_| ProviderError::Unavailable)?;
        let mut session = Self {
            runtime,
            socket,
            worktrees,
        };
        for _ in 0..120 {
            if session
                .runtime
                .try_wait()
                .map_err(|_| ProviderError::Transport)?
                .is_some()
            {
                return Err(ProviderError::Unavailable);
            }
            if session.socket.path().join("t3.sock").exists() {
                return Ok(session);
            }
            tokio::select! {
                () = cancel.cancelled() => return Err(ProviderError::Cancelled),
                () = tokio::time::sleep(Duration::from_millis(100)) => {}
            }
        }
        Err(ProviderError::Expired)
    }

    /// The one worktree directory that the adapter may use for proofs.
    pub fn worktrees(&self) -> &Path {
        &self.worktrees
    }

    /// Stops the isolated T3 service and waits for the namespace process to exit.
    ///
    /// # Errors
    ///
    /// Reports an unconfirmed stop as a transport failure.
    pub async fn shutdown(mut self) -> Result<(), ProviderError> {
        if self
            .runtime
            .try_wait()
            .map_err(|_| ProviderError::Transport)?
            .is_none()
        {
            self.runtime
                .kill()
                .await
                .map_err(|_| ProviderError::Transport)?;
        }
        Ok(())
    }
}

impl T3Transport for OfflineT3Session {
    async fn execute(
        &self,
        command: ProviderCommand<'_>,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, ProviderError> {
        let wire = match command {
            ProviderCommand::Version => Control::Version,
            ProviderCommand::Help(command) => Control::Help {
                name: command.name().to_owned(),
            },
            ProviderCommand::List => Control::List,
            ProviderCommand::Show(id) => Control::Show { id: id.to_owned() },
            ProviderCommand::Start {
                intent,
                message,
                lease,
            } => {
                lease.check()?;
                Control::Start {
                    intent: intent.clone(),
                    message: message.to_owned(),
                    lease,
                }
            }
            ProviderCommand::Interrupt { thread_id, run_id } => {
                if !runtime_id_valid(thread_id) || !runtime_id_valid(run_id) {
                    return Err(ProviderError::Scope);
                }
                // The offline peer watches the private journal's run
                // cancellation marker. The public CLI has no turn interrupt.
                // Confirmation requires a new list/show snapshot.
                return Ok(Vec::new());
            }
        };
        let request = async {
            let socket = self.socket.path().join("t3.sock");
            let mut connection = UnixStream::connect(socket)
                .await
                .map_err(|_| ProviderError::Transport)?;
            let bytes = serde_json::to_vec(&wire).map_err(|_| ProviderError::Protocol)?;
            if bytes.len() > CONTROL_LIMIT {
                return Err(ProviderError::Scope);
            }
            connection
                .write_all(&bytes)
                .await
                .map_err(|_| ProviderError::Transport)?;
            connection
                .shutdown()
                .await
                .map_err(|_| ProviderError::Transport)?;
            let mut response = Vec::new();
            connection
                .take(MAX_REPLY as u64 + 1)
                .read_to_end(&mut response)
                .await
                .map_err(|_| ProviderError::Transport)?;
            if response.is_empty() || response.len() > MAX_REPLY {
                return Err(ProviderError::Transport);
            }
            Ok(response)
        };
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(ProviderError::Cancelled),
            result = tokio::time::timeout(CLI_DEADLINE, request) => result.map_err(|_| ProviderError::Expired)?
        }
    }
}

fn canonical_file(path: &Path) -> Result<PathBuf, ProviderError> {
    path.canonicalize().map_err(|_| ProviderError::Scope)
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Control {
    Version,
    Help {
        name: String,
    },
    List,
    Show {
        id: String,
    },
    Start {
        intent: TurnIntent,
        message: String,
        lease: DispatchLease,
    },
}

impl Control {
    fn args(&self, root: &Path, journal: &Journal) -> Result<Vec<OsString>, ProviderError> {
        let base = root.join("t3-runtime");
        let project = root.join("repo");
        let common = |action: &str| {
            ["thread", action, "--json", "--base-dir"]
                .into_iter()
                .map(OsString::from)
                .chain(std::iter::once(base.clone().into_os_string()))
                .collect::<Vec<_>>()
        };
        let mut args = Vec::new();
        match self {
            Self::Version => args.push("--version".into()),
            Self::Help { name } if matches!(name.as_str(), "list" | "show" | "start") => {
                args.extend(["thread", name.as_str(), "--help"].map(OsString::from));
            }
            Self::List => {
                args = common("list");
                args.extend([OsString::from("--project"), project.into_os_string()]);
            }
            Self::Show { id } if runtime_id_valid(id) && !id.starts_with('-') => {
                args = common("show");
                args.extend(["--messages", "8"].map(OsString::from));
                args.push(id.into());
            }
            Self::Start {
                intent,
                message,
                lease,
            } if !message.is_empty() && message.len() <= 32_000 && !message.starts_with('-') => {
                journal.verify_dispatch(intent)?;
                lease.check()?;
                args = common("start");
                args.extend([
                    OsString::from("--title"),
                    intent.title().into(),
                    "--provider".into(),
                    "codex".into(),
                    "--model".into(),
                    intent.model().into(),
                    "--option".into(),
                    "reasoningEffort=low".into(),
                    "--worktree".into(),
                    intent.sha().into(),
                    "--branch".into(),
                    intent.branch().into(),
                    "--".into(),
                    project.into_os_string(),
                    message.into(),
                ]);
            }
            _ => return Err(ProviderError::Scope),
        }
        Ok(args)
    }
}

async fn read_bounded<R: AsyncRead + Unpin>(read: R, max: usize) -> Result<Vec<u8>, ProviderError> {
    let mut buffer = Vec::new();
    read.take(max as u64 + 1)
        .read_to_end(&mut buffer)
        .await
        .map_err(|_| ProviderError::Transport)?;
    if buffer.len() > max {
        return Err(ProviderError::Protocol);
    }
    Ok(buffer)
}

async fn collect(command: &mut Command, timeout: Duration) -> Result<Vec<u8>, ProviderError> {
    let mut child = command
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| ProviderError::Transport)?;
    let stdout = child.stdout.take().ok_or(ProviderError::Transport)?;
    let response = tokio::time::timeout(timeout, async {
        let bytes = read_bounded(stdout, MAX_REPLY).await?;
        if !child
            .wait()
            .await
            .map_err(|_| ProviderError::Transport)?
            .success()
        {
            return Err(ProviderError::Transport);
        }
        Ok(bytes)
    })
    .await;
    if matches!(response, Err(_) | Ok(Err(_))) {
        let _ = child.kill().await;
    }
    response.map_err(|_| ProviderError::Expired)?
}

fn sandbox_root() -> Result<PathBuf, ProviderError> {
    let devices =
        std::fs::read_to_string("/proc/net/dev").map_err(|_| ProviderError::Unavailable)?;
    let interfaces: Vec<_> = devices
        .lines()
        .filter_map(|line| line.split_once(':').map(|(name, _)| name.trim()))
        .collect();
    let mounts =
        std::fs::read_to_string("/proc/self/mountinfo").map_err(|_| ProviderError::Unavailable)?;
    let bundle_mounted_readonly = mounts.lines().any(|line| {
        let mut fields = line.split_whitespace();
        fields.nth(4) == Some("/opt/t3")
            && fields
                .next()
                .is_some_and(|options| options.split(',').any(|item| item == "ro"))
    });
    let root = PathBuf::from(
        std::env::var_os("FORGECRADE_OFFLINE_ROOT").ok_or(ProviderError::Unavailable)?,
    );
    if interfaces != ["lo"]
        || !bundle_mounted_readonly
        || !Path::new("/runtime/codex").is_file()
        || std::env::var_os("HOME").as_deref() != Some(OsStr::new("/tmp"))
    {
        return Err(ProviderError::Unavailable);
    }
    check_directory(&root)?;
    Ok(root)
}

async fn client(
    mut stream: UnixStream,
    root: PathBuf,
    journal: Journal,
) -> Result<(), ProviderError> {
    let request = tokio::time::timeout(
        Duration::from_secs(2),
        read_bounded(&mut stream, CONTROL_LIMIT),
    )
    .await
    .map_err(|_| ProviderError::Expired)??;
    let request: Control = decode(&request)?;
    let args = request.args(&root, &journal)?;
    let output = collect(Command::new(T3).args(args), CLI_DEADLINE).await?;
    stream
        .write_all(&output)
        .await
        .map_err(|_| ProviderError::Transport)
}

async fn serve(root: PathBuf) -> Result<(), ProviderError> {
    let journal = Journal::open(&root)?;
    let repo = root.join("repo");
    if !git(&repo, &["remote"]).await?.is_empty() {
        return Err(ProviderError::Scope);
    }
    let version = collect(Command::new(T3).arg("--version"), Duration::from_secs(5)).await?;
    if std::str::from_utf8(&version)
        .map_err(|_| ProviderError::Protocol)?
        .trim()
        != QUALIFIED_T3_VERSION
    {
        return Err(ProviderError::Unavailable);
    }
    let mut server = Command::new(T3)
        .args([
            "--mode=desktop",
            "--host=127.0.0.1",
            "--port=38241",
            "--no-browser",
            "--base-dir",
        ])
        .arg(root.join("t3-runtime"))
        .arg("--auto-bootstrap-project-from-cwd")
        .current_dir(root.join("repo"))
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| ProviderError::Unavailable)?;

    let mut ready = false;
    for _ in 0..100 {
        if server
            .try_wait()
            .map_err(|_| ProviderError::Transport)?
            .is_some()
        {
            return Err(ProviderError::Unavailable);
        }
        if io::Result::is_ok(&tokio::net::TcpStream::connect("127.0.0.1:38241").await) {
            let args = Control::List.args(&root, &journal)?;
            if collect(Command::new(T3).args(args), Duration::from_secs(2))
                .await
                .is_ok()
            {
                ready = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if !ready {
        return Err(ProviderError::Unavailable);
    }
    let listener = UnixListener::bind(SOCKET).map_err(|_| ProviderError::Transport)?;
    let permits = std::sync::Arc::new(Semaphore::new(8));
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            _ = server.wait() => {
                clients.shutdown().await;
                return Err(ProviderError::Transport);
            }
            _ = clients.join_next(), if !clients.is_empty() => {}
            accepted = listener.accept() => {
                let (stream, _) = accepted.map_err(|_| ProviderError::Transport)?;
                if let Ok(permit) = std::sync::Arc::clone(&permits).try_acquire_owned() {
                    let root = root.clone();
                    let journal = journal.clone();
                    clients.spawn(async move {
                        let _permit = permit;
                        let _ = client(stream, root, journal).await;
                    });
                }
            }
        }
    }
}

/// Internal entry point for the packaged offline sidecar.
#[doc(hidden)]
pub async fn offline_sidecar(args: Vec<OsString>, executable: &Path) -> Result<(), ProviderError> {
    let root = sandbox_root()?;
    if executable.file_name() == Some(OsStr::new("codex")) {
        return super::fixture::entry(root, &args).await;
    }
    if args == [OsString::from("serve")] {
        serve(root).await
    } else {
        Err(ProviderError::Scope)
    }
}

pub(crate) async fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>, ProviderError> {
    let mut command = Command::new("/usr/bin/git");
    command
        .env_clear()
        .env("PATH", SYSTEM_PATH)
        .env("HOME", "/tmp")
        .env("LANG", "C.UTF-8")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .arg("-C")
        .arg(root)
        .args(args);
    collect(&mut command, Duration::from_secs(3)).await
}
