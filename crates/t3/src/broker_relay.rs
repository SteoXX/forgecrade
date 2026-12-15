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

#[derive(Clone)]
pub(crate) struct Grant {
    intent: TurnIntent,
    lease: DispatchLease,
    verify: Arc<Verifier>,
    claimed: Arc<AtomicBool>,
}

impl Grant {
    #[cfg(target_arch = "x86_64")]
    pub(crate) fn new(intent: TurnIntent, lease: DispatchLease, verify: Arc<Verifier>) -> Self {
        Self {
            intent,
            lease,
            verify,
            claimed: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(super) async fn bind(
        self,
        root: PathBuf,
        checkout: PathBuf,
    ) -> Result<Relay, ProviderError> {
        if self.intent.role() != "suggest" || self.claimed.swap(true, Ordering::AcqRel) {
            return Err(ProviderError::Conflict);
        }
        tokio::task::spawn_blocking(move || {
            (self.verify)(&WorktreeProof {
                path: &checkout,
                branch: &self.intent.branch(),
                sha: self.intent.sha(),
            })?;
            for file in
                crate::bridge::file_grants(self.intent.role())?.ok_or(ProviderError::Scope)?
            {
                let info = checkout
                    .join(file.name)
                    .symlink_metadata()
                    .map_err(|_| ProviderError::Scope)?;
                if file.writable || !info.is_file() {
                    return Err(ProviderError::Scope);
                }
            }
            self.lease.check()?;
            let bridge = CodexBridge::new(&root, &checkout, self.intent, None)?;
            Ok(Relay {
                bridge: Arc::new(Mutex::new(bridge)),
                lease: self.lease,
                verify: self.verify,
            })
        })
        .await
        .map_err(|_| ProviderError::Transport)?
    }
}

pub(super) struct Relay {
    bridge: Arc<Mutex<CodexBridge>>,
    lease: DispatchLease,
    verify: Arc<Verifier>,
}

impl Relay {
    pub(super) async fn response(&self, bytes: Vec<u8>) -> Result<Vec<u8>, ProviderError> {
        let bridge = self.bridge.clone();
        tokio::task::spawn_blocking(move || {
            let event = bridge
                .lock()
                .map_err(|_| ProviderError::Transport)?
                .from_provider(&bytes)?;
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
    let frame = tokio::task::spawn_blocking(move || {
        let mut bridge = bridge.lock().map_err(|_| ProviderError::Transport)?;
        bridge.to_provider(&bytes, lease, |proof| verify(proof))
    })
    .await
    .map_err(|_| ProviderError::Transport)??;
    lease.check()?;
    write(writer, &frame).await
}
