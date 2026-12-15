//! Host-side broker for the strictly offline, compiled fixture peer.
#[path = "broker_relay.rs"]
mod relay;
pub(crate) use relay::{Claim, Grant};
use relay::{Relay, send_request};

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    process::{Child, Command},
    sync::Semaphore,
    task::{JoinHandle, JoinSet},
};
use tokio_util::sync::CancellationToken;

use crate::{
    ProviderError,
    fixture::{self, BrokerRequest},
    wire::MAX_REPLY,
};

const PRIVATE_SOCKET: &str = "/broker/codex.sock";
const APP_SERVER: &str = "/runtime/app-server";
const MAX_PEERS: usize = 6;

/// Trusted process and transport contract. Only the packaging boundary can
/// provide a staged image. Role data can supply neither a program nor a socket.
#[derive(Clone)]
pub(crate) struct ConfinedLauncher {
    image: crate::bundle::AppServerImage,
    transport: ConnectStdio,
}

#[derive(Clone, Copy)]
struct ConnectStdio {
    authority: crate::bridge::EgressHost,
    destination: fn() -> std::io::Result<(UnixStream, UnixStream)>,
}

impl ConfinedLauncher {
    pub(crate) fn staged(files: &crate::bundle::PreparedFiles) -> Self {
        Self {
            image: files.app_server(),
            transport: ConnectStdio {
                authority: crate::bridge::EgressHost::ChatGpt,
                destination: UnixStream::pair,
            },
        }
    }
    fn launch(&self, checkout: &Path, profile: Launch<'_>) -> Result<Child, ProviderError> {
        worker(&self.image.path(), checkout, profile)
    }
}

/// Called in the isolated executable before any RPC. Read exactly the reply
/// header so even a coalesced first RPC remains available to the server.
pub(crate) async fn request_relay(
    mut input: impl tokio::io::AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> Result<(), ProviderError> {
    write(&mut output, b"CONNECT chatgpt.com:443 HTTP/1.1\r\n\r\n").await?;
    let mut reply = [0; 39];
    input
        .read_exact(&mut reply)
        .await
        .map_err(|_| ProviderError::Transport)?;
    if &reply != b"HTTP/1.1 200 Connection Established\r\n\r\n" {
        return Err(ProviderError::Scope);
    }
    Ok(())
}

pub(crate) struct Broker {
    stop: CancellationToken,
    task: Option<JoinHandle<Result<(), ProviderError>>>,
}

impl Broker {
    pub(crate) fn start(
        path: &Path,
        socket_area: Arc<tempfile::TempDir>,
        state: PathBuf,
        launcher: ConfinedLauncher,
        owner: Arc<crate::offline::RuntimeLock>,
        grant: Option<Grant>,
    ) -> Result<Self, ProviderError> {
        let listener = UnixListener::bind(path).map_err(|_| ProviderError::Transport)?;
        let stop = CancellationToken::new();
        let run = stop.clone();
        let task = tokio::spawn(async move {
            let _lifetime = socket_area;
            let budget = Arc::new(Semaphore::new(MAX_PEERS));
            let mut workers = JoinSet::new();
            let mut confirmed = true;
            loop {
                tokio::select! {
                    biased;
                    () = run.cancelled() => break,
                    Some(result) = workers.join_next(), if !workers.is_empty() => {
                        confirmed &= matches!(result, Ok(Ok(())));
                    }
                    result = listener.accept() => {
                        let Ok((stream, _)) = result else { break; };
                        if let Ok(permit) = Arc::clone(&budget).try_acquire_owned() {
                            let state = state.clone();
                            let launcher = launcher.clone();
                            let cancel = run.clone();
                            let grant=grant.clone();
                            workers.spawn(async move {
                                let _permit = permit;
                                match exchange(stream, &state, &launcher, &cancel,grant).await {
                                    Err(ExchangeError::Unreaped) => Err(ProviderError::Transport),
                                    // A rejected peer has no outstanding process.
                                    Ok(()) | Err(ExchangeError::Peer) => Ok(()),
                                }
                            });
                        }
                    }
                }
            }
            run.cancel();
            // The state remains locked until each child namespace is reaped.
            while let Some(result) = workers.join_next().await {
                confirmed &= matches!(result, Ok(Ok(())));
            }
            if !confirmed {
                tokio::task::spawn_blocking(move || owner.quarantine())
                    .await
                    .map_err(|_| ProviderError::Transport)?;
                return Err(ProviderError::Transport);
            }
            Ok(())
        });
        Ok(Self {
            stop,
            task: Some(task),
        })
    }

    pub(crate) async fn shutdown(&mut self) -> Result<(), ProviderError> {
        self.stop.cancel();
        if let Some(task) = self.task.take() {
            task.await.map_err(|_| ProviderError::Transport)??;
        }
        Ok(())
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

pub(crate) async fn shim() -> Result<(), ProviderError> {
    let socket = UnixStream::connect(PRIVATE_SOCKET)
        .await
        .map_err(|_| ProviderError::Transport)?;
    let (mut receive, mut send) = socket.into_split();
    let mut input = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let outbound = async {
        tokio::io::copy(&mut input, &mut send).await?;
        send.shutdown().await
    };
    let inbound = async {
        let mut bytes = vec![0; 16 * 1024];
        loop {
            let size = receive.read(&mut bytes).await?;
            if size == 0 {
                return Ok::<(), std::io::Error>(());
            }
            stdout.write_all(&bytes[..size]).await?;
            stdout.flush().await?;
        }
    };
    tokio::select! {
        result = inbound => result.map_err(|_| ProviderError::Transport),
        result = outbound => result.map_err(|_| ProviderError::Transport),
    }
}

async fn frame(reader: &mut (impl AsyncBufRead + Unpin)) -> Result<Option<Vec<u8>>, ProviderError> {
    let mut bytes = Vec::new();
    let size = reader
        .take(MAX_REPLY as u64 + 1)
        .read_until(b'\n', &mut bytes)
        .await
        .map_err(|_| ProviderError::Transport)?;
    if size == 0 {
        return Ok(None);
    }
    if size > MAX_REPLY || !bytes.ends_with(b"\n") {
        return Err(ProviderError::Protocol);
    }
    Ok(Some(bytes))
}

async fn write(writer: &mut (impl AsyncWrite + Unpin), bytes: &[u8]) -> Result<(), ProviderError> {
    writer
        .write_all(bytes)
        .await
        .map_err(|_| ProviderError::Transport)?;
    writer.flush().await.map_err(|_| ProviderError::Transport)
}

enum ExchangeError {
    Peer,
    Unreaped,
}

impl From<ProviderError> for ExchangeError {
    fn from(_: ProviderError) -> Self {
        Self::Peer
    }
}

async fn exchange(
    stream: UnixStream,
    state: &Path,
    launcher: &ConfinedLauncher,
    cancel: &CancellationToken,
    grant: Option<Grant>,
) -> Result<(), ExchangeError> {
    let (input, mut outgoing) = stream.into_split();
    let mut incoming = BufReader::new(input);
    let initialization = async {
        for _ in 0..24 {
            let first = frame(&mut incoming)
                .await?
                .ok_or(ProviderError::Transport)?;
            match fixture::opening_message(&first)? {
                BrokerRequest::Discovery(Some(reply)) => {
                    let mut reply =
                        serde_json::to_vec(&reply).map_err(|_| ProviderError::Protocol)?;
                    reply.push(b'\n');
                    write(&mut outgoing, &reply).await?;
                }
                BrokerRequest::Discovery(None) => {}
                BrokerRequest::Thread(path) => return Ok((path, first)),
            }
        }
        Err(ProviderError::Protocol)
    };
    let (checkout, first) = tokio::select! {
        () = cancel.cancelled() => return Err(ExchangeError::Peer),
        result = tokio::time::timeout(Duration::from_secs(12), initialization) => result.map_err(|_| ProviderError::Expired)??,
    };
    let writable = tokio::select! {
        () = cancel.cancelled() => return Err(ExchangeError::Peer),
        result = fixture::writable_checkout(state, &checkout) => result?,
    };
    let relay = match grant {
        Some(grant) if !writable => Some(grant.bind(state.to_owned(), checkout.clone()).await?),
        Some(_) => return Err(ExchangeError::Peer),
        None => None,
    };
    let profile = match &relay {
        Some(binding) => Launch::Planner(binding),
        None => Launch::Fixture { state, writable },
    };
    let deadline = relay.as_ref().map(Relay::remaining).transpose()?;
    let mut child = launcher.launch(&checkout, profile)?;
    let expiry = async move {
        if let Some(duration) = deadline {
            tokio::time::sleep(duration).await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    let result = tokio::select! {
        () = cancel.cancelled() => Ok(()),
        () = expiry => Err(ProviderError::Expired),
        result = frames(&mut child, &mut incoming, &mut outgoing, first,relay,launcher.transport, cancel.clone()) => result,
    };
    // Finish reaping before releasing the runtime ownership held by the broker.
    if child
        .try_wait()
        .map_err(|_| ExchangeError::Unreaped)?
        .is_none()
    {
        child.kill().await.map_err(|_| ExchangeError::Unreaped)?;
    }
    result.map_err(Into::into)
}

async fn frames(
    child: &mut Child,
    input: &mut (impl AsyncBufRead + Unpin),
    output: &mut (impl AsyncWrite + Unpin),
    first: Vec<u8>,
    relay: Option<Relay>,
    transport: ConnectStdio,
    cancel: CancellationToken,
) -> Result<(), ProviderError> {
    let mut peer_in = child.stdin.take().ok_or(ProviderError::Transport)?;
    let mut peer_out = child.stdout.take().ok_or(ProviderError::Transport)?;
    use crate::local_relay::Window;
    let window = relay.as_ref().map_or_else(
        || Window::Transport(crate::offline::CLI_DEADLINE),
        |binding| Window::Role(binding.lease),
    );
    // The pinned substitute is the only destination. Both ends are private
    // socket pairs, with neither a network listener nor a hostname resolver.
    let (client, incoming) = UnixStream::pair().map_err(|_| ProviderError::Transport)?;
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let tunnel = crate::local_relay::relay_to(
        incoming,
        transport.authority,
        move || {
            let (peer, server) = (transport.destination)().map_err(|_| ProviderError::Transport)?;
            sender.send(server).map_err(|_| ProviderError::Transport)?;
            Ok(peer)
        },
        window,
        cancel,
    );
    let channel = async {
        let server = receiver.await.map_err(|_| ProviderError::Transport)?;
        let (reader, writer) = server.into_split();
        forward(input, output, first, relay, writer, reader).await
    };
    let pipes = async {
        let (mut request, mut response) = client.into_split();
        let to_child = async {
            tokio::io::copy(&mut request, &mut peer_in)
                .await
                .map_err(|_| ProviderError::Transport)?;
            peer_in
                .shutdown()
                .await
                .map_err(|_| ProviderError::Transport)
        };
        let from_child = async {
            tokio::io::copy(&mut peer_out, &mut response)
                .await
                .map_err(|_| ProviderError::Transport)?;
            response
                .shutdown()
                .await
                .map_err(|_| ProviderError::Transport)
        };
        // A half-close must drain the terminal response before the supervisor reaps.
        tokio::try_join!(to_child, from_child).map(|_| ())
    };
    tokio::select! {
        result=channel=>result,
        result=tunnel=>result,
        result=pipes=>result,
    }
}

async fn forward(
    input: &mut (impl AsyncBufRead + Unpin),
    output: &mut (impl AsyncWrite + Unpin),
    first: Vec<u8>,
    relay: Option<Relay>,
    mut peer_in: impl AsyncWrite + Unpin,
    reader: impl tokio::io::AsyncRead + Unpin,
) -> Result<(), ProviderError> {
    let mut peer_out = BufReader::new(reader);
    send_request(&mut peer_in, first, &relay).await?;
    let output = tokio::sync::Mutex::new(output);
    let request = async {
        while let Some(bytes) = frame(input).await? {
            fixture::check_broker_request(&bytes)?;
            if relay.is_some()
                && let Some(reply) = fixture::decline_optional(&bytes)?
            {
                write(*output.lock().await, &reply).await?;
                continue;
            }
            send_request(&mut peer_in, bytes, &relay).await?;
        }
        Ok(())
    };
    let response = async {
        while let Some(bytes) = frame(&mut peer_out).await? {
            let response: serde_json::Value =
                serde_json::from_slice(&bytes).map_err(|_| ProviderError::Protocol)?;
            if !response.is_object() {
                return Err(ProviderError::Protocol);
            }
            if let Some(relay) = &relay {
                let bytes = relay.response(bytes).await?;
                write(*output.lock().await, &bytes).await?;
            } else {
                write(*output.lock().await, &bytes).await?;
            }
        }
        Err(ProviderError::Transport)
    };
    tokio::select! {
        verdict = request => verdict,
        verdict = response => verdict,
    }
}

enum Launch<'a> {
    Planner(&'a Relay),
    Fixture { state: &'a Path, writable: bool },
}

fn worker(executable: &Path, checkout: &Path, profile: Launch<'_>) -> Result<Child, ProviderError> {
    let mut child = Command::new("/usr/bin/bwrap");
    child
        .env_clear()
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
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
            "/usr/bin:/bin",
        ])
        .arg("--ro-bind")
        .arg(executable)
        .arg(APP_SERVER);
    let (state, writable) = match profile {
        Launch::Planner(binding) => {
            // Only the two committed files are visible. No journal, Git database,
            // credential store, host home, runtime control socket or host network.
            for grant in binding.files {
                let path = checkout.join(grant.name);
                if grant.writable {
                    child
                        .arg("--bind")
                        .arg(binding.outputs.join(grant.name))
                        .arg(&path);
                } else {
                    child.arg("--ro-bind").arg(&path).arg(&path);
                }
            }
            return child
                .arg("--ro-bind")
                .arg(&binding.request)
                .arg("/tmp/role-request.json")
                .arg("--chdir")
                .arg(checkout)
                .args([
                    "--",
                    APP_SERVER,
                    "app-server",
                    "--stdio",
                    &binding.role,
                    &binding.sha,
                ])
                .spawn()
                .map_err(|_| ProviderError::Unavailable);
        }
        Launch::Fixture { state, writable } => (state, writable),
    };
    child
        .args(["--setenv", "FORGECRADE_OFFLINE_ROOT"])
        .arg(state);
    for (mode, source) in [
        ("--ro-bind", state.join("repo/.git").as_path()),
        ("--ro-bind", state.join("t3-receipts").as_path()),
        ("--bind", state.join("intervals").as_path()),
        (if writable { "--bind" } else { "--ro-bind" }, checkout),
    ] {
        child.arg(mode).arg(source).arg(source);
    }
    child
        .arg("--chdir")
        .arg(checkout)
        .args(["--", APP_SERVER, "peer"])
        .spawn()
        .map_err(|_| ProviderError::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[tokio::test]
    async fn shutdown_reports_unconfirmed_worker_even_on_cancellation() {
        let stop = CancellationToken::new();
        let cancel = stop.clone();
        let task = tokio::spawn(async move {
            cancel.cancelled().await;
            Err(ProviderError::Transport)
        });
        let mut broker = Broker {
            stop,
            task: Some(task),
        };
        assert!(matches!(
            broker.shutdown().await,
            Err(ProviderError::Transport)
        ));
    }

    #[tokio::test]
    async fn malformed_and_unscoped_requests_close_the_stream_and_broker_releases_owner() {
        let socket = Arc::new(tempfile::tempdir().unwrap());
        let addr = socket.path().join("broker.sock");
        let state = socket.path().join("unused");
        let files = crate::bundle::PreparedFiles::without_executable(Arc::clone(&socket));
        let lock_path = socket.path().join("lock");
        let lock = Arc::new(crate::offline::runtime_lock(&lock_path).unwrap());
        let mut broker = Broker::start(
            &addr,
            Arc::clone(&socket),
            state,
            ConfinedLauncher::staged(&files),
            lock,
            None,
        )
        .unwrap();

        for request in [
            b"{bad json\n".as_slice(),
            b"{\"id\":1,\"method\":\"thread/start\",\"params\":{\"cwd\":\"/outside-fixture\"}}\n",
            b"{\"id\":1,\"method\":\"mcpServer/tool/call\",\"params\":{}}\n",
        ] {
            let mut socket = UnixStream::connect(&addr).await.unwrap();
            socket.write_all(request).await.unwrap();
            let mut bytes = vec![];
            tokio::time::timeout(Duration::from_secs(2), socket.read_to_end(&mut bytes))
                .await
                .unwrap()
                .unwrap();
            assert!(bytes.is_empty());
        }

        let mut live = UnixStream::connect(&addr).await.unwrap();
        live.write_all(b"{\"id\":1,\"method\":\"initialize\",\"params\":{}}\n")
            .await
            .unwrap();
        let mut live = BufReader::new(live);
        let reply = frame(&mut live).await.unwrap().unwrap();
        let reply: serde_json::Value = serde_json::from_slice(&reply).unwrap();
        assert_eq!(reply["id"], 1);
        assert_eq!(reply["result"]["userAgent"], "forgecrade-fixture/1");
        broker.shutdown().await.unwrap();
        assert!(frame(&mut live).await.unwrap().is_none());
        let reopened = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(lock_path)
            .unwrap();
        reopened.try_lock().unwrap();
    }
}
