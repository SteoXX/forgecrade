//! Single-use connection between the T3 shim and a confined stdio server.
use super::{ProviderError, write};
use crate::{DispatchLease, TurnIntent, Verifier, WorktreeProof, bridge::CodexBridge};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::io::AsyncWrite;

pub(crate) type Claim = Arc<dyn Fn() -> Result<(), ProviderError> + Send + Sync>;

#[derive(Clone)]
pub(crate) struct Grant {
    input: crate::roles::Input,
    intent: TurnIntent,
    lease: DispatchLease,
    verify: Arc<Verifier>,
    pub(crate) stop: Arc<std::sync::OnceLock<crate::StopCode>>,
    claimed: Arc<AtomicBool>,
    claim: Claim,
}

impl Grant {
    #[cfg(target_arch = "x86_64")]
    pub(crate) fn new(
        input: crate::roles::Input,
        intent: TurnIntent,
        lease: DispatchLease,
        verify: Arc<Verifier>,
        claim: Claim,
    ) -> Self {
        Self {
            input,
            intent,
            lease,
            verify,
            claim,
            stop: Arc::default(),
            claimed: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(super) async fn bind(
        self,
        root: PathBuf,
        checkout: PathBuf,
    ) -> Result<Relay, ProviderError> {
        if !matches!(
            self.intent.role(),
            "suggest" | "minutes" | "inspect" | "module" | "examples" | "audit"
        ) || self.claimed.swap(true, Ordering::AcqRel)
        {
            return Err(ProviderError::Conflict);
        }
        tokio::task::spawn_blocking(move || {
            (self.verify)(&WorktreeProof {
                path: &checkout,
                branch: &self.intent.branch(),
                sha: self.intent.sha(),
            })?;
            let files =
                crate::bridge::file_grants(self.intent.role())?.ok_or(ProviderError::Scope)?;
            let request = root.join("role-request.json");
            let mut handle =
                std::fs::File::create_new(&request).map_err(|_| ProviderError::Storage)?;
            serde_json::to_writer(&mut handle, &self.input).map_err(|_| ProviderError::Storage)?;
            let outputs = root.join("role-output");
            if files.iter().any(|f| f.writable) {
                forgecrade_platform::private_directory()
                    .create(&outputs)
                    .map_err(|_| ProviderError::Storage)?;
            }
            for file in files {
                let info = checkout
                    .join(file.name)
                    .symlink_metadata()
                    .map_err(|_| ProviderError::Scope)?;
                use std::os::unix::fs::MetadataExt;
                if !info.is_file() || info.nlink() != 1 || info.len() > 65536 {
                    return Err(ProviderError::Scope);
                }
                // Only a private scratch copy can ever be mounted writable.
                if file.writable {
                    std::fs::copy(checkout.join(file.name), outputs.join(file.name))
                        .map_err(|_| ProviderError::Storage)?;
                }
            }
            self.lease.check()?;
            let role = self.intent.role().to_owned();
            let sha = self.intent.sha().to_owned();
            let bridge = CodexBridge::new(&root, &checkout, self.intent, None)?;
            Ok(Relay {
                files,
                role,
                sha,
                outputs,
                request,
                bridge: Arc::new(Mutex::new(bridge)),
                lease: self.lease,
                verify: self.verify,
                claim: self.claim,
                stop: self.stop,
            })
        })
        .await
        .map_err(|_| ProviderError::Transport)?
    }
}

pub(super) struct Relay {
    pub(super) role: String,
    pub(super) sha: String,
    pub(super) outputs: PathBuf,
    pub(super) request: PathBuf,
    stop: Arc<std::sync::OnceLock<crate::StopCode>>,
    pub(super) files: [crate::bridge::FileGrant; 2],
    claim: Claim,
    bridge: Arc<Mutex<CodexBridge>>,
    pub(super) lease: DispatchLease,
    verify: Arc<Verifier>,
}

impl Relay {
    pub(super) fn remaining(&self) -> Result<std::time::Duration, ProviderError> {
        self.lease.check()?;
        let left = self
            .lease
            .expires_at()
            .checked_sub(crate::types::now_ms()?)
            .filter(|ms| *ms > 0)
            .ok_or(ProviderError::Expired)?;
        Ok(std::time::Duration::from_millis(left))
    }
    pub(super) async fn response(&self, bytes: Vec<u8>) -> Result<Vec<u8>, ProviderError> {
        let bridge = self.bridge.clone();
        let stop = self.stop.clone();
        tokio::task::spawn_blocking(move || {
            let event = bridge
                .lock()
                .map_err(|_| ProviderError::Transport)?
                .from_provider(&bytes)?;
            // Interpret only an already correlated terminal frame. Arbitrary
            // provider messages never become status text or stop evidence.
            if matches!(event, crate::bridge::BridgeEvent::Stopped) {
                let message: serde_json::Value =
                    serde_json::from_slice(&bytes).map_err(|_| ProviderError::Protocol)?;
                if message["params"]["turn"]["status"] == "failed" {
                    let code = message
                        .pointer("/params/turn/error/codexErrorInfo")
                        .and_then(serde_json::Value::as_str);
                    let limit = match code {
                        Some("usage_limit_reached") => Some(crate::StopCode::Quota),
                        Some("rate_limit_exceeded") => Some(crate::StopCode::RateLimit),
                        _ => None,
                    };
                    if let Some(limit) = limit {
                        stop.set(limit).map_err(|_| ProviderError::Conflict)?;
                    }
                }
            }
            if matches!(event, crate::bridge::BridgeEvent::Suppress) {
                return Ok(Vec::new());
            }
            Ok(bytes)
        })
        .await
        .map_err(|_| ProviderError::Transport)?
    }
}

pub(super) async fn send_request(
    writer: &mut (impl AsyncWrite + Unpin),
    bytes: Vec<u8>,
    relay: &Option<Relay>,
) -> Result<(), ProviderError> {
    let Some(relay) = relay else {
        return write(writer, &bytes).await;
    };
    let verify = relay.verify.clone();
    let lease = relay.lease;
    let bridge = relay.bridge.clone();
    let claim = relay.claim.clone();
    let frame = tokio::task::spawn_blocking(move || {
        let mut bridge = bridge.lock().map_err(|_| ProviderError::Transport)?;
        let frame = bridge.to_provider(&bytes, lease, |proof| verify(proof))?;
        let message: serde_json::Value =
            serde_json::from_slice(&frame).map_err(|_| ProviderError::Protocol)?;
        if message["method"] == "turn/start" {
            claim()?;
        }
        Ok::<_, ProviderError>(frame)
    })
    .await
    .map_err(|_| ProviderError::Transport)??;
    lease.check()?;
    write(writer, &frame).await
}
