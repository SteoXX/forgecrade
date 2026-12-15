//! Operator checks run against fresh repositories and have no project authority.

use crate::Client;
pub use forgecrade_t3::{OfflineFailure, OfflineStage, OfflineSummary};
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

/// Independent cancellation handle for the current offline diagnostic.
#[derive(Clone)]
pub struct T3Diagnostic(CancellationToken);

impl Client {
    /// Start a fresh cancellation scope subordinate to the desktop session.
    pub fn t3_diagnostic(&self) -> T3Diagnostic {
        T3Diagnostic(self.cancellation.child_token())
    }
}

impl T3Diagnostic {
    /// The packaged sidecar presently requires Linux x86-64.
    pub const SUPPORTED: bool = cfg!(all(target_os = "linux", target_arch = "x86_64"));

    /// Stop this check without terminating the desktop or changing the project.
    pub fn cancel(&self) {
        self.0.cancel();
    }

    /// Check the pinned bundle against both temporary profiles, including restart.
    ///
    /// # Errors
    ///
    /// Returns only a bounded stage and a stable diagnostic code.
    pub async fn run(self, bundle: PathBuf) -> Result<OfflineSummary, OfflineFailure> {
        let _guard = self.0.clone().drop_guard();
        tokio::spawn(forgecrade_t3::check_offline(bundle, self.0))
            .await
            .map_err(|_| OfflineFailure {
                stage: OfflineStage::Shutdown,
                code: "worker-unconfirmed",
            })?
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl T3Diagnostic {
    /// Open a disposable Invoice profile. Only an explicit drive starts turns.
    ///
    /// # Errors
    /// Requires a pinned networkless peer and a fresh isolated workspace.
    pub async fn invoice(
        &self,
        bundle: PathBuf,
        limits: forgecrade_invoice::Limits,
    ) -> Result<std::sync::Arc<forgecrade_invoice::OfflineInvoice>, OfflineFailure> {
        let cancel = self.0.child_token();
        let check = forgecrade_t3::OfflineCheck::prepare(bundle, &cancel).await?;
        let failure = OfflineFailure {
            stage: OfflineStage::Fixture,
            code: "invoice-fixture-unavailable",
        };
        tokio::task::spawn_blocking(move || {
            forgecrade_invoice::OfflineInvoice::create(check, limits, cancel)
        })
        .await
        .map_err(|_| failure)?
        .map(std::sync::Arc::new)
        .map_err(|_| failure)
    }
}
