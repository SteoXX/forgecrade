//! Native Linux transport for the external T3 CLI and a deterministic offline peer.

use std::{
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io,
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        net::UnixStream as BlockingUnixStream,
    },
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    process::Command,
    sync::{Semaphore, oneshot},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

use crate::{
    DispatchLease, M2Input, ProviderCommand, ProviderError, QUALIFIED_T3_VERSION, T3Transport,
    TurnIntent,
    bundle::{BundleError, PreparedFiles},
    journal::{Journal, check_directory, create_private_directory},
    types::runtime_id_valid,
    wire::{MAX_REPLY, decode},
};

const T3: &str = "/opt/t3/t3";
const SOCKET: &str = "/control/t3.sock";
const CONTROL_LIMIT: usize = 36_000;
pub(crate) const CLI_DEADLINE: Duration = Duration::from_secs(14);
const SYSTEM_PATH: &str = "/usr/bin:/bin";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FixtureProfile {
    Invoice,
    Tax,
    M2,
}

impl FixtureProfile {
    fn directory(self) -> &'static str {
        match self {
            Self::Invoice | Self::M2 => "t3-runtime",
            Self::Tax => "t3-runtime-tax",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Invoice => "invoice",
            Self::Tax => "invoice-tax",
            Self::M2 => "m2",
        }
    }
}

/// A Linux process and its private Unix control socket. The process owns the T3
/// runtime and its synthetic peer in a networkless PID and mount namespace.
pub struct OfflineT3Session {
    runtime: RuntimeProcess,
    broker: crate::broker::Broker,
    socket: Arc<tempfile::TempDir>,
    worktrees: PathBuf,
    pub(crate) journal: Journal,
}

impl OfflineT3Session {
    /// Fence an existing idle runtime during owner recovery. Never create a
    /// replacement lock if the original supervisor evidence is unavailable.
    ///
    /// # Errors
    /// Rejects missing or changed lock files and live supervisors.
    pub fn fence_idle(state: &Path, parallel: bool) -> Result<impl Send + use<>, ProviderError> {
        let primary = Self::fence_directory(&state.join(FixtureProfile::Invoice.directory()))?;
        let tax = state.join(FixtureProfile::Tax.directory());
        let auxiliary = match fs::symlink_metadata(&tax) {
            Ok(_) => Some(Self::fence_directory(&tax)?),
            Err(error) if !parallel && error.kind() == io::ErrorKind::NotFound => None,
            Err(_) => return Err(ProviderError::Storage),
        };
        Ok((primary, auxiliary))
    }

    fn fence_directory(dir: &Path) -> Result<RuntimeLock, ProviderError> {
        let path = dir.join("forgecrade.lock");
        if path.canonicalize().ok().as_ref() != Some(&path) {
            return Err(ProviderError::Scope);
        }
        let metadata = fs::symlink_metadata(&path).map_err(|_| ProviderError::Storage)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|_| ProviderError::Storage)?;
        let opened = file.metadata().map_err(|_| ProviderError::Storage)?;
        if !metadata.is_file()
            || opened.len() != 0
            || opened.nlink() != 1
            || opened.ino() != metadata.ino()
            || opened.dev() != metadata.dev()
        {
            return Err(ProviderError::Scope);
        }
        file.try_lock().map_err(|_| ProviderError::Conflict)?;
        // Quarantine may have been recorded between inspection and acquisition.
        let current = fs::symlink_metadata(&path).map_err(|_| ProviderError::Storage)?;
        if current.len() != 0
            || current.nlink() != 1
            || current.ino() != opened.ino()
            || current.dev() != opened.dev()
        {
            return Err(ProviderError::Conflict);
        }
        Ok(RuntimeLock(file))
    }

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
        let files = stage_inputs(bundle, sidecar, cancel).await?;
        Self::launch_prepared(state, &files, cancel, FixtureProfile::Invoice).await
    }

    /// Starts the distinct M2 fixture using explicit project registration.
    /// No default thread is bootstrapped and the runtime cannot host Invoice turns.
    ///
    /// # Errors
    ///
    /// Refuses another profile or an already-owned runtime, and fails closed
    /// if the isolated server or public project registration cannot be confirmed.
    pub async fn launch_m2(
        state: &Path,
        bundle: &Path,
        sidecar: &Path,
        cancel: &CancellationToken,
    ) -> Result<Self, ProviderError> {
        let files = stage_inputs(bundle, sidecar, cancel).await?;
        Self::launch_prepared(state, &files, cancel, FixtureProfile::M2).await
    }

    pub(crate) async fn launch_prepared(
        state: &Path,
        files: &PreparedFiles,
        cancel: &CancellationToken,
        profile: FixtureProfile,
    ) -> Result<Self, ProviderError> {
        Self::launch_bound(state, files, cancel, profile, None).await
    }

    pub(crate) async fn launch_bound(
        state: &Path,
        files: &PreparedFiles,
        cancel: &CancellationToken,
        profile: FixtureProfile,
        grant: Option<crate::broker::Grant>,
    ) -> Result<Self, ProviderError> {
        if cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        let root = state.to_owned();
        let PreparedState {
            repo,
            owner,
            socket,
            worktrees,
            journal,
        } = prepare_async(cancel, move || PreparedState::open(&root, profile)).await?;
        let bundle = files.bundle_path();
        let sidecar = files.sidecar_path();
        let control = socket.path().join("control");
        let provider_socket = socket.path().join("codex.sock");
        let mut broker = crate::broker::Broker::start(
            &provider_socket,
            Arc::clone(&socket),
            state.to_owned(),
            crate::broker::ConfinedLauncher::staged(files),
            Arc::clone(&owner),
            grant,
        )?;

        let mut command = std::process::Command::new("/usr/bin/bwrap");
        command
            .env_clear()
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
            // An instrumented sidecar must never emit its profile into the checkout.
            .args(["--setenv", "LLVM_PROFILE_FILE", "/tmp/sidecar-%p.profraw"])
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
            .arg(&bundle)
            .arg("/opt/t3")
            .arg("--ro-bind")
            .arg(&sidecar)
            .arg("/runtime/forgecrade-t3-sidecar")
            .args(["--symlink", "forgecrade-t3-sidecar", "/runtime/codex"])
            .arg("--bind")
            .arg(control)
            .arg("/control")
            .arg("--ro-bind")
            .arg(provider_socket)
            .arg("/broker/codex.sock");
        for (mode, source) in [
            ("--bind", repo.as_path()),
            ("--bind", state.join(profile.directory()).as_path()),
            ("--bind", state.join("intervals").as_path()),
            ("--ro-bind", state.join("t3-receipts").as_path()),
        ] {
            command.arg(mode).arg(source).arg(source);
        }
        command.arg("--chdir").arg(&repo).args([
            "--",
            "/runtime/forgecrade-t3-sidecar",
            "serve",
            profile.name(),
        ]);
        let runtime =
            match RuntimeProcess::spawn(command, owner, Arc::clone(&socket), files.ownership()) {
                Ok(runtime) => runtime,
                Err(error) => {
                    broker.shutdown().await?;
                    return Err(error);
                }
            };
        let mut session = Self {
            runtime,
            broker,
            socket,
            worktrees,
            journal,
        };
        let startup = async {
            for _ in 0..120 {
                if cancel.is_cancelled() {
                    return Err(ProviderError::Cancelled);
                }
                session.runtime.check_alive()?;
                if tokio::fs::try_exists(session.socket.path().join("control/t3.sock"))
                    .await
                    .map_err(|_| ProviderError::Storage)?
                {
                    return Ok(());
                }
                tokio::select! {
                    () = cancel.cancelled() => return Err(ProviderError::Cancelled),
                    () = tokio::time::sleep(Duration::from_millis(100)) => {}
                }
            }
            Err(ProviderError::Expired)
        }
        .await;
        match startup {
            Ok(()) => Ok(session),
            Err(error) => {
                let cleanup = session.shutdown().await;
                if matches!(cleanup, Err(ProviderError::Transport)) {
                    return cleanup.and(Err(error));
                }
                Err(error)
            }
        }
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
        let provider = self.broker.shutdown().await;
        let runtime = self.runtime.stop_and_reap().await;
        provider.and(runtime)
    }
}

struct PreparedState {
    repo: PathBuf,
    owner: Arc<RuntimeLock>,
    socket: Arc<tempfile::TempDir>,
    worktrees: PathBuf,
    pub(crate) journal: Journal,
}

impl PreparedState {
    fn open(state: &Path, profile: FixtureProfile) -> Result<Self, ProviderError> {
        check_directory(state)?;
        if state.parent().is_none() {
            return Err(ProviderError::Scope);
        }
        let repo = state.join("repo");
        check_directory(&repo)?;
        check_directory(&repo.join(".git"))?;
        if repo.join(".git/objects/info/alternates").exists() {
            return Err(ProviderError::Scope);
        }
        for directory in [profile.directory(), "intervals"] {
            create_private_directory(&state.join(directory))?;
        }
        let runtime = state.join(profile.directory());
        let owner = Arc::new(runtime_lock(&runtime.join("forgecrade.lock"))?);
        let journal = Journal::open(state)?;
        bind_profile(&runtime, profile)?;
        let worktrees_root = runtime.join("worktrees");
        create_private_directory(&worktrees_root)?;
        let worktrees = worktrees_root.join("repo");
        create_private_directory(&worktrees)?;
        let socket = Arc::new(
            tempfile::Builder::new()
                .prefix("forgecrade-t3-")
                .tempdir_in("/tmp")
                .map_err(|_| ProviderError::Storage)?,
        );

        let control = socket.path().join("control");
        create_private_directory(&control)?;

        Ok(Self {
            repo,
            owner,
            socket,
            worktrees,
            journal,
        })
    }
}

async fn prepare_async<T: Send + 'static>(
    cancel: &CancellationToken,
    prepare: impl FnOnce() -> Result<T, ProviderError> + Send + 'static,
) -> Result<T, ProviderError> {
    // Preparation cannot dispatch. A cancelled blocking job drops its private resources on return.
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(ProviderError::Cancelled),
        result = tokio::task::spawn_blocking(prepare) => result.map_err(|_| ProviderError::Storage)?,
    }
}

async fn stage_inputs(
    bundle: &Path,
    sidecar: &Path,
    cancel: &CancellationToken,
) -> Result<PreparedFiles, ProviderError> {
    PreparedFiles::stage(bundle.to_owned(), sidecar.to_owned(), cancel)
        .await
        .map_err(|error| match error {
            BundleError::Capacity => ProviderError::Storage,
            BundleError::Contended => ProviderError::StagingBusy,
            BundleError::Cancelled => ProviderError::Cancelled,
            BundleError::Digest => ProviderError::Protocol,
            BundleError::Unavailable | BundleError::Sidecar => ProviderError::Unavailable,
        })
}

fn bind_profile(runtime: &Path, profile: FixtureProfile) -> Result<(), ProviderError> {
    use std::io::{Read, Write};
    let path = runtime.join("forgecrade.profile");
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() && meta.nlink() == 1 => {
            let mut observed = Vec::new();
            File::open(path)
                .and_then(|file| file.take(16).read_to_end(&mut observed))
                .map_err(|_| ProviderError::Storage)?;
            if observed != profile.name().as_bytes() {
                return Err(ProviderError::Conflict);
            }
        }
        Ok(_) => return Err(ProviderError::Scope),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if profile != FixtureProfile::Invoice && runtime.join("userdata").exists() {
                return Err(ProviderError::Conflict);
            }
            let mut file =
                tempfile::NamedTempFile::new_in(runtime).map_err(|_| ProviderError::Storage)?;
            file.write_all(profile.name().as_bytes())
                .map_err(|_| ProviderError::Storage)?;
            file.as_file()
                .sync_all()
                .map_err(|_| ProviderError::Storage)?;
            file.persist_noclobber(path)
                .map_err(|_| ProviderError::Storage)?;
            File::open(runtime)
                .and_then(|parent| parent.sync_all())
                .map_err(|_| ProviderError::Storage)?;
        }
        Err(_) => return Err(ProviderError::Storage),
    }
    Ok(())
}

// Shared by the broker and supervisor until both have joined their children.
// A concurrent fork can retain an extra descriptor until exec. Explicitly
// release the lock when the last runtime owner leaves, even in that interval.
pub(crate) struct RuntimeLock(File);

impl RuntimeLock {
    /// An uncertain reap permanently fences this state pending operator inspection.
    /// If persistence itself fails, retain ownership for this process lifetime.
    pub(crate) fn quarantine(self: Arc<Self>) {
        if self.0.set_len(1).and_then(|()| self.0.sync_all()).is_err() {
            std::mem::forget(self);
        }
    }
}

impl Drop for RuntimeLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

pub(crate) fn runtime_lock(path: &Path) -> Result<RuntimeLock, ProviderError> {
    let mut existing = OpenOptions::new();
    existing.read(true).write(true);
    let lock = match OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(path)
    {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let metadata = fs::symlink_metadata(path).map_err(|_| ProviderError::Storage)?;
            if !metadata.is_file() || metadata.nlink() != 1 {
                return Err(ProviderError::Scope);
            }
            let file = existing.open(path).map_err(|_| ProviderError::Storage)?;
            let opened = file.metadata().map_err(|_| ProviderError::Storage)?;
            if opened.ino() != metadata.ino() || opened.dev() != metadata.dev() {
                return Err(ProviderError::Scope);
            }
            file
        }
        Err(_) => return Err(ProviderError::Storage),
    };
    lock.try_lock().map_err(|_| ProviderError::Conflict)?;
    if lock.metadata().map_err(|_| ProviderError::Storage)?.len() != 0 {
        return Err(ProviderError::Conflict);
    }
    Ok(RuntimeLock(lock))
}

// The supervisor keeps the state lock through reaping even if its async
// caller drops the session or is cancelled during startup or shutdown.
struct RuntimeProcess {
    stop: Option<std::sync::mpsc::Sender<()>>,
    reaped: oneshot::Receiver<Result<(), ProviderError>>,
    finished: bool,
}

impl RuntimeProcess {
    fn spawn(
        mut command: std::process::Command,
        lock: Arc<RuntimeLock>,
        socket: Arc<tempfile::TempDir>,
        prepared: Arc<tempfile::TempDir>,
    ) -> Result<Self, ProviderError> {
        let (stop, requested) = std::sync::mpsc::channel();
        let (done, reaped) = oneshot::channel();
        std::thread::Builder::new()
            .name("forgecrade-t3-supervisor".into())
            .spawn(move || {
                let _bundle_lifetime = prepared;
                let result = supervise(
                    &mut command,
                    &socket.path().join("control/t3.sock"),
                    requested,
                );
                if matches!(result, Err(ProviderError::Transport)) {
                    lock.quarantine();
                } else {
                    drop(lock);
                }
                let _ = done.send(result);
            })
            .map_err(|_| ProviderError::Unavailable)?;
        Ok(Self {
            stop: Some(stop),
            reaped,
            finished: false,
        })
    }

    fn check_alive(&mut self) -> Result<(), ProviderError> {
        match self.reaped.try_recv() {
            Err(oneshot::error::TryRecvError::Empty) => Ok(()),
            Ok(result) => {
                self.finished = true;
                result.and(Err(ProviderError::Unavailable))
            }
            Err(oneshot::error::TryRecvError::Closed) => Err(ProviderError::Transport),
        }
    }

    async fn stop_and_reap(&mut self) -> Result<(), ProviderError> {
        self.stop.take();
        if self.finished {
            return Ok(());
        }
        (&mut self.reaped)
            .await
            .map_err(|_| ProviderError::Transport)?
    }
}

fn supervise(
    command: &mut std::process::Command,
    socket: &Path,
    requested: std::sync::mpsc::Receiver<()>,
) -> Result<(), ProviderError> {
    use std::{io::Write, sync::mpsc::RecvTimeoutError};
    let mut child = command.spawn().map_err(|_| ProviderError::Unavailable)?;
    let pause = Duration::from_millis(50);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    Ok(())
                } else {
                    Err(ProviderError::Unavailable)
                };
            }
            Ok(None) => {}
            Err(_) => break,
        }
        match requested.recv_timeout(pause) {
            Err(RecvTimeoutError::Timeout) => continue,
            Ok(()) | Err(RecvTimeoutError::Disconnected) => {
                if let Ok(mut connection) = BlockingUnixStream::connect(socket) {
                    let _ = connection.set_write_timeout(Some(pause));
                    let _ = connection.write_all(br#"{"op":"shutdown"}"#);
                    let _ = connection.shutdown(std::net::Shutdown::Write);
                    for _ in 0..30 {
                        if child.try_wait().is_ok_and(|status| status.is_some()) {
                            return Ok(());
                        }
                        std::thread::sleep(pause);
                    }
                }
                break;
            }
        }
    }
    let _ = child.kill();
    child.wait().map_err(|_| ProviderError::Transport)?;
    Ok(())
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
            ProviderCommand::LabsHelp(command) => Control::LabsHelp {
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
            ProviderCommand::StartM2 { input, lease } => {
                lease.check()?;
                Control::StartM2 {
                    input: input.clone(),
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
            let socket = self.socket.path().join("control/t3.sock");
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

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Control {
    Version,
    Shutdown,
    LabsHelp {
        name: String,
    },
    Help {
        name: String,
    },
    List,
    Show {
        id: String,
    },
    StartM2 {
        input: M2Input,
        lease: DispatchLease,
    },
    Start {
        intent: TurnIntent,
        message: String,
        lease: DispatchLease,
    },
}

impl Control {
    fn args(
        &self,
        root: &Path,
        journal: &Journal,
        profile: FixtureProfile,
    ) -> Result<Vec<OsString>, ProviderError> {
        let base = root.join(profile.directory());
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
            Self::LabsHelp { name } if crate::labs::LabsCli::from_name(name).is_some() => {
                args.extend(["workflow", name.as_str(), "--help"].map(OsString::from));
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
            Self::StartM2 { input, lease } => {
                lease.check()?;
                journal.send_m2(input)?;
                lease.check()?;
                args = common("start");
                args.extend([
                    OsString::from("--title"),
                    input.title().into(),
                    "--provider".into(),
                    "codex".into(),
                    "--model".into(),
                    crate::m2::MODEL.into(),
                    "--worktree".into(),
                    input.sha().into(),
                    "--branch".into(),
                    crate::m2::BRANCH.into(),
                    "--".into(),
                    project.into_os_string(),
                    crate::m2::MESSAGE.into(),
                ]);
            }
            Self::Start {
                intent,
                message,
                lease,
            } if !message.is_empty() && message.len() <= 32_000 && !message.starts_with('-') => {
                journal.verify_dispatch(intent)?;
                if let Some(request) = journal.granted(intent)?
                    && (request.lease() != *lease
                        || serde_json::from_str::<crate::RoleRequest>(message)
                            .ok()
                            .as_ref()
                            != Some(&request))
                {
                    return Err(ProviderError::Conflict);
                }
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

fn private_namespace() -> Result<(), ProviderError> {
    let devices =
        std::fs::read_to_string("/proc/net/dev").map_err(|_| ProviderError::Unavailable)?;
    let interfaces: Vec<_> = devices
        .lines()
        .filter_map(|line| line.split_once(':').map(|(name, _)| name.trim()))
        .collect();
    if interfaces != ["lo"] || std::env::var_os("HOME").as_deref() != Some(OsStr::new("/tmp")) {
        return Err(ProviderError::Unavailable);
    }
    Ok(())
}

fn sandbox_root() -> Result<PathBuf, ProviderError> {
    private_namespace()?;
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
    if !bundle_mounted_readonly
        || !Path::new("/runtime/codex").is_file()
        || !Path::new("/broker/codex.sock").exists()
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
    shutdown: CancellationToken,
    profile: FixtureProfile,
) -> Result<(), ProviderError> {
    let request = tokio::time::timeout(
        Duration::from_secs(2),
        read_bounded(&mut stream, CONTROL_LIMIT),
    )
    .await
    .map_err(|_| ProviderError::Expired)??;
    let request: Control = decode(&request)?;
    if matches!(request, Control::Shutdown) {
        shutdown.cancel();
        return Ok(());
    }
    if matches!(
        (&request, profile),
        (
            Control::StartM2 { .. },
            FixtureProfile::Invoice | FixtureProfile::Tax
        ) | (Control::Start { .. }, FixtureProfile::M2)
    ) {
        return Err(ProviderError::Scope);
    }
    if profile == FixtureProfile::Tax
        && matches!(&request,Control::Start{intent,..} if !matches!(intent.role(),"tax-1"|"tax-2"))
    {
        return Err(ProviderError::Scope);
    }
    let args = request.args(&root, &journal, profile)?;
    let output = collect(Command::new(T3).args(args), CLI_DEADLINE).await?;
    stream
        .write_all(&output)
        .await
        .map_err(|_| ProviderError::Transport)
}

async fn server_ready() -> bool {
    tokio::time::timeout(Duration::from_secs(1), async {
        let mut connection = tokio::net::TcpStream::connect("127.0.0.1:38241").await?;
        connection
            .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1:38241\r\nConnection: close\r\n\r\n")
            .await?;
        let mut status = [0; 12];
        connection.read_exact(&mut status).await?;
        Ok::<_, io::Error>(status == *b"HTTP/1.1 200")
    })
    .await
    .is_ok_and(|ready| ready.unwrap_or(false))
}

async fn serve(root: PathBuf, profile: FixtureProfile) -> Result<(), ProviderError> {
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
    let mut server = Command::new(T3);
    if profile == FixtureProfile::M2 {
        server.arg("serve");
    }
    server
        .args([
            "--mode=desktop",
            "--host=127.0.0.1",
            "--port=38241",
            "--no-browser",
            "--base-dir",
        ])
        .arg(root.join(profile.directory()))
        .current_dir(root.join("repo"))
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if profile != FixtureProfile::M2 {
        server.arg("--auto-bootstrap-project-from-cwd");
    }
    let mut server = server.spawn().map_err(|_| ProviderError::Unavailable)?;

    let mut ready = false;
    for _ in 0..100 {
        if server
            .try_wait()
            .map_err(|_| ProviderError::Transport)?
            .is_some()
        {
            return Err(ProviderError::Unavailable);
        }
        if server_ready().await {
            if profile == FixtureProfile::M2 {
                let base = root.join("t3-runtime");
                if journal.reserve_m2_project()? {
                    collect(
                        Command::new(T3)
                            .args(["project", "add", "--base-dir"])
                            .arg(&base)
                            .args(["--title", "forgecrade synthetic M2"])
                            .arg(&repo),
                        Duration::from_secs(5),
                    )
                    .await?;
                }
            }
            let args = Control::List.args(&root, &journal, profile)?;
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
    let shutdown = CancellationToken::new();
    loop {
        tokio::select! {
            () = shutdown.cancelled() => {
                clients.shutdown().await;
                server.kill().await.map_err(|_| ProviderError::Transport)?;
                return Ok(());
            }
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
                    let shutdown = shutdown.clone();
                    clients.spawn(async move {
                        let _permit = permit;
                        let _ = client(stream, root, journal, shutdown, profile).await;
                    });
                }
            }
        }
    }
}

/// Internal entry point for the packaged offline sidecar.
#[doc(hidden)]
pub async fn offline_sidecar(args: Vec<OsString>, executable: &Path) -> Result<(), ProviderError> {
    fixture_sidecar(args, executable, None).await
}

/// Entry point for the two non-packaged limit fixtures. The installed
/// sidecar accepts no error setting from the environment, command or project.
#[doc(hidden)]
pub async fn fixture_sidecar(
    args: Vec<OsString>,
    executable: &Path,
    limit: Option<crate::StopCode>,
) -> Result<(), ProviderError> {
    if let [server, stdio, role, sha] = args.as_slice()
        && server == "app-server"
        && stdio == "--stdio"
    {
        private_namespace()?;
        let role = role.to_str().ok_or(ProviderError::Scope)?;
        let sha = sha
            .to_str()
            .filter(|s| crate::types::sha_valid(s))
            .ok_or(ProviderError::Scope)?;
        crate::broker::request_relay(tokio::io::stdin(), tokio::io::stdout()).await?;
        return super::fixture::planner_server(limit, role, sha).await;
    }
    if args == [OsString::from("peer")] {
        private_namespace()?;
        if Path::new("/broker").exists()
            || Path::new("/opt/t3").exists()
            || Path::new("/control").exists()
        {
            return Err(ProviderError::Scope);
        }
        let root = PathBuf::from(
            std::env::var_os("FORGECRADE_OFFLINE_ROOT").ok_or(ProviderError::Unavailable)?,
        );
        check_directory(&root)?;
        crate::broker::request_relay(tokio::io::stdin(), tokio::io::stdout()).await?;
        return super::fixture::run(root).await;
    }
    let root = sandbox_root()?;
    if executable.file_name() == Some(OsStr::new("codex")) {
        return super::fixture::entry(&args).await;
    }
    match args.as_slice() {
        [one, two] if one == "serve" && two == "invoice" => {
            serve(root, FixtureProfile::Invoice).await
        }
        [one, two] if one == "serve" && two == "invoice-tax" => {
            serve(root, FixtureProfile::Tax).await
        }
        [one, two] if one == "serve" && two == "m2" => serve(root, FixtureProfile::M2).await,
        _ => Err(ProviderError::Scope),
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

#[cfg(test)]
mod lock_tests {
    #[test]
    fn unavailable_journal_prevents_spawn_and_releases_owner() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().canonicalize().unwrap();
        std::fs::create_dir_all(state.join("repo/.git")).unwrap();
        std::fs::write(state.join("t3-receipts"), b"unavailable").unwrap();
        assert!(PreparedState::open(&state, FixtureProfile::M2).is_err());
        assert!(!state.join("t3-runtime/forgecrade.profile").exists());
        let _owner = runtime_lock(&state.join("t3-runtime/forgecrade.lock")).unwrap();
    }

    #[tokio::test]
    async fn cancellation_and_timer_remain_live_during_blocking_preparation() {
        let cancel = CancellationToken::new();
        let (release, blocked) = std::sync::mpsc::channel();
        let (ready, started) = oneshot::channel();
        let pending = prepare_async(&cancel, move || {
            ready.send(()).unwrap();
            blocked
                .recv_timeout(Duration::from_secs(3))
                .map_err(|_| ProviderError::Storage)
        });
        let stop = async {
            started.await.unwrap();
            tokio::time::sleep(Duration::from_millis(5)).await;
            cancel.cancel();
        };
        let (result, ()) = tokio::join!(pending, stop);
        assert!(matches!(result, Err(ProviderError::Cancelled)));
        release.send(()).unwrap();
    }

    use super::*;
    #[test]
    fn unconfirmed_reap_fences_runtime_after_last_handle_is_dropped() {
        let area = tempfile::tempdir().unwrap();
        let path = area.path().join("runtime.lock");
        let supervisor = Arc::new(runtime_lock(&path).unwrap());
        let provider = supervisor.clone();
        supervisor.quarantine();
        drop(provider);
        assert!(matches!(runtime_lock(&path), Err(ProviderError::Conflict)));
    }

    #[test]
    fn only_last_owner_releases_lock_even_with_a_duplicate_descriptor() {
        let area = tempfile::tempdir().unwrap();
        let path = area.path().join("runtime.lock");
        let supervisor = Arc::new(runtime_lock(&path).unwrap());
        let broker = Arc::clone(&supervisor);
        let duplicate = supervisor.0.try_clone().unwrap();
        drop(supervisor);
        assert!(matches!(runtime_lock(&path), Err(ProviderError::Conflict)));
        drop(broker);
        let _next_owner = runtime_lock(&path).unwrap();
        drop(duplicate);
    }
}
