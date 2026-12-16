//! Offline capability check for the stock app-server. No user home, provider
//! transport, thread, model query or tool execution belongs to this contract.
use super::{BundleError, copy_verified, directory, pinned_file};
use crate::ProviderError as Error;
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    time::{Instant, timeout_at},
};
use tokio_util::sync::CancellationToken;

const IMAGES: [(&str, u64, &str); 2] = [
    (
        "codex",
        300_382_776,
        "601d7a778446c76f8d1df3521d5a72b4a302fd758785f07d533e6ae185230b40",
    ),
    (
        "codex-code-mode-host",
        58_927_640,
        "c44160dedf11941afb996a4d320058faf6eb5635d62ac74421f2ca1fb6286871",
    ),
];

/// A distinct executable type. A fixture sidecar cannot implement this contract.
pub struct StockCodex(tempfile::TempDir);

#[derive(Clone, Copy)]
enum Probe {
    Version,
    Stdio,
}

impl StockCodex {
    fn stage(bin: PathBuf, cancel: &CancellationToken) -> Result<Self, Error> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let root = directory(&bin).map_err(|_| Error::Unavailable)?;
        let tmp = tempfile::Builder::new()
            .prefix("forgecrade-stock-")
            .tempdir_in("/var/tmp")
            .map_err(|_| Error::Storage)?;
        for (name, size, expected) in IMAGES {
            let origin = pinned_file(&root, name).map_err(|_| Error::Unavailable)?;
            let digest = copy_verified(origin, &tmp.path().join(name), size, 0o500, cancel)
                .map_err(|err| match err {
                    BundleError::Cancelled => Error::Cancelled,
                    BundleError::Capacity => Error::Storage,
                    BundleError::Digest => Error::Protocol,
                    _ => Error::Unavailable,
                })?;
            if digest != expected {
                return Err(Error::Protocol);
            }
        }
        Ok(Self(tmp))
    }

    fn command(&self, probe: Probe) -> Command {
        let mut cmd = Command::new("/usr/bin/bwrap");
        cmd.env_clear()
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .args([
                "--unshare-all",
                "--new-session",
                "--die-with-parent",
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
                "--proc",
                "/proc",
                "--dev",
                "/dev",
                "--tmpfs",
                "/tmp",
                "--tmpfs",
                "/home",
                "--dir",
                "/home/qa",
                "--dir",
                "/home/qa/.codex",
                "--dir",
                "/tmp/check",
                "--setenv",
                "HOME",
                "/home/qa",
                "--setenv",
                "CODEX_HOME",
                "/home/qa/.codex",
                "--setenv",
                "PATH",
                "/usr/bin:/bin",
                "--setenv",
                "CODEX_DISABLE_UPDATE_CHECK",
                "1",
                "--chdir",
                "/tmp/check",
                "--ro-bind",
            ])
            .arg(self.0.path())
            .args(["/runtime", "--", "/runtime/codex"]);
        match probe {
            Probe::Version => cmd.arg("--version"),
            Probe::Stdio => cmd.args([
                "app-server",
                "--strict-config",
                "--stdio",
                "-c",
                "sandbox_mode=\"read-only\"",
                "-c",
                "approval_policy=\"on-request\"",
            ]),
        };
        cmd
    }

    async fn run(
        &self,
        probe: Probe,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(Error::Expired);
        }
        let mut child = self
            .command(probe)
            .spawn()
            .map_err(|_| Error::Unavailable)?;
        let result = tokio::select! {
            biased;
            ()=cancel.cancelled()=>Err(Error::Cancelled),
            r=timeout_at(deadline,exchange(&mut child,probe))=>r.unwrap_or(Err(Error::Expired))
        };
        if result.is_err() && child.try_wait().map_err(|_| Error::Transport)?.is_none() {
            child.kill().await.map_err(|_| Error::Transport)?;
        }
        result
    }
}

// Stdio carries just JSON-RPC. In particular it must never accept or emit the
// fixture's CONNECT preamble. The separately tested Unix relay has no route
// into the stock namespace during offline qualification.
async fn exchange(child: &mut Child, probe: Probe) -> Result<(), Error> {
    let mut input = child.stdin.take().ok_or(Error::Transport)?;
    let mut output = BufReader::new(child.stdout.take().ok_or(Error::Transport)?.take(131_072));
    match probe {
        Probe::Version => {
            let mut line = String::new();
            output
                .read_line(&mut line)
                .await
                .map_err(|_| Error::Transport)?;
            if line.trim_end() != "codex-cli 0.177.1" {
                return Err(Error::Protocol);
            }
        }
        Probe::Stdio => {
            input.write_all(concat!(r#"{"id":1,"method":"initialize","params":{"clientInfo":{"name":"forgecrade","title":"QA","version":"1.0.0"},"capabilities":{"experimentalApi":false}}}"#,"\n").as_bytes()).await.map_err(|_|Error::Transport)?;
            let init = reply(&mut output, 1).await?;
            if !init["userAgent"]
                .as_str()
                .is_some_and(|s| s.starts_with("forgecrade/0.177.1 "))
                || init["platformOs"] != "linux"
                || init["codexHome"] != "/home/qa/.codex"
            {
                return Err(Error::Protocol);
            }
            input
                .write_all(
                    concat!(
                        r#"{"method":"initialized"}"#,
                        "\n",
                        r#"{"id":2,"method":"config/read","params":{"includeLayers":false}}"#,
                        "\n"
                    )
                    .as_bytes(),
                )
                .await
                .map_err(|_| Error::Transport)?;
            let config = reply(&mut output, 2).await?;
            if config["config"]["sandbox_mode"] != "read-only"
                || config["config"]["approval_policy"] != "on-request"
            {
                return Err(Error::Scope);
            }
        }
    }
    drop(input);
    let status = child.wait().await.map_err(|_| Error::Transport)?;
    if !status.success() {
        return Err(Error::Transport);
    }
    Ok(())
}

async fn reply(
    reader: &mut (impl tokio::io::AsyncBufRead + Unpin),
    id: u8,
) -> Result<serde_json::Value, Error> {
    for _ in 0..16 {
        let mut bytes = Vec::new();
        reader
            .read_until(b'\n', &mut bytes)
            .await
            .map_err(|_| Error::Transport)?;
        if bytes.last() != Some(&b'\n') {
            return Err(Error::Protocol);
        }
        let mut msg: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| Error::Protocol)?;
        if msg.get("id").is_none() && msg["method"].is_string() {
            continue;
        }
        if msg["id"] != id || msg.get("error").is_some() || !msg["result"].is_object() {
            return Err(Error::Protocol);
        }
        return Ok(msg["result"].take());
    }
    Err(Error::Protocol)
}

/// Verify the pinned Linux x64 CLI and helper, initialize stdio, check the
/// isolated profile and require successful shutdown. Never starts a turn.
///
/// # Errors
/// Returns a redacted category for unavailable isolation, changed artifacts,
/// incompatible replies, cancellation or unconfirmed process termination.
pub async fn check_stock_codex(bin: PathBuf, cancel: &CancellationToken) -> Result<(), Error> {
    let deadline = Instant::now() + Duration::from_secs(30);
    StockCodex::stage_until(bin, cancel, deadline)
        .await?
        .initialize_until(cancel, deadline)
        .await
}

impl StockCodex {
    /// Verify and stage both pinned executables without launching either process.
    ///
    /// # Errors
    /// Rejects unverified artifacts, cancellation and staging failures.
    pub async fn prepare(bin: PathBuf, cancel: &CancellationToken) -> Result<Self, Error> {
        Self::stage_until(bin, cancel, Instant::now() + Duration::from_secs(30)).await
    }

    async fn stage_until(
        bin: PathBuf,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> Result<Self, Error> {
        let stop = cancel.child_token();
        let guard = stop.clone().drop_guard();
        let mut staging = tokio::task::spawn_blocking(move || StockCodex::stage(bin, &stop));
        let image = match timeout_at(deadline, &mut staging).await {
            Ok(done) => done.map_err(|_| Error::Storage)??,
            Err(_) => {
                drop(guard);
                let _finished = staging.await;
                return Err(Error::Expired);
            }
        };
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(image)
    }

    /// Consume this verified image for one isolated zero-turn stdio session.
    ///
    /// # Errors
    /// A failed capability check or an unconfirmed exit never grants authority.
    pub async fn initialize(self, cancel: &CancellationToken) -> Result<(), Error> {
        self.initialize_until(cancel, Instant::now() + Duration::from_secs(30))
            .await
    }

    async fn initialize_until(
        self,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> Result<(), Error> {
        self.run(Probe::Version, deadline, cancel).await?;
        self.run(Probe::Stdio, deadline, cancel).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn no_fallback_to_fixture_or_unpinned_stock() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        let check = || check_stock_codex(dir.path().into(), &cancel);
        assert!(matches!(check().await, Err(Error::Unavailable)));
        std::fs::write(dir.path().join("codex"), b"synthetic").unwrap();
        assert!(matches!(check().await, Err(Error::Protocol)));
        cancel.cancel();
        assert!(matches!(check().await, Err(Error::Cancelled)));
        assert!(matches!(
            reply(&mut &b"HTTP/1.1 200 OK\r\n"[..], 1).await,
            Err(Error::Protocol)
        ));
    }

    #[tokio::test]
    #[ignore = "requires the pinned stock Codex Linux x64 bin directory and user namespaces"]
    async fn stock_stdio_only_initializes_and_exits_offline() {
        let bin = std::env::var_os("FORGECRADE_TEST_STOCK_CODEX").expect("stock bin");
        check_stock_codex(bin.into(), &CancellationToken::new())
            .await
            .unwrap();
    }
}
