#![forbid(unsafe_code)]
//! Local T3 turn orchestration with durable dispatch evidence and observation-only recovery.

pub mod bridge;
#[cfg(target_os = "linux")]
mod local_relay;
#[cfg(target_os = "linux")]
pub use local_relay::relay_local;
mod journal;
pub mod labs;
mod m2;
mod operator;
pub use m2::{M2Adapter, M2Binding, M2Input, M2Snapshot};
pub use operator::{
    OfflineCheck, OfflineFailure, OfflineProfile, OfflineStage, OfflineSummary, check_offline,
};
mod roles;
pub use roles::{InvoiceInputs, MinutesChecks, MinutesWriter, RoleAttestation, RoleRequest};
mod types;
mod wire;

pub use types::{
    DispatchLease, DispatchVersion, MinutesProof, Observation, ProviderCommand, ProviderError,
    QUALIFIED_T3_VERSION, RoleProof, StopCode, ThreadCommand, TurnBinding, TurnIntent,
    TurnInterval, TurnReceipt, WorktreeProof,
};

use std::{
    future::Future,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use tokio_util::sync::CancellationToken;

use journal::{Journal, check_directory};
use wire::{Detail, Listing, ThreadRow, ThreadStatus, declares_flags, decode};

/// Orchestration interface for a provider that can resume observations after a restart.
pub trait ProviderAdapter {
    /// Reserves and starts one exact logical turn, or observes an existing dispatch.
    fn start<'a>(
        &'a self,
        intent: &'a TurnIntent,
        message: &'a str,
        lease: &'a mut (dyn FnMut() -> Result<DispatchLease, ProviderError> + Send),
        cancel: &'a CancellationToken,
    ) -> impl Future<Output = Result<Observation, ProviderError>> + Send + 'a;

    /// Reads the provider and reconciles the recorded intent without dispatch authority.
    fn observe<'a>(
        &'a self,
        intent: &'a TurnIntent,
        cancel: &'a CancellationToken,
    ) -> impl Future<Output = Result<Observation, ProviderError>> + Send + 'a;

    /// Records a cancellation and interrupts the exact active turn, if supported.
    fn interrupt<'a>(
        &'a self,
        intent: &'a TurnIntent,
        cancel: &'a CancellationToken,
    ) -> impl Future<Output = Result<Observation, ProviderError>> + Send + 'a;
}

/// Commands sent to an already confined transport for the one authorized project.
///
/// An implementation must enforce its workspace scope, bound child output and process
/// lifetime, and check the lease at the last point before sending a Start. Supplying
/// a transport does not attest platform isolation.
pub trait T3Transport: Send + Sync {
    /// Tries this command once and retains no authority after the deadline.
    fn execute<'a>(
        &'a self,
        command: ProviderCommand<'a>,
        cancel: &'a CancellationToken,
    ) -> impl Future<Output = Result<Vec<u8>, ProviderError>> + Send + 'a;
}

#[derive(Clone, Copy)]
enum ReceiptPolicy {
    Record,
    ReadOnly,
}

type Verifier = dyn Fn(&WorktreeProof<'_>) -> Result<(), ProviderError> + Send + Sync;

/// Validates public T3 observations and binds a single dispatch to the application journal.
pub struct T3Adapter<T> {
    transport: T,
    journal: Journal,
    worktrees: PathBuf,
    verify: Arc<Verifier>,
    probe: tokio::sync::OnceCell<()>,
}

impl<T: T3Transport> T3Adapter<T> {
    /// Configures the adapter for an authorized, canonical state root and worktree scope.
    ///
    /// The verifier must independently check the branch, checkout identity and SHA.
    /// The adapter reads provider timing evidence from `state/intervals`.
    ///
    /// # Errors
    ///
    /// Rejects ambiguous paths and an unavailable journal.
    pub fn new(
        transport: T,
        state: &Path,
        worktrees: PathBuf,
        verify: impl Fn(&WorktreeProof<'_>) -> Result<(), ProviderError> + Send + Sync + 'static,
    ) -> Result<Self, ProviderError> {
        check_directory(state)?;
        check_directory(&worktrees)?;
        if state.parent().is_none() || worktrees == state || !worktrees.starts_with(state) {
            return Err(ProviderError::Scope);
        }
        Ok(Self::prepared(
            transport,
            Journal::open(state)?,
            worktrees,
            verify,
        ))
    }

    pub(crate) fn prepared(
        transport: T,
        journal: Journal,
        worktrees: PathBuf,
        verify: impl Fn(&WorktreeProof<'_>) -> Result<(), ProviderError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            transport,
            journal,
            worktrees,
            verify: Arc::new(verify),
            probe: tokio::sync::OnceCell::new(),
        }
    }

    /// Verifies the pinned release and exact documented flags.
    ///
    /// # Errors
    ///
    /// Fails for a missing or incompatible public CLI. Never sends `thread start`.
    pub async fn check_capabilities(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(), ProviderError> {
        self.probe
            .get_or_try_init(|| async {
                let release = self.call(ProviderCommand::Version, cancel).await?;
                if std::str::from_utf8(&release)
                    .map_err(|_| ProviderError::Protocol)?
                    .trim()
                    != QUALIFIED_T3_VERSION
                {
                    return Err(ProviderError::Unavailable);
                }
                for (command, required) in [
                    (ThreadCommand::List, &["base-dir", "json", "project"][..]),
                    (ThreadCommand::Show, &["base-dir", "json", "messages"][..]),
                    (
                        ThreadCommand::Start,
                        &[
                            "base-dir", "json", "worktree", "branch", "title", "provider", "model",
                            "option",
                        ][..],
                    ),
                ] {
                    let help = self.call(ProviderCommand::Help(command), cancel).await?;
                    declares_flags(&help, required)?;
                }
                Ok(())
            })
            .await
            .copied()
    }

    /// Reads a stored result only if its intent and Git proofs still agree.
    ///
    /// # Errors
    ///
    /// Invalid or conflicting data fails closed.
    pub async fn stored(&self, intent: &TurnIntent) -> Result<Option<TurnReceipt>, ProviderError> {
        let expected = intent.clone();
        let receipt = self
            .disk(move |journal| journal.read_receipt(&expected))
            .await?;
        if let Some(receipt) = &receipt {
            self.verify_worktree(self.worktrees.join(receipt.turn().worktree()), intent)
                .await?;
        }
        Ok(receipt)
    }

    /// Returns ownership of the transport for a controlled process shutdown.
    pub fn into_transport(self) -> T {
        self.transport
    }

    async fn call(
        &self,
        command: ProviderCommand<'_>,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, ProviderError> {
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(ProviderError::Cancelled),
            result = tokio::time::timeout(Duration::from_secs(15), self.transport.execute(command, cancel)) => {
                result.map_err(|_| ProviderError::Expired)?
            }
        }
    }

    async fn disk<R: Send + 'static>(
        &self,
        operation: impl FnOnce(Journal) -> Result<R, ProviderError> + Send + 'static,
    ) -> Result<R, ProviderError> {
        let journal = self.journal.clone();
        tokio::task::spawn_blocking(move || operation(journal))
            .await
            .map_err(|_| ProviderError::Storage)?
    }

    async fn verify_worktree(
        &self,
        path: PathBuf,
        intent: &TurnIntent,
    ) -> Result<(), ProviderError> {
        let verify = Arc::clone(&self.verify);
        let branch = intent.branch();
        let sha = intent.sha().to_owned();
        tokio::task::spawn_blocking(move || {
            check_directory(&path)?;
            verify(&WorktreeProof {
                path: &path,
                branch: &branch,
                sha: &sha,
            })
        })
        .await
        .map_err(|_| ProviderError::Storage)?
    }

    async fn list(&self, cancel: &CancellationToken) -> Result<Listing, ProviderError> {
        Listing::from_slice(&self.call(ProviderCommand::List, cancel).await?)
    }

    async fn detail(
        &self,
        listing: &Listing,
        row: &ThreadRow,
        intent: &TurnIntent,
        cancel: &CancellationToken,
    ) -> Result<Detail, ProviderError> {
        let detail = decode(
            &self
                .call(ProviderCommand::Show(&row.thread_id), cancel)
                .await?,
        )?;
        listing.correlate(row, &detail, intent)?;
        Ok(detail)
    }

    /// Revalidates the original preflight and intent around one public
    /// list/show snapshot. A matching existing receipt is checked but does
    /// not replace the live observation. This path does not mutate the journal.
    ///
    /// Callers observing archived T3 state must also supply a read-only
    /// transport. The offline fixture launcher owns and may update its runtime.
    ///
    /// # Errors
    ///
    /// Conflicting intent, snapshot, Git evidence or existing receipts fail closed.
    pub async fn inspect_snapshot(
        &self,
        intent: &TurnIntent,
        cancel: &CancellationToken,
    ) -> Result<Observation, ProviderError> {
        let expected = intent.clone();
        self.disk(move |journal| journal.verify_preflight(&expected))
            .await?;
        let observed = self
            .observed(intent, cancel, ReceiptPolicy::ReadOnly)
            .await?;
        let expected = intent.clone();
        self.disk(move |journal| journal.verify_preflight(&expected))
            .await?;
        Ok(observed)
    }

    async fn observed(
        &self,
        intent: &TurnIntent,
        cancel: &CancellationToken,
        receipts: ReceiptPolicy,
    ) -> Result<Observation, ProviderError> {
        self.check_capabilities(cancel).await?;
        let listing = self.list(cancel).await?;
        let Some(row) = listing.match_title(&intent.title())? else {
            return Ok(Observation::Uncertain);
        };
        let detail = self.detail(&listing, row, intent, cancel).await?;
        detail.check_provider()?;
        use ThreadStatus as Status;
        if matches!(
            detail.thread.status,
            Status::Running | Status::Queued | Status::Starting | Status::Idle
        ) {
            return Ok(Observation::Pending);
        }
        let (run_id, name) = self.verified_thread(&detail, intent).await?;
        match detail.thread.status {
            Status::Failed | Status::Cancelled | Status::Interrupted => Ok(Observation::Stopped),
            Status::Completed => {
                let output = detail.output(run_id)?.to_owned();
                let run_id = run_id.to_owned();
                let interval_name = name.clone();
                let interval = self
                    .disk(move |journal| journal.interval(&interval_name))
                    .await?;
                let turn = TurnBinding::new(
                    detail.thread.row.project_id,
                    detail.thread.row.thread_id,
                    run_id,
                    name,
                    intent.sha().to_owned(),
                    interval,
                )?;
                let receipt = TurnReceipt::new(output, turn, intent)?;
                let expected = intent.clone();
                let recorded = receipt.clone();
                self.disk(move |journal| match receipts {
                    ReceiptPolicy::Record => journal.record_receipt(&expected, &recorded),
                    ReceiptPolicy::ReadOnly => journal.compare_receipt(&expected, &recorded),
                })
                .await?;
                Ok(Observation::Completed(receipt))
            }
            Status::Queued | Status::Starting | Status::Idle | Status::Running => {
                Ok(Observation::Pending)
            }
        }
    }

    async fn verified_thread<'a>(
        &self,
        detail: &'a Detail,
        intent: &TurnIntent,
    ) -> Result<(&'a str, String), ProviderError> {
        let snapshot = &detail.thread;
        let branch = intent.branch();
        if snapshot.run_count != 1 || snapshot.branch.as_deref() != Some(&branch) {
            return Err(ProviderError::Conflict);
        }
        let run = snapshot
            .row
            .latest_run_id
            .get()
            .ok_or(ProviderError::Conflict)?;
        let name = types::worktree_name(
            snapshot
                .worktree_path
                .clone()
                .ok_or(ProviderError::Conflict)?,
            &self.worktrees,
        )?;
        self.verify_worktree(self.worktrees.join(&name), intent)
            .await?;
        Ok((run, name))
    }
}

#[cfg(target_os = "linux")]
impl<T: T3Transport> T3Adapter<T> {
    /// Read the irrevocable one-use authorization, if already consumed.
    ///
    /// # Errors
    /// Rejects inconsistent intent or role evidence.
    pub fn invoice_grant(&self, intent: &TurnIntent) -> Result<Option<RoleRequest>, ProviderError> {
        self.journal.granted(intent)
    }

    /// Serialize only the one-use grant with durable pause and cancellation.
    /// The caller can stop an accepted operation throughout its response wait.
    ///
    /// # Errors
    /// A consumed right is observation-only, even if the CLI reply was lost.
    pub async fn start_invoice<G: Send + 'static>(
        &self,
        request: RoleRequest,
        cancel: &CancellationToken,
        acquire: impl FnOnce() -> Result<G, ProviderError> + Send + 'static,
    ) -> Result<Observation, ProviderError> {
        self.check_capabilities(cancel).await?;
        let intent = request.intent().clone();
        if self
            .list(cancel)
            .await?
            .match_title(&intent.title())?
            .is_some()
        {
            return Err(ProviderError::Conflict);
        }
        let message = serde_json::to_string(&request).map_err(|_| ProviderError::Protocol)?;
        let lease = request.lease();
        self.disk(move |journal| {
            journal.prepare_invoice(&request)?;
            // The durable grant is the linearization point. Waiting on the
            // transport with this fence held would block stop and other jobs.
            let _permission = acquire()?;
            journal.grant_invoice(request)
        })
        .await?;
        let _ = self
            .call(
                ProviderCommand::Start {
                    intent: &intent,
                    message: &message,
                    lease,
                },
                cancel,
            )
            .await;
        self.observe(&intent, cancel).await
    }
}

impl<T: T3Transport> ProviderAdapter for T3Adapter<T> {
    async fn start(
        &self,
        intent: &TurnIntent,
        message: &str,
        lease: &mut (dyn FnMut() -> Result<DispatchLease, ProviderError> + Send),
        cancel: &CancellationToken,
    ) -> Result<Observation, ProviderError> {
        if message.is_empty() || message.len() > 32_000 || message.contains('\0') {
            return Err(ProviderError::Scope);
        }
        if cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        let expected = intent.clone();
        let scoped_message = message.to_owned();
        let eligible = self
            .disk(move |journal| journal.qualify_request(&expected, &scoped_message))
            .await?;
        if !eligible {
            return self.observe(intent, cancel).await;
        }
        self.check_capabilities(cancel).await?;
        let listing = self.list(cancel).await?;
        if listing.match_title(&intent.title())?.is_some() {
            // An unaccounted external effect is never a fresh reservation.
            return Ok(Observation::Uncertain);
        }
        let before = lease()?;
        before.check()?;
        if cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        let expected = intent.clone();
        let scoped_message = message.to_owned();
        if !self
            .disk(move |journal| journal.claim(&expected, &scoped_message))
            .await?
        {
            return self.observe(intent, cancel).await;
        }
        let after = lease()?;
        after.check()?;
        if before.token() != after.token() {
            return Err(ProviderError::Conflict);
        }
        let expected = intent.clone();
        self.disk(move |journal| journal.verify_dispatch(&expected))
            .await?;
        let _ = self
            .call(
                ProviderCommand::Start {
                    intent,
                    message,
                    lease: after,
                },
                cancel,
            )
            .await;
        // A lost CLI reply does not change the durable state. The original turn's
        // later snapshot is the only authority for completion.
        self.observe(intent, cancel).await
    }

    async fn observe(
        &self,
        intent: &TurnIntent,
        cancel: &CancellationToken,
    ) -> Result<Observation, ProviderError> {
        if cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        if let Some(receipt) = self.stored(intent).await? {
            return Ok(Observation::Completed(receipt));
        }
        let expected = intent.clone();
        if !self.disk(move |journal| journal.intent(&expected)).await? {
            return Ok(Observation::Uncertain);
        }
        self.observed(intent, cancel, ReceiptPolicy::Record).await
    }

    async fn interrupt(
        &self,
        intent: &TurnIntent,
        cancel: &CancellationToken,
    ) -> Result<Observation, ProviderError> {
        let expected = intent.clone();
        self.disk(move |journal| journal.cancel(&expected)).await?;
        match self.observe(intent, cancel).await? {
            Observation::Pending => (),
            terminal => return Ok(terminal),
        }
        let listing = self.list(cancel).await?;
        let Some(row) = listing.match_title(&intent.title())? else {
            return Ok(Observation::Uncertain);
        };
        let detail = self.detail(&listing, row, intent, cancel).await?;
        detail.check_provider()?;
        if detail.thread.status == ThreadStatus::Running {
            let (run_id, _) = self.verified_thread(&detail, intent).await?;
            self.call(
                ProviderCommand::Interrupt {
                    thread_id: &row.thread_id,
                    run_id,
                },
                cancel,
            )
            .await?;
        }
        self.observe(intent, cancel).await
    }
}

#[cfg(target_os = "linux")]
mod broker;
#[cfg(target_os = "linux")]
mod bundle;
#[cfg(target_os = "linux")]
pub use bundle::VerifiedBundle;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use bundle::stock::{StockCodex, check_stock_codex};
#[cfg(target_os = "linux")]
mod fixture;
#[cfg(target_os = "linux")]
mod offline;
#[cfg(target_os = "linux")]
pub use offline::{OfflineT3Session, fixture_sidecar, offline_sidecar};

#[cfg(test)]
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "../tests/support/labs_runtime.rs"]
mod labs_runtime_tests;
