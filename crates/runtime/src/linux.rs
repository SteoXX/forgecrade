//! Linux backend for Bubblewrap, the PID namespace reaper and the Node limiter.

use crate::checks::{CheckKind, NodeError, NodeProfile, NodeResult};
use crate::process::{self, Output, RunError};
use serde::Deserialize;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

const CHECK_BYTES: usize = 256 * 1024;
const BUILDER_BYTES: &str = "16777216";
const NODE: &str = "/usr/bin/node";

fn make_stage() -> io::Result<TempDir> {
    tempfile::Builder::new()
        .prefix("forgecrade-check-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
}

async fn write_input(stage: &Path, name: &str, data: &[u8]) -> io::Result<()> {
    let mut file = tokio::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o400)
        .open(stage.join(name))
        .await?;
    file.write_all(data).await?;
    // Tokio may acknowledge a buffered write before the blocking operation is
    // finished. Flush before binding the stage into the child.
    file.flush().await
}

fn sandbox(stage: &Path, build: bool, report_status: bool) -> Command {
    sandbox_options(
        stage,
        build,
        report_status,
        crate::TEXT_OWNER.try_with(|_| ()).is_ok(),
    )
}

fn sandbox_options(stage: &Path, build: bool, report_status: bool, keep_lease: bool) -> Command {
    let mut child = Command::new("/usr/bin/bwrap");
    child.current_dir(stage).env_clear();
    if keep_lease {
        // PID 1 keeps the descriptor. Bubblewrap closes it before executing the payload.
        child.args(["--sync-fd", "0"]);
    }
    if report_status {
        child.args(["--json-status-fd", "2"]);
    }
    child
        .args([
            "--die-with-parent",
            "--unshare-all",
            "--unshare-user",
            "--disable-userns",
            "--assert-userns-disabled",
            "--new-session",
            "--clearenv",
            "--ro-bind",
            "/usr",
            "/usr",
            "--symlink",
            "usr/bin",
            "/bin",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib64",
            "/lib64",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--ro-bind",
        ])
        .arg(stage)
        .arg("/check");
    if build {
        child.args(["--size", BUILDER_BYTES, "--tmpfs", "/output"]);
    }
    child.args([
        "--remount-ro",
        "/",
        "--chdir",
        "/check",
        "--",
        "/usr/bin/prlimit",
        "--cpu=4",
        "--as=2147483648",
        "--nproc=1024",
        "--",
    ]);
    child
}

#[derive(Deserialize)]
struct NamespaceStatus {
    #[serde(rename = "child-pid")]
    child_pid: u32,
    #[serde(rename = "mnt-namespace")]
    mount: u64,
    #[serde(rename = "pid-namespace")]
    pid: u64,
    #[serde(rename = "net-namespace")]
    network: u64,
}

#[derive(Deserialize)]
struct FinalStatus {
    #[serde(rename = "exit-code")]
    exit: u8,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SandboxStatus {
    Started(NamespaceStatus),
    Finished(FinalStatus),
}

fn sandbox_exit(output: &Output) -> Result<u8, NodeError> {
    // Bubblewrap reserves this descriptor for its own status. The sandboxed
    // program cannot write to this channel.
    let mut records =
        serde_json::Deserializer::from_slice(&output.stderr).into_iter::<SandboxStatus>();
    let Some(Ok(SandboxStatus::Started(status))) = records.next() else {
        return Err(NodeError::Unavailable);
    };
    if status.child_pid == 0 || status.mount == 0 || status.pid == 0 || status.network == 0 {
        return Err(NodeError::Unavailable);
    }
    let Some(Ok(SandboxStatus::Finished(status))) = records.next() else {
        return Err(NodeError::Interrupted);
    };
    if records.next().is_some() || output.status.code() != Some(i32::from(status.exit)) {
        return Err(NodeError::Interrupted);
    }
    Ok(status.exit)
}

async fn execute(
    child: Command,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<NodeResult, NodeError> {
    let output = match crate::TEXT_OWNER.try_with(|(file, _)| std::sync::Arc::clone(file)) {
        Ok(owner) => process::run_leased(child, &owner, deadline, cancel).await,
        Err(_) => process::run(child, &[], deadline, cancel).await,
    }
    .map_err(|err| match err {
        RunError::Spawn => NodeError::Unavailable,
        RunError::Stopped | RunError::Unreaped => NodeError::Interrupted,
    })?;
    if cancel.is_cancelled() || Instant::now() > deadline {
        return Err(NodeError::Interrupted);
    }
    let exit = sandbox_exit(&output)?;
    Ok(NodeResult {
        exit,
        stdout: output.stdout,
    })
}

async fn prepare_stage(
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<TempDir, NodeError> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(NodeError::Interrupted),
        stage = tokio::time::timeout_at(deadline, tokio::task::spawn_blocking(make_stage)) => {
            stage.map_err(|_| NodeError::Interrupted)?
                .map_err(|_| NodeError::Unavailable)?
                .map_err(|_| NodeError::Unavailable)
        }
    }
}

pub(crate) async fn run_node(
    profile: NodeProfile,
    module: &[u8],
    script: &[u8],
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<NodeResult, NodeError> {
    if module.len() > CHECK_BYTES || script.len() > CHECK_BYTES {
        return Err(NodeError::Unavailable);
    }
    let (module_name, entry_name, test, build) = match profile {
        NodeProfile::Intake(CheckKind::Test) => ("index.mjs", "index.test.mjs", true, false),
        NodeProfile::Intake(CheckKind::Build) => ("index.mjs", "build.mjs", false, true),
        NodeProfile::Text(file) => (file.name(), "index.test.mjs", true, false),
        NodeProfile::MinutesSuite => ("format.mjs", "format.test.mjs", true, false),
        NodeProfile::MinutesOracle => ("format.mjs", "acceptance.mjs", false, false),
    };
    let stage = prepare_stage(deadline, cancel).await?;
    let files = async {
        write_input(stage.path(), module_name, module).await?;
        write_input(stage.path(), entry_name, script).await?;
        tokio::fs::canonicalize(stage.path()).await
    };
    let stage_path = tokio::select! {
        biased;
        () = cancel.cancelled() => return Err(NodeError::Interrupted),
        result = tokio::time::timeout_at(deadline, files) => {
            result.map_err(|_| NodeError::Interrupted)?.map_err(|_| NodeError::Unavailable)?
        }
    };
    // A native --version invocation proves the external executable and dynamic
    // loader are usable inside the exact sandbox. No project code runs here.
    let mut version = sandbox(&stage_path, build, true);
    version.args([NODE, "--version"]);
    let version = execute(version, deadline, cancel).await?;
    if version.exit != 0 || !version.stdout.starts_with(b"v") {
        return Err(NodeError::Unavailable);
    }

    let mut child = sandbox(&stage_path, build, true);
    child.arg(NODE);
    if test {
        child.arg("--test");
    }
    child.arg(entry_name);
    execute(child, deadline, cancel).await
}

fn probe_output(stdout: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(stdout) else {
        return false;
    };
    let Some((mounts, interfaces)) = text.split_once("Inter-|") else {
        return false;
    };
    let readonly = ["/usr", "/check"].into_iter().all(|directory| {
        mounts.lines().any(|line| {
            let fields: Vec<_> = line.split_ascii_whitespace().take(6).collect();
            matches!(fields.as_slice(), [_, _, _, _, mount, options]
                if *mount == directory && options.split(',').any(|flag| flag == "ro"))
        })
    });
    readonly
        && matches!(interfaces.lines().skip(2).collect::<Vec<_>>().as_slice(),
        [loopback] if loopback.trim_start().starts_with("lo:"))
}

pub(crate) async fn probe() -> bool {
    if !tokio::fs::metadata(NODE)
        .await
        .is_ok_and(|info| info.is_file() && info.permissions().mode() & 0o111 != 0)
    {
        return false;
    }
    probe_namespaces().await
}

async fn probe_namespaces() -> bool {
    let deadline = Instant::now() + Duration::from_secs(8);
    let cancel = CancellationToken::new();
    let Ok(stage) = prepare_stage(deadline, &cancel).await else {
        return false;
    };
    let Ok(path) = tokio::fs::canonicalize(stage.path()).await else {
        return false;
    };
    let mut native = sandbox(&path, false, true);
    native.args(["/usr/bin/cat", "/proc/self/mountinfo", "/proc/net/dev"]);
    execute(native, deadline, &cancel)
        .await
        .is_ok_and(|output| output.exit == 0 && probe_output(&output.stdout))
}

// Only operator-selected, digest-pinned bytes are copied into the private
// read-only stage. No directory from the tool installation is mounted.
async fn coda_node(path: &Path) -> Result<(&'static str, String), NodeError> {
    use sha2::{Digest as _, Sha256};
    let selected = std::env::var_os("FORGECRADE_CODA_NODE");
    let pin = std::env::var_os("FORGECRADE_CODA_NODE_SHA256");
    if selected.is_some() != pin.is_some() {
        return Err(NodeError::Unavailable);
    }
    let source = selected
        .as_deref()
        .map_or_else(|| Path::new(NODE), Path::new);
    if !source.is_absolute()
        || tokio::fs::canonicalize(source)
            .await
            .map_err(|_| NodeError::Unavailable)?
            != source
    {
        return Err(NodeError::Unavailable);
    }
    let meta = tokio::fs::symlink_metadata(source)
        .await
        .map_err(|_| NodeError::Unavailable)?;
    if !meta.is_file()
        || meta.permissions().mode() & 0o111 == 0
        || meta.permissions().mode() & 0o022 != 0
        || meta.len() > 192 * 1024 * 1024
    {
        return Err(NodeError::Unavailable);
    }
    let bytes = tokio::fs::read(source)
        .await
        .map_err(|_| NodeError::Unavailable)?;
    let (bytes, hash) = tokio::task::spawn_blocking(move || {
        let hash = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        (bytes, hash)
    })
    .await
    .map_err(|_| NodeError::Unavailable)?;
    if let Some(pin) = pin {
        if pin.to_str() != Some(&hash) || !bytes.starts_with(b"\x7fELF") {
            return Err(NodeError::Unavailable);
        }
        write_input(path, ".coda-node", &bytes)
            .await
            .map_err(|_| NodeError::Unavailable)?;
        tokio::fs::set_permissions(
            path.join(".coda-node"),
            std::fs::Permissions::from_mode(0o500),
        )
        .await
        .map_err(|_| NodeError::Unavailable)?;
        Ok(("/check/.coda-node", hash))
    } else {
        Ok((NODE, hash))
    }
}

pub(crate) async fn coda_identity() -> Option<String> {
    if !probe_namespaces().await {
        return None;
    }
    let deadline = Instant::now() + Duration::from_secs(8);
    let cancel = CancellationToken::new();
    let stage = prepare_stage(deadline, &cancel).await.ok()?;
    let path = tokio::fs::canonicalize(stage.path()).await.ok()?;
    let (node, hash) = coda_node(&path).await.ok()?;
    let mut command = sandbox(&path, false, true);
    command.args([node, "--version"]);
    let result = execute(command, deadline, &cancel).await.ok()?;
    let version = std::str::from_utf8(&result.stdout).ok()?.trim();
    (result.exit == 0 && version.starts_with('v') && version.len() < 64)
        .then(|| format!("{node}/{hash}/{version}"))
}

pub(crate) async fn run_coda(
    files: &[(&str, &[u8])],
    invocation: crate::coda::CodaInvocation<'_>,
    deadline: Instant,
    cancel: &CancellationToken,
    lease: Option<&std::fs::File>,
) -> Result<crate::coda::CodaOutput, crate::coda::CodaError> {
    use crate::coda::{CodaError, CodaInvocation, CodaOutput};

    let stage = prepare_stage(deadline, cancel).await?;
    let staging = async {
        if let (Some(_), CodaInvocation::Cli { stdin, .. }) = (lease, invocation) {
            write_input(stage.path(), ".forgecrade-coda-input", stdin).await?;
        }

        for directory in ["src", "test"] {
            tokio::fs::DirBuilder::new()
                .mode(0o700)
                .create(stage.path().join(directory))
                .await?;
        }
        for (name, bytes) in files {
            write_input(stage.path(), name, bytes).await?;
        }
        tokio::fs::canonicalize(stage.path()).await
    };
    let path = tokio::select! {
        biased;
        () = cancel.cancelled() => return Err(CodaError::Interrupted),
        result = tokio::time::timeout_at(deadline, staging) => {
            result.map_err(|_| CodaError::Interrupted)?.map_err(|_| CodaError::Unavailable)?
        }
    };
    let (node, _) = tokio::select! {
        ()=cancel.cancelled()=>return Err(CodaError::Interrupted),
        result=tokio::time::timeout_at(deadline,coda_node(&path))=>result.map_err(|_|CodaError::Interrupted)??,
    };
    let mut version = sandbox(&path, false, true);
    version.args([node, "--version"]);
    let version = execute(version, deadline, cancel).await?;
    if version.exit != 0 || !version.stdout.starts_with(b"v") {
        return Err(CodaError::Unavailable);
    }
    // Coda checks stderr alongside stdout and the exit code. Keep stderr for
    // the oracle after a separate namespace and loader preflight with the
    // same fixed arguments.
    let mut child = sandbox_options(&path, false, false, lease.is_some());
    let input = match invocation {
        CodaInvocation::Unit => {
            child.args([
                node,
                "--test",
                "--test-reporter=tap",
                "test/select.test.mjs",
                "test/summary.test.mjs",
            ]);
            &[]
        }
        CodaInvocation::CliTests => {
            child.args([node, "--test", "--test-reporter=tap", "test/cli.test.mjs"]);
            &[]
        }
        CodaInvocation::Cli { args, .. } if lease.is_some() => {
            // The sync descriptor occupied stdin through namespace setup. Give Node
            // exactly the staged vector via a fixed redirect. Arguments remain
            // separate positional parameters and never become shell syntax.
            child.args([
                "/usr/bin/sh",
                "-c",
                "exec \"$@\" </check/.forgecrade-coda-input",
                "forgecrade-coda",
                node,
                "cli.mjs",
            ]);
            child.args(args.iter().copied());
            &[]
        }
        CodaInvocation::Cli { args, stdin } => {
            child.args([node, "cli.mjs"]).args(args.iter().copied());
            stdin
        }
    };
    let report = match lease {
        Some(lease) => process::run_leased(child, lease, deadline, cancel).await,
        None => process::run(child, input, deadline, cancel).await,
    }
    .map_err(|err| match err {
        RunError::Spawn => CodaError::Unavailable,
        RunError::Stopped | RunError::Unreaped => CodaError::Interrupted,
    })?;
    if report.stderr.starts_with(b"bwrap:") || report.stderr.starts_with(b"prlimit:") {
        return Err(CodaError::Unavailable);
    }
    let exit = report
        .status
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .ok_or(CodaError::Interrupted)?;
    Ok(CodaOutput {
        exit,
        stdout: report.stdout,
        stderr: report.stderr,
    })
}

fn catalog_stage(cancel: &CancellationToken) -> Result<TempDir, crate::catalog::CatalogError> {
    use crate::catalog::{CatalogError, catalog_files};
    use std::io::Write as _;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

    let stage = make_stage().map_err(|_| CatalogError::Unavailable)?;
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(stage.path().join("library"))
        .map_err(|_| CatalogError::Unavailable)?;
    for (name, bytes) in catalog_files() {
        if cancel.is_cancelled() {
            return Err(CatalogError::Interrupted);
        }
        std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o400)
            .open(stage.path().join(name))
            .and_then(|mut file| file.write_all(&bytes))
            .map_err(|_| CatalogError::Unavailable)?;
    }
    Ok(stage)
}

async fn catalog_command(
    path: &Path,
    name: &'static str,
    build: bool,
    cutoff: Instant,
    cancel: &CancellationToken,
) -> Result<NodeResult, crate::catalog::CatalogError> {
    let individual = Instant::now() + Duration::from_secs(8);
    let mut command = sandbox(path, build, true);
    command.arg(NODE);
    if !build {
        command.args(["--test", "--test-reporter=tap"]);
    }
    command.arg(name);
    Ok(execute(command, individual.min(cutoff), cancel).await?)
}

pub(crate) async fn score_catalog(
    module: &[u8],
    suite: &[u8],
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<crate::catalog::CatalogReport, crate::catalog::CatalogError> {
    use crate::catalog::{CatalogError, report};
    use crate::catalog_fixture::{BUILD, CHECKS};
    const BASE: &[u8] = b"export function format(value) { return value }\n";
    let staging = cancel.child_token();
    let staged = tokio::select! {
        biased;
        () = cancel.cancelled() => return Err(CatalogError::Interrupted),
        result = tokio::time::timeout_at(deadline, tokio::task::spawn_blocking({
            let staging = staging.clone();
            move || catalog_stage(&staging)
        })) => result,
    };
    let stage = match staged {
        Ok(staged) => staged.map_err(|_| CatalogError::Unavailable)??,
        Err(_) => {
            staging.cancel();
            return Err(CatalogError::Interrupted);
        }
    };
    let files = async {
        let path = tokio::fs::canonicalize(stage.path()).await?;
        write_input(&path, "index.mjs", module).await?;
        write_input(&path, "index.test.mjs", suite).await?;
        write_input(&path, "build.mjs", BUILD.as_bytes()).await?;
        write_input(&path, "checks.mjs", CHECKS.as_bytes()).await?;
        Ok::<_, io::Error>(path)
    };
    let path = tokio::select! {
        biased;
        () = cancel.cancelled() => return Err(CatalogError::Interrupted),
        result = tokio::time::timeout_at(deadline, files) => {
            result.map_err(|_| CatalogError::Interrupted)?.map_err(|_| CatalogError::Unavailable)?
        }
    };
    let mut version = sandbox(&path, true, true);
    version.args([NODE, "--version"]);
    let version = execute(version, deadline, cancel).await?;
    if version.exit != 0 || !version.stdout.starts_with(b"v") {
        return Err(CatalogError::Unavailable);
    }

    if catalog_command(&path, "build.mjs", true, deadline, cancel)
        .await?
        .exit
        != 0
    {
        return Err(CatalogError::Build);
    }
    let independent = catalog_command(&path, "checks.mjs", false, deadline, cancel).await?;
    let green = catalog_command(&path, "index.test.mjs", false, deadline, cancel).await?;
    // Replace only the private staged module after the previous sandbox is
    // finished. The exact same library files and test entry point are reused.
    let reset = async {
        tokio::fs::remove_file(path.join("index.mjs")).await?;
        write_input(&path, "index.mjs", BASE).await
    };
    tokio::select! {
        biased;
        () = cancel.cancelled() => return Err(CatalogError::Interrupted),
        result = tokio::time::timeout_at(deadline, reset) => {
            result.map_err(|_| CatalogError::Interrupted)?.map_err(|_| CatalogError::Unavailable)?;
        }
    }
    let red = catalog_command(&path, "index.test.mjs", false, deadline, cancel).await?;
    report(independent, green, red)
}
