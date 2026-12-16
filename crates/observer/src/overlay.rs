//! Reconstruct one public T3 observation inside a disposable Linux namespace.

use crate::{
    OverlayRuntime, Reason,
    linux::verify_checkout,
    snapshot::{Stamp, canonical, plain},
};
use forgecrade_git::Repository;
use forgecrade_t3::{
    Observation, ProviderCommand, ProviderError, QUALIFIED_T3_VERSION, StopCode, T3Adapter,
    T3Transport, TurnIntent, TurnReceipt,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, Read},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};
use tempfile::TempDir;
use tokio::{io::AsyncReadExt, process::Command};
use tokio_util::sync::CancellationToken;

const T3: &str = "/opt/t3/t3";
const HELPER: &str = "/runtime/forgecrade-observer";
const HOME: &str = "/tmp/forgecrade-observer-home";
const PORT: u16 = 38241;
const MAX_OUTPUT: u64 = 256_000;
const MAX_FILES: usize = 4096;
const MAX_DATA: u64 = 128 * 1024 * 1024;
const MAX_BUNDLE: u64 = 384 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Entry {
    Directory(PathBuf, Stamp),
    File(PathBuf, Stamp, bool),
}

#[derive(Clone, Copy)]
enum CopyContents {
    Archive,
    Bundle,
}

impl CopyContents {
    const fn max_bytes(self) -> u64 {
        match self {
            Self::Archive => MAX_DATA,
            Self::Bundle => MAX_BUNDLE,
        }
    }

    fn includes(self, relative: &Path) -> bool {
        matches!(self, Self::Archive) || bundle_path(relative)
    }
}

// Keep only the files needed by the server, as the T3 offline stage does.
fn bundle_path(relative: &Path) -> bool {
    [
        "t3",
        "lib/libatomic.so.1",
        "client/index.html",
        "resource-monitor/linux-x64/t3-resource-monitor",
    ]
    .iter()
    .map(Path::new)
    .any(|fixed| fixed.starts_with(relative))
        || relative.starts_with("node_modules")
}

fn tree(
    root: &Path,
    contents: CopyContents,
    until: Instant,
    cancel: &CancellationToken,
) -> io::Result<Vec<Entry>> {
    fn walk(
        source: (&Path, CopyContents),
        relative: &Path,
        remaining: &mut u64,
        entries: &mut Vec<Entry>,
        until: Instant,
        cancel: &CancellationToken,
    ) -> io::Result<()> {
        if entries.len() >= MAX_FILES
            || relative.components().count() > 16
            || cancel.is_cancelled()
            || Instant::now() >= until
        {
            return Err(io::Error::other("observer input exceeds its limits"));
        }
        let (root, contents) = source;
        let path = root.join(relative);
        let info = fs::symlink_metadata(&path)?;
        if info.is_dir() {
            canonical(&path)?;
            entries.push(Entry::Directory(relative.to_owned(), Stamp::new(&info)));
            // Keep enumeration bounded before further descent.
            let mut names = fs::read_dir(&path)?
                .take(MAX_FILES + 1)
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect::<io::Result<Vec<_>>>()?;
            if names.len() > MAX_FILES {
                return Err(io::Error::other(
                    "observer input has too many directory entries",
                ));
            }
            names.sort();
            for name in names {
                let child = relative.join(name);
                if !contents.includes(&child) {
                    continue;
                }
                walk(source, &child, remaining, entries, until, cancel)?;
            }
        } else if info.is_file() && info.nlink() == 1 {
            *remaining = remaining
                .checked_sub(info.len())
                .ok_or_else(|| io::Error::other("observer input exceeds its size limit"))?;
            entries.push(Entry::File(
                relative.to_owned(),
                Stamp::new(&info),
                info.mode() & 0o111 != 0,
            ));
        } else {
            return Err(io::Error::other(
                "observer input contains a link or special file",
            ));
        }
        Ok(())
    }
    let mut entries = Vec::new();
    let mut remaining = contents.max_bytes();
    walk(
        (root, contents),
        Path::new(""),
        &mut remaining,
        &mut entries,
        until,
        cancel,
    )?;
    Ok(entries)
}

struct CopyProof {
    source: PathBuf,
    copy: PathBuf,
    entries: Vec<Entry>,
    contents: CopyContents,
}

impl CopyProof {
    fn new(
        source: &Path,
        copy: PathBuf,
        contents: CopyContents,
        until: Instant,
        cancel: &CancellationToken,
    ) -> Result<Self, Reason> {
        let copy_all = || -> io::Result<Self> {
            canonical(source)?;
            let entries = tree(source, contents, until, cancel)?;
            for item in &entries {
                if cancel.is_cancelled() || Instant::now() >= until {
                    return Err(io::Error::other("observation expired"));
                }
                match item {
                    Entry::Directory(relative, _) => fs::create_dir(copy.join(relative))?,
                    Entry::File(relative, stamp, executable) => {
                        let file = File::open(source.join(relative))?;
                        stamp.same_open(&file)?;
                        let size = file.metadata()?.len();
                        let mut copied = File::create_new(copy.join(relative))?;
                        if io::copy(&mut (&file).take(size + 1), &mut copied)? != size {
                            return Err(io::Error::other("observer source changed"));
                        }
                        stamp.same_open(&file)?;
                        if *executable {
                            copied.set_permissions(fs::Permissions::from_mode(0o700))?;
                        }
                    }
                }
            }
            Ok(Self {
                source: source.to_owned(),
                copy,
                entries,
                contents,
            })
        };
        let proof =
            copy_all().map_err(|err| reason_now(until, cancel, copy_failure(err.kind())))?;
        proof.verify(until, cancel)?;
        Ok(proof)
    }

    fn verify(&self, until: Instant, cancel: &CancellationToken) -> Result<(), Reason> {
        if tree(&self.source, self.contents, until, cancel).is_ok_and(|after| after == self.entries)
        {
            Ok(())
        } else {
            Err(reason_now(until, cancel, Reason::TurnUnconfirmed))
        }
    }
}

fn copy_failure(kind: io::ErrorKind) -> Reason {
    match kind {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Reason::SnapshotUnavailable,
        io::ErrorKind::WouldBlock => Reason::StateBusy,
        io::ErrorKind::PermissionDenied => Reason::Unavailable,
        _ => Reason::TurnUnconfirmed,
    }
}

fn reason_now(until: Instant, cancel: &CancellationToken, default: Reason) -> Reason {
    if cancel.is_cancelled() || Instant::now() >= until {
        Reason::Timeout
    } else {
        default
    }
}

pub(crate) struct OverlayProof {
    _scratch: TempDir,
    _binary_scratch: TempDir,
    _runtime_lock: Option<File>,
    runtime: CopyProof,
    metadata: CopyProof,
    intervals: CopyProof,
    receipts: CopyProof,
    bundle: CopyProof,
}

impl OverlayProof {
    pub(crate) fn verify(&self, until: Instant, cancel: &CancellationToken) -> Result<(), Reason> {
        for proof in [
            &self.runtime,
            &self.metadata,
            &self.intervals,
            &self.receipts,
            &self.bundle,
        ] {
            proof.verify(until, cancel)?;
        }
        Ok(())
    }
}

fn lock_runtime(root: &Path) -> Result<Option<File>, Reason> {
    let path = root.join("forgecrade.lock");
    let Some(stamp) = plain(&path).map_err(|_| Reason::TurnUnconfirmed)? else {
        return Ok(None);
    };
    let lock = File::open(path).map_err(|_| Reason::StateBusy)?;
    lock.try_lock().map_err(|_| Reason::StateBusy)?;
    stamp
        .same_open(&lock)
        .map_err(|_| Reason::TurnUnconfirmed)?;
    Ok(Some(lock))
}

#[derive(Deserialize, Serialize)]
#[serde(
    tag = "status",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum Reply {
    Completed(TurnReceipt),
    Pending,
    Unconfirmed,
    Unavailable,
    RateLimit,
    Quota,
    Auth,
    Timeout,
    Provider,
}

pub(crate) fn recover(
    config: &OverlayRuntime,
    workflow: &Path,
    intent: &TurnIntent,
    until: Instant,
    cancel: &CancellationToken,
    executor: &tokio::runtime::Handle,
) -> Result<(TurnReceipt, OverlayProof), Reason> {
    let bundle = config.t3_binary.parent().ok_or(Reason::Unavailable)?;
    let helper = &config.helper;
    if config.t3_binary.file_name().and_then(|name| name.to_str()) != Some("t3")
        || config.t3_binary.canonicalize().ok().as_deref() != Some(config.t3_binary.as_path())
        || helper.file_name().and_then(|name| name.to_str()) != Some("forgecrade-observer")
        || helper.canonicalize().ok().as_deref() != Some(helper.as_path())
        || !helper.is_file()
        || workflow.starts_with(bundle)
        || bundle.starts_with(workflow)
        || Path::new(HELPER).starts_with(workflow)
        || Path::new(T3).starts_with(workflow)
    {
        return Err(Reason::Unavailable);
    }
    let area = workflow.join(intent.run().to_string());
    let runtime = area.join("t3-runtime");
    let repo = workflow.join("repo");
    let metadata = repo.join(".git");
    let intervals = area.join("intervals");
    let receipts = workflow.join("t3-receipts");
    let temp = std::env::temp_dir()
        .canonicalize()
        .map_err(|_| Reason::Unavailable)?;
    if temp.starts_with(workflow) || temp.starts_with(bundle) {
        return Err(Reason::Unavailable);
    }
    let runtime_lock = lock_runtime(&runtime)?;
    let scratch = tempfile::Builder::new()
        .prefix("forgecrade-query-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(temp)
        .map_err(|error| match error.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => {
                Reason::SnapshotUnavailable
            }
            _ => Reason::Unavailable,
        })?;
    let dir = scratch.path();
    // Only the public runtime is copied to disk. The historical journal,
    // intervals and project objects stay in the private observation scratch.
    let binary_scratch = tempfile::Builder::new()
        .prefix("forgecrade-query-bin-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in("/var/tmp")
        .map_err(|e| copy_failure(e.kind()))?;
    if binary_scratch.path().starts_with(workflow) || binary_scratch.path().starts_with(bundle) {
        return Err(Reason::Unavailable);
    }
    let proof = OverlayProof {
        runtime: CopyProof::new(
            &runtime,
            dir.join("runtime"),
            CopyContents::Archive,
            until,
            cancel,
        )?,
        metadata: CopyProof::new(
            &metadata,
            dir.join("git"),
            CopyContents::Archive,
            until,
            cancel,
        )?,
        intervals: CopyProof::new(
            &intervals,
            dir.join("intervals"),
            CopyContents::Archive,
            until,
            cancel,
        )?,
        receipts: CopyProof::new(
            &receipts,
            dir.join("receipts"),
            CopyContents::Archive,
            until,
            cancel,
        )?,
        bundle: CopyProof::new(
            bundle,
            binary_scratch.path().join("bundle"),
            CopyContents::Bundle,
            until,
            cancel,
        )?,
        _scratch: scratch,
        _binary_scratch: binary_scratch,
        _runtime_lock: runtime_lock,
    };
    proof.verify(until, cancel)?;
    let mut command = Command::new("/usr/bin/bwrap");
    command.env_clear().args([
        "--unshare-all",
        "--unshare-user",
        "--disable-userns",
        "--assert-userns-disabled",
        "--die-with-parent",
        "--new-session",
        "--clearenv",
        "--setenv",
        "HOME",
        HOME,
        "--setenv",
        "NODE_OPTIONS",
        "--max-old-space-size=384",
        "--setenv",
        "LANG",
        "C.UTF-8",
        "--setenv",
        "PATH",
        "/usr/bin:/bin",
        "--setenv",
        "GIT_CONFIG_NOSYSTEM",
        "1",
        "--setenv",
        "GIT_CONFIG_GLOBAL",
        "/dev/null",
        "--setenv",
        "GIT_TERMINAL_PROMPT",
        "0",
        // Expose only the system tools needed for observation. In
        // particular, a host-wide Codex install does not appear on PATH.
        "--ro-bind",
        "/usr/bin/git",
        "/usr/bin/git",
        "--ro-bind",
        "/usr/bin/prlimit",
        "/usr/bin/prlimit",
        "--ro-bind",
        "/usr/lib",
        "/usr/lib",
        "--ro-bind-try",
        "/usr/lib64",
        "/usr/lib64",
        "--ro-bind-try",
        "/usr/share/zoneinfo",
        "/usr/share/zoneinfo",
        "--symlink",
        "usr/bin",
        "/bin",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib64",
        "/lib64",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--size",
        "67108864",
        "--tmpfs",
        "/tmp",
        "--dir",
        HOME,
    ]);
    command
        .arg("--ro-bind")
        .arg(&proof.bundle.copy)
        .arg("/opt/t3");
    command.arg("--ro-bind").arg(helper).arg(HELPER);
    command
        .arg("--ro-bind")
        .arg(&proof.metadata.copy)
        .arg(&metadata);
    command
        .arg("--ro-bind")
        .arg(&proof.intervals.copy)
        .arg(workflow.join("intervals"));
    command
        .arg("--ro-bind")
        .arg(&proof.receipts.copy)
        .arg(&receipts);
    command
        .arg("--overlay-src")
        .arg(&proof.runtime.copy)
        .arg("--tmp-overlay")
        .arg(&runtime);
    command
        .arg("--ro-bind")
        .arg(proof.runtime.copy.join("worktrees"))
        .arg(runtime.join("worktrees"));
    command
        .args(["--remount-ro", "/", "--chdir"])
        .arg(&repo)
        .args([
            "--",
            "/usr/bin/prlimit",
            "--cpu=25",
            // T3 reserves separate V8 virtual address cages for worker isolates.
            "--as=17179869184",
            "--nproc=512",
            "--",
            HELPER,
            "--internal-overlay-read",
        ])
        .arg(workflow)
        .arg(intent.key())
        .arg(intent.sha());
    let budget = until
        .saturating_duration_since(Instant::now())
        .min(Duration::from_secs(35));
    let bytes = executor
        .block_on(collect(command, budget, cancel))
        .map_err(|error| map_provider(&error))?;
    proof.verify(until, cancel)?;
    let result: Reply = serde_json::from_slice(&bytes).map_err(|_| Reason::TurnUnconfirmed)?;
    match result {
        Reply::Completed(receipt) => Ok((receipt, proof)),
        Reply::Pending => Err(Reason::TurnPending),
        Reply::Unconfirmed => Err(Reason::TurnUnconfirmed),
        Reply::Unavailable => Err(Reason::Unavailable),
        Reply::RateLimit => Err(Reason::RateLimit),
        Reply::Quota => Err(Reason::Quota),
        Reply::Auth => Err(Reason::Auth),
        Reply::Timeout => Err(Reason::Timeout),
        Reply::Provider => Err(Reason::Provider),
    }
}

fn map_provider(error: &ProviderError) -> Reason {
    match error {
        ProviderError::Cancelled
        | ProviderError::Expired
        | ProviderError::Stopped(StopCode::Timeout) => Reason::Timeout,
        ProviderError::Stopped(StopCode::RateLimit) => Reason::RateLimit,
        ProviderError::Stopped(StopCode::Quota) => Reason::Quota,
        ProviderError::Stopped(StopCode::Auth) => Reason::Auth,
        ProviderError::Stopped(StopCode::Provider) => Reason::Provider,
        ProviderError::Unavailable => Reason::Unavailable,
        _ => Reason::TurnUnconfirmed,
    }
}

async fn collect(
    mut command: Command,
    budget: Duration,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, ProviderError> {
    if budget.is_zero() || cancel.is_cancelled() {
        return Err(ProviderError::Expired);
    }
    let mut child = command
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| ProviderError::Unavailable)?;
    let output = child.stdout.take().ok_or(ProviderError::Transport)?;
    let read = async {
        let mut bytes = vec![];
        output
            .take(MAX_OUTPUT + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| ProviderError::Transport)?;
        if bytes.len() as u64 > MAX_OUTPUT
            || !child
                .wait()
                .await
                .map_err(|_| ProviderError::Transport)?
                .success()
        {
            return Err(ProviderError::Transport);
        }
        Ok(bytes)
    };
    let result = tokio::select! {
        biased;
        () = cancel.cancelled() => Err(ProviderError::Cancelled),
        result = tokio::time::timeout(budget, read) => result.map_err(|_| ProviderError::Expired).and_then(|finished| finished),
    };
    if result.is_err() {
        let _ = child.kill().await;
    }
    result
}

struct InspectTransport {
    project: PathBuf,
    runtime: PathBuf,
}

impl T3Transport for InspectTransport {
    async fn execute(
        &self,
        command: ProviderCommand<'_>,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, ProviderError> {
        let mut child = Command::new(T3);
        child.current_dir(&self.project);
        match command {
            ProviderCommand::Version => {
                child.arg("--version");
            }
            ProviderCommand::Help(operation) => {
                child.args(["thread", operation.name(), "--help"]);
            }
            ProviderCommand::List => {
                child
                    .args(["thread", "list", "--project"])
                    .arg(&self.project)
                    .args(["--json", "--base-dir"])
                    .arg(&self.runtime);
            }
            ProviderCommand::Show(id)
                if (1..=100).contains(&id.len())
                    && !id.starts_with('-')
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'%' | b'-')) =>
            {
                child
                    .args([
                        "thread",
                        "show",
                        id,
                        "--messages",
                        "8",
                        "--json",
                        "--base-dir",
                    ])
                    .arg(&self.runtime);
            }
            _ => return Err(ProviderError::Scope),
        }
        collect(child, Duration::from_secs(4), cancel).await
    }
}

fn require_sandbox(workflow: &Path, runtime: &Path) -> Result<(), ProviderError> {
    let net = fs::read_to_string("/proc/net/dev").map_err(|_| ProviderError::Unavailable)?;
    let interfaces: Vec<_> = net
        .lines()
        .filter_map(|line| line.split_once(':'))
        .map(|(name, _)| name.trim())
        .collect();
    let mounts =
        fs::read_to_string("/proc/self/mountinfo").map_err(|_| ProviderError::Unavailable)?;
    let readonly = |path: &str| {
        mounts.lines().any(|line| {
            let mut fields = line.split_ascii_whitespace();
            fields.nth(4) == Some(path)
                && fields
                    .next()
                    .is_some_and(|options| options.split(',').any(|flag| flag == "ro"))
        })
    };
    let runtime_mount = |path: &Path| {
        // Mountinfo encodes literal space, newline, tab and backslash.
        path.to_str().map(|name| {
            name.replace('\\', "\\134")
                .replace(' ', "\\040")
                .replace('\t', "\\011")
                .replace('\n', "\\012")
        })
    };
    if interfaces != ["lo"]
        || !readonly("/opt/t3")
        || !readonly("/")
        || !readonly(HELPER)
        || std::env::var("HOME").ok().as_deref() != Some(HOME)
        || ["/broker", "/control", "/egress"]
            .into_iter()
            .any(|path| Path::new(path).exists())
        || runtime_mount(&runtime.join("worktrees")).is_none_or(|name| !readonly(&name))
        || runtime_mount(&workflow.join("repo/.git")).is_none_or(|name| !readonly(&name))
        || runtime_mount(&workflow.join("t3-receipts")).is_none_or(|name| !readonly(&name))
        || runtime_mount(&workflow.join("intervals")).is_none_or(|name| !readonly(&name))
        || runtime_mount(runtime).is_none_or(|path| {
            !mounts.lines().any(|line| {
                line.split_ascii_whitespace().nth(4) == Some(&path) && line.contains(" - overlay ")
            })
        })
    {
        return Err(ProviderError::Unavailable);
    }
    Ok(())
}

async fn read_in_sandbox(
    workflow: PathBuf,
    intent: TurnIntent,
) -> Result<Observation, ProviderError> {
    let runtime = workflow.join(intent.run().to_string()).join("t3-runtime");
    require_sandbox(&workflow, &runtime)?;
    let project = workflow.join("repo");
    let worktrees = runtime.join("worktrees/repo");
    let repository = Repository::inspect(&project).map_err(|_| ProviderError::Scope)?;
    repository
        .require_local()
        .map_err(|_| ProviderError::Scope)?;
    let transport = InspectTransport { project, runtime };
    let cancel = CancellationToken::new();
    let version = transport.execute(ProviderCommand::Version, &cancel).await?;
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
        .arg(&transport.runtime)
        .current_dir(&transport.project)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| ProviderError::Unavailable)?;
    let result = async {
        let listen = ("127.0.0.1", PORT);
        let until = tokio::time::Instant::now() + Duration::from_secs(12);
        loop {
            if server
                .try_wait()
                .map_err(|_| ProviderError::Transport)?
                .is_some()
            {
                return Err(ProviderError::Unavailable);
            }
            if tokio::time::timeout(
                Duration::from_millis(100),
                tokio::net::TcpStream::connect(listen),
            )
            .await
            .is_ok_and(|result| result.is_ok())
                && transport
                    .execute(ProviderCommand::List, &cancel)
                    .await
                    .is_ok()
            {
                break;
            }
            if tokio::time::Instant::now() >= until {
                return Err(ProviderError::Expired);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let saved_intent = intent.clone();
        let verifier_root = workflow.clone();
        let adapter = T3Adapter::new(transport, &workflow, worktrees, move |proof| {
            let name = proof
                .path
                .file_name()
                .and_then(|part| part.to_str())
                .ok_or(ProviderError::Scope)?;
            verify_checkout(&verifier_root, &repository, &saved_intent, name)
                .map_err(|_| ProviderError::Scope)?;
            Ok(())
        })?;
        adapter.inspect_snapshot(&intent, &cancel).await
    }
    .await;
    let _ = server.kill().await;
    result
}

/// Subprocess entry point of the observer executable. The environment and
/// required read-only mounts are independently checked before loading T3.
#[doc(hidden)]
pub async fn overlay_entry(workflow: PathBuf, key: &str, sha: &str) -> Option<String> {
    use forgecrade_t3::DispatchVersion;
    let intent = TurnIntent::new(key, sha, DispatchVersion::Scoped).ok()?;
    if !matches!(intent.role(), "module" | "examples") || canonical(&workflow).is_err() {
        return None;
    }
    let result = match read_in_sandbox(workflow, intent).await {
        Ok(Observation::Completed(receipt)) => Reply::Completed(receipt),
        Ok(Observation::Pending) => Reply::Pending,
        Ok(_) => Reply::Unconfirmed,
        Err(error) => match map_provider(&error) {
            Reason::Unavailable => Reply::Unavailable,
            Reason::RateLimit => Reply::RateLimit,
            Reason::Quota => Reply::Quota,
            Reason::Auth => Reply::Auth,
            Reason::Timeout => Reply::Timeout,
            Reason::Provider => Reply::Provider,
            _ => Reply::Unconfirmed,
        },
    };
    serde_json::to_string(&result).ok()
}

#[test]
fn copy_limits_are_not_provider_evidence_failures() {
    use io::ErrorKind as K;
    for kind in [K::QuotaExceeded, K::StorageFull] {
        assert_eq!(copy_failure(kind), Reason::SnapshotUnavailable);
    }
    assert_eq!(copy_failure(K::WouldBlock), Reason::StateBusy);
    assert_eq!(copy_failure(K::InvalidData), Reason::TurnUnconfirmed);
}
