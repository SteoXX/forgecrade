//! Networkless Invoice authority. Historical journals alone cannot authorize turns.
use super::*;
use crate::{CandidateReview, Module, Oid, Runtime, Turn};
use forgecrade_t3::{
    DispatchVersion, Observation, OfflineCheck, OfflineT3Session, ProviderAdapter, ProviderError,
    T3Adapter, TurnIntent, TurnReceipt,
};
use std::time::Duration;
use tokio::runtime::Handle;

#[cfg(test)]
type AfterJob = Box<dyn Fn(&Plan) + Send + Sync>;
type Peer = T3Adapter<OfflineT3Session>;

// Separate T3 servers avoid a provider queue serializing independent jobs.
// The coordinator still owns one reservation and accounts for both turns.
struct Peers {
    primary: Peer,
    tax: Option<Peer>,
}

impl Peers {
    fn for_role(&self, role: &str) -> &Peer {
        if matches!(role, "tax-1" | "tax-2") {
            self.tax.as_ref().unwrap_or(&self.primary)
        } else {
            &self.primary
        }
    }

    fn shutdown(self, rt: &Handle) -> Result<()> {
        let tax = self
            .tax
            .map(|peer| rt.block_on(peer.into_transport().shutdown()))
            .transpose();
        let primary = rt.block_on(self.primary.into_transport().shutdown());
        tax.and(primary).map_err(|_| InvoiceError::Shutdown)
    }
}

/// One Invoice scheduler bound to a verified synthetic T3 peer.
pub struct OfflineInvoice {
    #[cfg(test)]
    after_job: Option<AfterJob>,
    _temporary: Option<tempfile::TempDir>,
    invoice: Invoice,
    check: OfflineCheck,
    run: Uuid,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    version: u8,
    release: String,
    database: PathBuf,
    workspace: PathBuf,
    bundle: PathBuf,
    seed: Seed,
    #[serde(default)]
    identity: Option<Identity>,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Identity {
    database: (u64, u64),
    workspace: (u64, u64),
    git: (u64, u64),
    namespace: (u64, u64),
}

impl Identity {
    fn read(invoice: &Invoice) -> Result<Self> {
        use std::os::unix::fs::MetadataExt;
        let inode = |path: &Path| -> Result<_> {
            if path.canonicalize()? != path {
                return Err(InvoiceError::Conflict);
            }
            let meta = path.metadata()?;
            Ok((meta.dev(), meta.ino()))
        };
        let namespace = std::fs::metadata("/proc/self/ns/pid")?;
        Ok(Self {
            database: inode(&invoice.database)?,
            workspace: inode(&invoice.workspace)?,
            git: inode(&invoice.workspace.join("repo/.git"))?,
            namespace: (namespace.dev(), namespace.ino()),
        })
    }
}

/// Versions 1 and 2 are observation-only. Version 3 is local preparation.
/// Only the provider journal can grant the first irreversible send.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct JobClaim {
    version: u8,
    #[serde(default)]
    request: Option<forgecrade_t3::RoleRequest>,
    run: Uuid,
    role: String,
    parents: Vec<Oid>,
    input: Oid,
}

fn publish<T: serde::Serialize>(path: &Path, value: &T) -> Result<()> {
    let dir = path.parent().ok_or(InvoiceError::Repository)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut file, value).map_err(|_| InvoiceError::Conflict)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path).map_err(|error| error.error)?;
    std::fs::File::open(dir)?.sync_all()?;
    Ok(())
}

fn read_record<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() > 32768 {
        return Err(InvoiceError::Conflict);
    }
    serde_json::from_slice(&std::fs::read(path)?).map_err(|_| InvoiceError::Conflict)
}

impl Invoice {
    fn prepare_seed(&self, limits: Limits) -> Result<Seed> {
        limits.validate()?;
        if self.snapshot()?.is_some()
            || self
                .workspace
                .join("offline-invoice-v1.json")
                .try_exists()?
        {
            return Err(InvoiceError::Conflict);
        }
        let base_sha = self.repo()?.seed(&|| self.authority())?;
        let run = Uuid::new_v4();
        Ok(Seed {
            at: self.now()?,
            run,
            base_sha,
            graph: Graph::invoice(Some(Runtime::T3)),
            scenario: Scenario::Standard,
            limits: Some(limits),
            runtime: Some(Runtime::T3),
            dispatch_version: Some(2),
            reviewer_lease: Some(true),
            inputs: None,
        })
    }

    fn bind_initial(&self, seed: &Seed, bundle: PathBuf) -> Result<()> {
        self.authority()?;
        publish(
            &self.workspace.join("offline-invoice-v1.json"),
            &Binding {
                version: 2,
                release: "0.1.16".into(),
                database: self.database.clone(),
                workspace: self.workspace.clone(),
                bundle,
                seed: seed.clone(),
                identity: Some(Identity::read(self)?),
            },
        )
    }

    fn install_seed(&self, seed: &Seed, recovery: bool) -> Result<()> {
        if self.repo()?.base()? != seed.base_sha {
            return Err(InvoiceError::Conflict);
        }
        self.update(|current, events| {
            self.authority()?;
            let mut append = Vec::new();
            if current.is_none() {
                append.push(PlanEvent::Planned(seed.clone()));
            } else if !recovery || !matches!(events,[PlanEvent::Planned(prior)] if prior == seed) {
                return Err(InvoiceError::Conflict);
            }
            if recovery {
                append.push(PlanEvent::Controlled {
                    at: self.now()?,
                    command: Control::new(seed.run, crate::ControlAction::Pause),
                });
            }
            Ok(append)
        })?;
        Ok(())
    }

    pub(super) fn observe_delivery(&self, seen: &Plan) -> Result<Plan> {
        if self.binding()?.seed != seen.seed
            || seen.status != Status::Approved
            || !seen
                .decision
                .as_ref()
                .is_some_and(|d| d.choice == Choice::Approve && Some(&d.gate) == seen.gate.as_ref())
        {
            return Err(InvoiceError::Conflict);
        }
        let repo = self.repo()?;
        let _idle = repo.idle_guard()?;
        let sha = repo.deliver_offline(seen, false, &|| Err(InvoiceError::Conflict))?;
        let done = self.update(|current, _| {
            if current != Some(seen) {
                return Err(InvoiceError::Conflict);
            }
            self.authority()?;
            Ok(vec![PlanEvent::Integrated {
                at: self.now()?,
                sha,
            }])
        })?;
        Self::required(&done.events)
    }

    // Only the owner that has joined both supervisors can produce this proof.
    // The atomic file survives an unavailable SQLite writer on the same PID.
    fn reaped_path(&self, run: Uuid, token: u64) -> PathBuf {
        self.workspace.join(format!("{run}-{token}.reaped"))
    }

    fn record_reaped(&self, run: Uuid, token: u64) -> Result<()> {
        publish(
            &self.reaped_path(run, token),
            &(1u8, run, token, std::process::id(), Identity::read(self)?),
        )
    }

    fn owner_gone(&self, plan: &Plan) -> bool {
        let Some(lease) = plan.lease else {
            return false;
        };
        if owner_exited(lease.pid) {
            return true;
        }
        if lease.pid != std::process::id() {
            return false;
        }
        let Ok(identity) = Identity::read(self) else {
            return false;
        };
        read_record::<(u8, Uuid, u64, u32, Identity)>(&self.reaped_path(plan.seed.run, lease.token))
            .is_ok_and(|proof| proof == (1, plan.seed.run, lease.token, lease.pid, identity))
    }

    fn recover_orphan(&self, seen: &Plan) -> Result<()> {
        let Some(lease) = seen.lease else {
            return Ok(());
        };
        if !matches!(seen.status, Status::Reserved | Status::Cancelling) || !self.owner_gone(seen) {
            return Ok(());
        }
        let Ok(binding) = self.binding() else {
            return Ok(());
        };
        if binding.version != 2 || binding.seed != seen.seed {
            return Ok(());
        }
        let repo = self.repo()?;
        let Ok(_git) = repo.idle_guard() else {
            return Ok(());
        };
        let Ok(_runtime) = OfflineT3Session::fence_idle(
            &self.workspace,
            seen.seed.limits.is_some_and(|l| l.concurrency >= 2),
        ) else {
            return Ok(());
        };
        if repo.base().ok() != Some(seen.seed.base_sha)
            || !self.owner_gone(seen)
            || binding.identity != Some(Identity::read(self)?)
        {
            return Ok(());
        }
        self.update(|current, _| {
            if current != Some(seen) {
                return Ok(Vec::new());
            }
            let at = self.now()?;
            let token = lease.token;
            if seen.status == Status::Cancelling {
                return Ok(vec![PlanEvent::Stopped {
                    at,
                    token,
                    reason: StopReason::Cancel,
                }]);
            }
            // Preserve all claims and charges. Only a separate Resume may
            // reclaim the reservation, and prior claims are observation-only.
            let mut append = vec![PlanEvent::Unconfirmed { at, token }];
            if !seen.paused {
                append.push(PlanEvent::Controlled {
                    at,
                    command: Control::new(seen.seed.run, crate::ControlAction::Pause),
                });
            }
            Ok(append)
        })?;
        Ok(())
    }

    /// Complete a previously synced consent without starting any provider.
    ///
    /// # Errors
    /// Returns an error if the original authorized seed cannot be restored.
    pub fn recover_authorization(&self) -> Result<()> {
        let events = journal::load(&self.database)?;
        if !matches!(events.as_slice(), [] | [PlanEvent::Planned(_)]) {
            if let Some(plan) = journal::state(&events)?
                && plan.seed.runtime == Some(Runtime::T3)
            {
                self.recover_orphan(&plan)?;
                if self.authorized_offline() && self.pending_resume()? {
                    self.expire_resume()?;
                }
            }
            return Ok(());
        }
        let Ok(binding) = self.consent() else {
            return Ok(());
        };
        if binding.version == 2
            && events
                .first()
                .is_none_or(|e| matches!(e,PlanEvent::Planned(s) if *s==binding.seed))
        {
            self.install_seed(&binding.seed, true)?;
        }
        Ok(())
    }

    fn expire_resume(&self) -> Result<()> {
        let binding = self.binding()?;
        self.update(|current, events| {
            let plan = current.ok_or(InvoiceError::Conflict)?;
            if plan.seed != binding.seed {
                return Err(InvoiceError::Conflict);
            }
            if !plan.paused && plan.lease.is_none()
                && matches!(plan.status, Status::Running | Status::Reserved)
                && matches!(events.last(), Some(PlanEvent::Controlled { command, .. }) if command.action == crate::ControlAction::Resume)
            {
                let at = self.now()?;
                if let Some(reason) = plan.limit_reason(at, 0) {
                    return Ok(vec![PlanEvent::Limited { at, reason }]);
                }
            }
            Ok(Vec::new())
        })?;
        Ok(())
    }

    fn binding(&self) -> Result<Binding> {
        let binding = self.consent()?;
        if self.snapshot()?.as_ref().map(|plan| &plan.seed) != Some(&binding.seed) {
            return Err(InvoiceError::Conflict);
        }
        Ok(binding)
    }

    fn consent(&self) -> Result<Binding> {
        let file = self.workspace.join("offline-invoice-v1.json");
        let meta = std::fs::symlink_metadata(&file)?;
        if !meta.is_file() || meta.len() > 32768 || self.workspace.canonicalize()? != self.workspace
        {
            return Err(InvoiceError::Conflict);
        }
        let binding: Binding =
            serde_json::from_slice(&std::fs::read(file)?).map_err(|_| InvoiceError::Conflict)?;
        if !matches!(
            (binding.version, &binding.identity),
            (1, None) | (2, Some(_))
        ) || (binding.version == 2 && binding.identity != Some(Identity::read(self)?))
            || binding.release != "0.1.16"
            || binding.database != self.database
            || binding.workspace != self.workspace
            || binding.seed.runtime != Some(Runtime::T3)
        {
            return Err(InvoiceError::Conflict);
        }
        Ok(binding)
    }

    /// Check the private, run-specific consent record without launching a peer.
    pub fn authorized_offline(&self) -> bool {
        self.binding().is_ok()
    }

    // Serialize the short forwarding boundary, never the running turn. An
    // acknowledgement of pause/cancel and the one-use right have one order.
    fn dispatch_fence(&self) -> Result<std::fs::File> {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.workspace.join(".dispatch.lock"))?;
        let until = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(std::fs::TryLockError::WouldBlock) => return Err(InvoiceError::GitBusy),
                Err(std::fs::TryLockError::Error(err)) => return Err(err.into()),
            }
        }
    }

    fn check_owner(&self, run: Uuid, token: u64, granted: bool) -> Result<()> {
        let plan = self.snapshot()?.ok_or(InvoiceError::LeaseLost)?;
        self.lease(&plan, token)?;
        if plan.seed.run != run
            || (plan.paused && !granted)
            || plan.lease.is_none_or(|l| l.pid != std::process::id())
            || plan.limit_reason(self.now()?, 0).is_some()
        {
            return Err(InvoiceError::LeaseLost);
        }
        Ok(())
    }

    fn heartbeat(&self, run: Uuid, token: u64, granted: bool) -> Result<()> {
        self.check_owner(run, token, granted)?;
        self.update(|current, _| {
            let plan = current.ok_or(InvoiceError::LeaseLost)?;
            self.lease(plan, token)?;
            let lease = plan.lease.ok_or(InvoiceError::LeaseLost)?;
            let at = self.now()?;
            if (plan.paused && !granted)
                || plan.seed.run != run
                || lease.pid != std::process::id()
                || plan.lease_expired(at)
            {
                return Err(InvoiceError::LeaseLost);
            }
            Ok(if lease.expires_at.saturating_sub(at) <= LEASE_MS / 2 {
                vec![PlanEvent::Heartbeat { at, token }]
            } else {
                Vec::new()
            })
        })?;
        Ok(())
    }

    fn acquire_dispatch(&self, run: Uuid, token: u64) -> Result<std::fs::File> {
        #[cfg(test)]
        if let Some(wait) = &self.before_grant {
            wait();
        }
        let fence = self.dispatch_fence()?;
        self.check_owner(run, token, false)?;
        Ok(fence)
    }

    /// Pause a failed startup only while the same Resume is still pending.
    ///
    /// # Errors
    /// Refuses unbound runs or an unavailable journal.
    pub fn pause_failed_resume(&self, expected: Control) -> Result<()> {
        let _fence = self.dispatch_fence()?;
        let binding = self.binding()?;
        self.update(|current, events| {
            let plan = current.ok_or(InvoiceError::Conflict)?;
            if plan.seed != binding.seed {
                return Err(InvoiceError::Conflict);
            }
            let Some(PlanEvent::Controlled { command, .. }) = events.last() else {
                return Ok(Vec::new());
            };
            if plan.paused
                || plan.lease.is_some()
                || *command != expected
                || command.run != plan.seed.run
                || command.action != crate::ControlAction::Resume
            {
                return Ok(Vec::new());
            }
            Ok(vec![PlanEvent::Controlled {
                at: self.now()?,
                command: Control::new(plan.seed.run, crate::ControlAction::Pause),
            }])
        })?;
        Ok(())
    }

    /// Reject the exact open gate under local consent. No external runtime is needed.
    ///
    /// # Errors
    /// Refuses unbound runs, stale gates, approval and conflicting replays.
    pub fn reject_offline(&self, decision: Decision) -> Result<Plan> {
        let binding = self.binding()?;
        let change = self.update(|current, _| {
            let plan = current.ok_or(InvoiceError::Conflict)?;
            if decision.choice != Choice::Reject || plan.seed != binding.seed {
                return Err(InvoiceError::Conflict);
            }
            if plan.decision.as_ref() == Some(&decision) {
                return Ok(Vec::new());
            }
            self.authority()?;
            let at = self.now()?;
            if plan.decision.is_some()
                || plan.paused
                || plan.status != Status::AwaitingApproval
                || plan.gate.as_ref() != Some(&decision.gate)
                || at >= decision.gate.expires_at
            {
                return Err(InvoiceError::Conflict);
            }
            Ok(vec![PlanEvent::Decided {
                at,
                decision: decision.clone(),
                snapshot: None,
            }])
        })?;
        Self::required(&change.events)
    }

    /// Record a control for this exact authorized run without starting a peer.
    ///
    /// # Errors
    /// Rejects unbound runs or mismatched controls.
    pub fn control_offline(&self, command: Control) -> Result<Plan> {
        let _fence = self.dispatch_fence()?;
        let binding = self.binding()?;
        self.control_with(command, |plan| {
            if plan.seed == binding.seed {
                Ok(())
            } else {
                Err(InvoiceError::Conflict)
            }
        })
    }
}

pub(super) fn recoverable(plan: &Plan) -> bool {
    plan.status == Status::Reserved
        && plan.hold == Some(crate::Hold::Unconfirmed)
        && plan.lease.is_none()
}

impl OfflineInvoice {
    /// Authorize a fresh desktop profile after staging the pinned bundle.
    ///
    /// # Errors
    /// Refuses adoption and fails closed if the consent record cannot be synced.
    pub fn authorize(
        invoice: Invoice,
        bundle: PathBuf,
        limits: Limits,
        rt: &Handle,
    ) -> Result<Self> {
        Self::authorize_inputs(invoice, bundle, limits, None, rt)
    }

    /// Bind explicit amounts into the immutable seed before first dispatch.
    ///
    /// # Errors
    /// Rejects invalid arithmetic, missing consent and unsupported runtimes.
    pub fn authorize_inputs(
        invoice: Invoice,
        bundle: PathBuf,
        limits: Limits,
        inputs: Option<crate::InvoiceInputs>,
        rt: &Handle,
    ) -> Result<Self> {
        if inputs.is_some_and(|i| !i.valid()) {
            return Err(InvoiceError::Conflict);
        }
        let bundle = bundle.canonicalize()?;
        let check = rt
            .block_on(OfflineCheck::prepare(bundle.clone(), &invoice.cancel))
            .map_err(|_| InvoiceError::ExternalRuntime)?;
        Self::initialize(invoice, check, limits, None, Some(bundle), inputs)
    }

    /// Revalidate the original consent and bundle without issuing a new turn.
    ///
    /// # Errors
    /// Rejects historical journals, changed bindings and unverified tools.
    pub fn reopen(invoice: Invoice, rt: &Handle) -> Result<Self> {
        let binding = invoice.binding()?;
        let check = rt
            .block_on(OfflineCheck::prepare(binding.bundle, &invoice.cancel))
            .map_err(|_error| {
                #[cfg(test)]
                eprintln!(
                    "invoice reopen phase={:?}, reason={}",
                    _error.stage, _error.code
                );
                InvoiceError::ExternalRuntime
            })?;
        if invoice.binding()?.seed != binding.seed {
            return Err(InvoiceError::Conflict);
        }
        Ok(Self {
            invoice,
            run: binding.seed.run,
            check,
            #[cfg(test)]
            after_job: None,
            _temporary: None,
        })
    }

    /// Consolidate completed roles independently of aggregation, gate or terminal status.
    /// No dispatch is possible on this path.
    ///
    /// # Errors
    /// Returns an error when the peer cannot independently confirm the exact turns.
    pub fn consolidate(invoice: &Invoice, rt: &Handle) -> Result<()> {
        if !invoice.authorized_offline() {
            return Ok(());
        }
        let Some(plan) = invoice.snapshot()?.filter(|p| p.lease.is_none()) else {
            return Ok(());
        };
        let dir = invoice.workspace.join("t3-receipts");
        for role in plan
            .reviews
            .iter()
            .map(|r| r.job().name())
            .chain(plan.pending.iter().map(crate::Job::name))
            .chain(std::iter::once("review".to_owned()))
        {
            let prefix = format!("{}-{role}", plan.seed.run);
            if !dir.join(format!("{prefix}.intent")).try_exists()? {
                continue;
            }
            if !dir.join(format!("{prefix}.receipt")).try_exists()?
                || (dir.join(format!("{prefix}.invoice")).try_exists()?
                    && !dir.join(format!("{prefix}.attestation")).try_exists()?)
            {
                return Self::reopen(invoice.clone(), rt)?.verify_turns(rt, &plan);
            }
        }
        Ok(())
    }

    /// Create a new journal and seed, without dispatching a turn.
    ///
    /// # Errors
    /// Refuses unsupported budgets, cancellation and unavailable storage.
    pub fn create(check: OfflineCheck, limits: Limits, cancel: CancellationToken) -> Result<Self> {
        limits.validate()?;
        let state = tempfile::Builder::new()
            .prefix("forgecrade-invoice-")
            .tempdir_in("/tmp")?;
        let invoice = Invoice::open(&state.path().join("plan.sqlite"), state.path())?
            .with_cancellation(cancel);
        Self::initialize(invoice, check, limits, Some(state), None, None)
    }

    fn initialize(
        invoice: Invoice,
        check: OfflineCheck,
        limits: Limits,
        temporary: Option<tempfile::TempDir>,
        bundle: Option<PathBuf>,
        inputs: Option<crate::InvoiceInputs>,
    ) -> Result<Self> {
        let mut seed = invoice.prepare_seed(limits)?;
        seed.inputs = inputs;
        let run = seed.run;
        if let Some(bundle) = bundle {
            invoice.bind_initial(&seed, bundle)?;
        }
        invoice.install_seed(&seed, false)?;
        Ok(Self {
            #[cfg(test)]
            after_job: None,
            _temporary: temporary,
            invoice,
            check,
            run,
        })
    }

    /// Read the validated journal without launching T3.
    ///
    /// # Errors
    /// Rejects inconsistent or unavailable evidence.
    pub fn snapshot(&self) -> Result<Plan> {
        self.invoice
            .snapshot()?
            .filter(|p| p.seed.run == self.run && p.seed.runtime == Some(Runtime::T3))
            .ok_or(InvoiceError::Conflict)
    }

    /// Verify the actual committed objects, including after the peer stops.
    ///
    /// # Errors
    /// Rejects missing or inconsistent objects.
    pub fn diff(&self) -> Result<Option<String>> {
        self.snapshot()?;
        self.invoice.diff()
    }

    /// Journal a scoped control, without granting authority on historical plans.
    ///
    /// # Errors
    /// Refuses a different run, invalid transition or changed payload.
    pub fn control(&self, command: Control) -> Result<Plan> {
        let _fence = self.invoice.dispatch_fence()?;
        let controlled = self.invoice.control_with(command, |plan| {
            if plan.seed.run != self.run || plan.seed.runtime != Some(Runtime::T3) {
                return Err(InvoiceError::Conflict);
            }
            Ok(())
        })?;
        if controlled.status == Status::Cancelling {
            self.invoice.cancel.cancel();
        }
        Ok(controlled)
    }

    fn peers(&self, rt: &Handle, plan: &Plan) -> Result<Peers> {
        let state = &self.invoice.workspace;
        let cancel = &self.invoice.cancel;
        let parallel = plan
            .seed
            .limits
            .is_some_and(|limits| limits.concurrency >= 2)
            && (self._temporary.is_some() || self.invoice.binding()?.version >= 2);
        let primary = rt
            .block_on(self.check.invoice_adapter(state, cancel))
            .map_err(|_| InvoiceError::ExternalRuntime)?;
        let mut peers = Peers { primary, tax: None };
        let setup = rt.block_on(async {
            if parallel {
                peers.tax = Some(self.check.invoice_tax_adapter(state, cancel).await?);
            }
            peers.primary.check_capabilities(cancel).await?;
            if let Some(tax) = &peers.tax {
                tax.check_capabilities(cancel).await?;
            }
            Ok::<_, ProviderError>(())
        });
        if setup.is_err() {
            peers.shutdown(rt)?;
            return Err(InvoiceError::ExternalRuntime);
        }
        Ok(peers)
    }

    /// Reopen the runtime for observation only. The peer must attest all
    /// four original turns, including the independent verdict on this SHA.
    fn verify_turns(&self, rt: &Handle, plan: &Plan) -> Result<()> {
        let cancel = &self.invoice.cancel;
        let peers = self.peers(rt, plan)?;
        let result = (|| {
            let verify = |role: &str, turn: Option<&Turn>, output: &str, parents: &[Oid]| {
                let claim: JobClaim =
                    read_record(&self.invoice.workspace.join(format!("{role}.claim")))?;
                if !matches!(
                    (claim.version, &claim.request),
                    (1, None) | (2 | 3, Some(_))
                ) || claim.role != role
                    || claim.run != self.run
                    || turn.is_some_and(|t| claim.input != t.input_sha)
                    || (turn.is_none() && claim.version != 3)
                    || claim.parents != parents
                {
                    return Err(InvoiceError::Conflict);
                }
                let intent = TurnIntent::new(
                    &format!("{}-{role}", self.run),
                    &claim.input.to_string(),
                    DispatchVersion::Scoped,
                )
                .map_err(|_| InvoiceError::Conflict)?;
                if turn.is_none() {
                    let Some(grant) = peers
                        .for_role(role)
                        .invoice_grant(&intent)
                        .map_err(|_| InvoiceError::Conflict)?
                    else {
                        return Ok(());
                    };
                    crate::verify_role(&journal::load(&self.invoice.database)?, &grant)?;
                    if role != "review" {
                        let job = plan
                            .pending
                            .iter()
                            .find(|job| job.name() == role)
                            .ok_or(InvoiceError::Conflict)?;
                        self.invoice.repo()?.verify_input(job, claim.input)?;
                    }
                }
                let Observation::Completed(receipt) = rt
                    .block_on(peers.for_role(role).inspect_snapshot(&intent, cancel))
                    .map_err(|_| InvoiceError::ExternalRuntime)?
                else {
                    return Err(InvoiceError::Conflict);
                };
                let t = receipt.turn();
                if (receipt.output() != output
                    && !(turn.is_none()
                        && role == "review"
                        && receipt.output() == format!("REJECT {}", claim.input)))
                    || t.input_sha() != claim.input.to_string()
                    || t.started_at() < plan.seed.at
                    || t.completed_at() > self.invoice.now()?
                    || turn.is_some_and(|turn| {
                        t.thread_id() != turn.thread_id
                            || t.worktree() != turn.worktree
                            || t.project_id() != turn.project_id
                            || t.run_id() != turn.run_id
                            || t.started_at() != turn.started_at
                            || t.completed_at() != turn.completed_at
                    })
                {
                    return Err(InvoiceError::Conflict);
                }
                if self._temporary.is_none() {
                    self.invoice.authority()?;
                    if self.invoice.binding()?.seed != plan.seed || self.snapshot()? != *plan {
                        return Err(InvoiceError::Conflict);
                    }
                    let request = if claim.version == 3 {
                        Some(
                            peers
                                .for_role(role)
                                .invoice_grant(&intent)
                                .map_err(|_| InvoiceError::Conflict)?
                                .ok_or(InvoiceError::Conflict)?,
                        )
                    } else {
                        claim.request
                    };
                    let attestation = request
                        .map(|r| {
                            let events = journal::load(&self.invoice.database)?;
                            crate::verify_role(&events, &r)?;
                            let r = crate::completion_authority(&events, &r, t.completed_at())?;
                            r.attest(&receipt, &[]).map_err(|_| InvoiceError::Conflict)
                        })
                        .transpose()?;
                    forgecrade_t3::RoleProof {
                        intent,
                        receipt,
                        attestation,
                    }
                    .attest_completion(&self.invoice.workspace)
                    .map_err(|_| InvoiceError::Conflict)?;
                }
                Ok(())
            };
            // An unconfirmed role cannot justify a gate. It also cannot
            // prevent consolidation of a later, independently verified turn.
            let mut first_error = None;
            let mut observe = |role: &str, turn: Option<&Turn>, output: &str, parents: &[Oid]| {
                if let Err(error) = verify(role, turn, output, parents) {
                    first_error.get_or_insert(error);
                }
            };
            for review in &plan.reviews {
                observe(
                    &review.job().name(),
                    Some(review.turn.as_ref().ok_or(InvoiceError::Conflict)?),
                    &plan.seed.expected(review.task).to_string(),
                    &review.parents,
                );
            }
            let pending = |role: &str| {
                self.invoice
                    .workspace
                    .join("t3-receipts")
                    .join(format!("{}-{role}.intent", plan.seed.run))
                    .try_exists()
            };
            for job in &plan.pending {
                let role = job.name();
                if pending(&role)? {
                    observe(
                        &role,
                        None,
                        &plan.seed.expected(job.task).to_string(),
                        &job.parents,
                    );
                }
            }
            if let Some(candidate) = &plan.candidate {
                let verdict = if candidate.pass { "APPROVE" } else { "REJECT" };
                observe(
                    "review",
                    Some(&candidate.turn),
                    &format!("{verdict} {}", candidate.sha),
                    &[],
                );
            } else if pending("review")? {
                let total = plan
                    .reviews
                    .last()
                    .filter(|r| r.task == Module::Total)
                    .ok_or(InvoiceError::Conflict)?;
                observe("review", None, &format!("APPROVE {}", total.sha), &[]);
            }
            first_error.map_or(Ok(()), Err)
        })();
        peers.shutdown(rt)?;
        result
    }

    /// Decide the exact reviewed candidate. A repeated approval may observe
    /// an existing reference, but never attempts a second publication.
    ///
    /// # Errors
    /// Refuses expired gates, changes of scope or unverifiable evidence.
    pub fn decide(&self, rt: &Handle, decision: Decision) -> Result<Plan> {
        let seen = self.snapshot()?;
        if let Some(recorded) = &seen.decision {
            if recorded != &decision {
                return Err(InvoiceError::Conflict);
            }
            if seen.status != Status::Approved {
                return Ok(seen);
            }
        } else if seen.status != Status::AwaitingApproval
            || seen.paused
            || seen.gate.as_ref() != Some(&decision.gate)
            || self.invoice.now()? >= decision.gate.expires_at
        {
            return Err(InvoiceError::Conflict);
        }
        let repo = self.invoice.repo()?;
        if decision.choice == Choice::Approve {
            self.invoice.authority()?;
            if !seen.candidate.as_ref().is_some_and(|c| c.pass) {
                return Err(InvoiceError::Conflict);
            }
            self.verify_turns(rt, &seen)?;
            repo.diff(&seen)?;
        }
        let change = self.invoice.update(|current, _| {
            if current != Some(&seen) {
                return Err(InvoiceError::Conflict);
            }
            if seen.decision.is_some() {
                return Ok(Vec::new());
            }
            self.invoice.authority()?;
            Ok(vec![PlanEvent::Decided {
                at: self.invoice.now()?,
                decision: decision.clone(),
                snapshot: None,
            }])
        })?;
        let approved = Invoice::required(&change.events)?;
        if approved.status != Status::Approved {
            return Ok(approved);
        }
        let guard = || {
            self.invoice.authority()?;
            if self.invoice.now()? >= decision.gate.expires_at || self.snapshot()? != approved {
                return Err(InvoiceError::Conflict);
            }
            Ok(())
        };
        let sha = repo.deliver_offline(&approved, change.appended, &guard)?;
        let done = self.invoice.update(|current, _| {
            if current != Some(&approved) {
                return Err(InvoiceError::Conflict);
            }
            Ok(vec![PlanEvent::Integrated {
                at: self.invoice.now()?,
                sha,
            }])
        })?;
        Invoice::required(&done.events)
    }

    /// Execute reserved DAG jobs and the separate candidate review. Call on
    /// a blocking worker, with the runtime used for networkless RPC.
    ///
    /// # Errors
    /// A failed observation leaves its durable reservation fenced.
    pub fn drive(&self, rt: &Handle) -> Result<Plan> {
        self.execute(rt, None)
    }

    /// Continue a durable resume after a confirmed stop. Existing role
    /// claims are observed only, even when a receipt was lost.
    ///
    /// # Errors
    /// Refuses unbound or unverifiable runs.
    pub fn resume(&self, rt: &Handle) -> Result<Plan> {
        let Some(expected) = self.invoice.pending_resume_command()? else {
            return self.snapshot();
        };
        self.resume_for(rt, expected)
    }

    /// Resume only the command that originally started this worker.
    ///
    /// # Errors
    /// Returns storage, authorization or execution failures for that run.
    pub fn resume_for(&self, rt: &Handle, expected: Control) -> Result<Plan> {
        self.invoice.expire_resume()?;
        if self.invoice.pending_resume_command()? != Some(expected) {
            return self.snapshot();
        }
        self.execute(rt, Some(expected))
    }

    fn execute(&self, rt: &Handle, resuming: Option<Control>) -> Result<Plan> {
        let invoice = &self.invoice;
        let current = self.snapshot()?;
        if (current.status != Status::Running && !(resuming.is_some() && recoverable(&current)))
            || current.paused
        {
            return Ok(current);
        }
        invoice.authority()?;
        let peers = self.peers(rt, &current)?;
        let mut owned = None;
        let result = self.waves(rt, &peers, &mut owned, resuming);
        peers.shutdown(rt)?;
        if let Some(token) = owned {
            invoice.record_reaped(self.run, token)?;
        }
        // The child and broker have both been reaped. Only this owner
        // can turn its in-flight cancellation into a confirmed stop.
        let final_state = invoice.update(|current, _| {
            let live = current.ok_or(InvoiceError::Conflict)?;
            if live.seed.run != self.run {
                return Err(InvoiceError::Conflict);
            }
            let Some(token) = owned else {
                return Ok(Vec::new());
            };
            if !live.lease.is_some_and(|lease| lease.token == token) {
                return Ok(Vec::new());
            }
            if live.status == Status::Reserved {
                // A reaped peer proves cessation, never the outcome of an in-flight turn.
                let at = invoice.now()?;
                let mut stopped = vec![PlanEvent::Unconfirmed { at, token }];
                if let Some(reason) = live.limit_reason(at, 0) {
                    stopped.push(PlanEvent::Limited { at, reason });
                }
                return Ok(stopped);
            }
            if live.status != Status::Cancelling {
                return Err(InvoiceError::LeaseLost);
            }
            Ok(vec![PlanEvent::Stopped {
                at: invoice.now()?,
                token,
                reason: StopReason::Cancel,
            }])
        })?;
        if final_state.appended {
            return Invoice::required(&final_state.events);
        }
        result
    }

    fn waves(
        &self,
        rt: &Handle,
        peers: &Peers,
        owned: &mut Option<u64>,
        resuming: Option<Control>,
    ) -> Result<Plan> {
        let invoice = &self.invoice;
        let repo = invoice.repo()?;
        loop {
            let seen = self.snapshot()?;
            if (seen.status != Status::Running && !recoverable(&seen)) || seen.paused {
                return Ok(seen);
            }
            for previous in &seen.reviews {
                let mut actual = repo.review(&seen, &previous.job())?;
                actual.turn = previous.turn.clone();
                if actual != *previous {
                    return Err(InvoiceError::Repository);
                }
            }
            let reserved = invoice.update(|current, events| {
                invoice.authority()?;
                if owned.is_none() && let Some(expected) = resuming
                    && !matches!(events.last(), Some(PlanEvent::Controlled { command, .. }) if *command == expected) {
                    return Err(InvoiceError::Conflict);
                }
                if current != Some(&seen) {
                    return Err(InvoiceError::Conflict);
                }
                let at = invoice.now()?;
                if recoverable(&seen) {
                    if let Some(reason) = seen.limit_reason(at, 0) {
                        return Ok(vec![PlanEvent::Limited { at, reason }]);
                    }
                    return Ok(vec![PlanEvent::Reclaimed {
                        at,
                        lease: Lease {
                            token: next(events),
                            pid: std::process::id(),
                        },
                    }]);
                }
                let jobs = seen.next_wave()?;
                let reviewer = seen.needs_reviewer()?;
                let lease = Lease {
                    token: next(events),
                    pid: std::process::id(),
                };
                Ok(vec![if let Some(reason) =
                    seen.limit_reason(at, jobs.len() + usize::from(reviewer))
                {
                    PlanEvent::Limited { at, reason }
                } else if reviewer {
                    PlanEvent::CandidateReserved { at, lease }
                } else if jobs.is_empty() {
                    PlanEvent::Requested {
                        at,
                        gate: seen.approval(Uuid::new_v4(), at)?,
                    }
                } else {
                    PlanEvent::Reserved {
                        at,
                        jobs,
                        lease: Some(lease),
                    }
                }])
            })?;
            let plan = Invoice::required(&reserved.events)?;
            let Some(lease) = plan.lease else {
                return Ok(plan);
            };
            let token = lease.token;
            *owned = Some(token);
            let guard = || {
                invoice.live_lease(&plan, token)?;
                if self.snapshot()?.paused {
                    return Err(InvoiceError::LeaseLost);
                }
                Ok(())
            };
            let mut reviews = Vec::new();
            let mut prepared = Vec::new();
            for job in &plan.pending {
                guard()?;
                let role = job.name();
                let file = invoice.workspace.join(format!("{role}.claim"));
                let prior = file.try_exists()?;
                let input = if prior {
                    let claim: JobClaim = read_record(&file)?;
                    if !matches!(
                        (claim.version, &claim.request),
                        (1, None) | (2 | 3, Some(_))
                    ) || claim.run != self.run
                        || claim.role != role
                        || claim.parents != job.parents
                    {
                        return Err(InvoiceError::Conflict);
                    }
                    if claim.version == 3 {
                        let intent = claim
                            .request
                            .as_ref()
                            .ok_or(InvoiceError::Conflict)?
                            .intent();
                        if peers
                            .for_role(&role)
                            .invoice_grant(intent)
                            .map_err(|_| InvoiceError::Conflict)?
                            .is_none()
                        {
                            repo.prepare_offline(job, &guard)?;
                            if repo.head(job)? != claim.input {
                                return Err(InvoiceError::Conflict);
                            }
                        }
                    }
                    claim.input
                } else {
                    repo.prepare_offline(job, &guard)?;
                    let input = repo.head(job)?;
                    guard()?;
                    publish(
                        &file,
                        &JobClaim {
                            version: 3,
                            request: Some(plan.role_request(&role, input)?),
                            run: self.run,
                            role: role.clone(),
                            parents: job.parents.clone(),
                            input,
                        },
                    )?;
                    input
                };
                prepared.push((job, role, input, prior));
            }
            // Git preparation and commits remain serialized. Drain both
            // independent provider jobs before committing in graph order.
            let dispatch = |(_, role, input, prior): &(&crate::Job, String, Oid, bool)| {
                guard()?;
                self.turn(rt, peers.for_role(role), &plan, role, *input, *prior)
            };
            let results = match prepared.as_slice() {
                [] => Vec::new(),
                [single] => vec![dispatch(single)?],
                [first, second] if plan.seed.limits.is_some_and(|l| l.concurrency >= 2) => {
                    std::thread::scope(|scope| {
                        let left =
                            std::thread::Builder::new().spawn_scoped(scope, || dispatch(first))?;
                        let right = dispatch(second);
                        let left = left.join().map_err(|_| InvoiceError::Shutdown)??;
                        Ok::<_, InvoiceError>(vec![left, right?])
                    })?
                }
                _ => return Err(InvoiceError::Conflict),
            };
            for ((job, role, input, _), (answer, turn)) in prepared.into_iter().zip(results) {
                let value = answer
                    .parse::<u16>()
                    .map_err(|_| InvoiceError::Repository)?;
                if reviews
                    .iter()
                    .chain(&plan.reviews)
                    .any(|r: &crate::model::Review| {
                        r.turn.as_ref().is_some_and(|t| {
                            t.thread_id == turn.thread_id || t.worktree == turn.worktree
                        })
                    })
                {
                    return Err(InvoiceError::Conflict);
                }
                guard()?;
                if repo.head(job)? == input {
                    repo.commit(&plan, job, value, &guard)?;
                }
                let mut review = repo.review(&plan, job)?;
                if !review.passed()?
                    || value != plan.seed.expected(job.task)
                    || repo.parent(review.sha)? != input
                {
                    return Err(InvoiceError::Repository);
                }
                review.turn = Some(turn);
                let proof = invoice.workspace.join(format!("{role}.verified"));
                if proof.try_exists()? {
                    if read_record::<crate::model::Review>(&proof)? != review {
                        return Err(InvoiceError::Conflict);
                    }
                } else {
                    publish(&proof, &review)?;
                }
                reviews.push(review);
                #[cfg(test)]
                if let Some(callback) = &self.after_job {
                    callback(&plan);
                }
            }
            let candidate = if plan.pending.is_empty() {
                let sha = plan
                    .reviews
                    .iter()
                    .rev()
                    .find(|r| r.task == Module::Total)
                    .ok_or(InvoiceError::Conflict)?
                    .sha;
                let file = invoice.workspace.join("review.claim");
                let prior = file.try_exists()?;
                if prior {
                    let claim: JobClaim = read_record(&file)?;
                    if !matches!(
                        (claim.version, &claim.request),
                        (1, None) | (2 | 3, Some(_))
                    ) || claim.run != self.run
                        || claim.role != "review"
                        || claim.input != sha
                        || !claim.parents.is_empty()
                    {
                        return Err(InvoiceError::Conflict);
                    }
                } else {
                    guard()?;
                    publish(
                        &file,
                        &JobClaim {
                            version: 3,
                            request: Some(plan.role_request("review", sha)?),
                            run: self.run,
                            role: "review".into(),
                            input: sha,
                            parents: vec![],
                        },
                    )?;
                }
                let (answer, turn) = self.turn(rt, &peers.primary, &plan, "review", sha, prior)?;
                if plan.reviews.iter().any(|r| {
                    r.turn.as_ref().is_some_and(|t| {
                        t.thread_id == turn.thread_id || t.worktree == turn.worktree
                    })
                }) {
                    return Err(InvoiceError::Conflict);
                }
                let pass = answer == format!("APPROVE {sha}");
                if !pass && answer != format!("REJECT {sha}") {
                    return Err(InvoiceError::Conflict);
                }
                Some(CandidateReview {
                    sha,
                    tests: "invoice-arithmetic".to_owned(),
                    pass,
                    turn,
                })
            } else {
                None
            };
            invoice.update(|current, _| {
                let live = current.ok_or(InvoiceError::Conflict)?;
                invoice.lease(live, token)?;
                if live.seed != plan.seed || live.pending != plan.pending {
                    return Err(InvoiceError::Conflict);
                }
                let at = invoice.now()?;
                Ok(vec![if let Some(review) = candidate {
                    PlanEvent::CandidateReviewed { at, review }
                } else {
                    PlanEvent::Reviewed { at, reviews }
                }])
            })?;
        }
    }

    fn turn(
        &self,
        rt: &Handle,
        peer: &Peer,
        plan: &Plan,
        role: &str,
        input: Oid,
        prior: bool,
    ) -> Result<(String, Turn)> {
        let invoice = &self.invoice;
        let token = plan.lease.ok_or(InvoiceError::LeaseLost)?.token;
        let intent = TurnIntent::new(
            &format!("{}-{role}", self.run),
            &input.to_string(),
            DispatchVersion::Scoped,
        )
        .map_err(|_| InvoiceError::Conflict)?;
        let claim: JobClaim = read_record(&invoice.workspace.join(format!("{role}.claim")))?;
        if let Some(request) = &claim.request {
            crate::verify_role(&journal::load(&invoice.database)?, request)?;
            if request.intent() != &intent
                || (!prior && request != &plan.role_request(role, input)?)
            {
                return Err(InvoiceError::Conflict);
            }
        }
        let granted = peer
            .invoice_grant(&intent)
            .map_err(|_| InvoiceError::Conflict)?;
        let observe = granted.is_some() || (prior && claim.version < 3);
        let request = if observe {
            granted.or(claim.request)
        } else {
            if claim.version != 3 {
                return Err(InvoiceError::Conflict);
            }
            Some(plan.role_request(role, input)?)
        };
        if let Some(record) = &request {
            crate::verify_role(&journal::load(&invoice.database)?, record)?;
            if record.intent() != &intent {
                return Err(InvoiceError::Conflict);
            }
        }
        let child = invoice.cancel.child_token();
        let cancel = &child;
        let receipt: TurnReceipt = std::thread::scope(|scope| {
            let (done, wait) = std::sync::mpsc::channel::<()>();
            let active_intent = &intent;
            let monitor = std::thread::Builder::new().spawn_scoped(scope, move || {
                while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                    wait.recv_timeout(Duration::from_secs(1))
                {
                    let granted = peer
                        .invoice_grant(active_intent)
                        .is_ok_and(|r| r.is_some_and(|r| r.lease().token() == token));
                    if invoice.heartbeat(self.run, token, granted).is_err() {
                        cancel.cancel();
                        break;
                    }
                }
            })?;
            let result = rt.block_on(async {
                if observe {
                    return match peer.inspect_snapshot(&intent, cancel).await? {
                        Observation::Completed(receipt) => Ok(receipt),
                        _ => Err(ProviderError::Expired),
                    };
                }
                let coordinator = invoice.clone();
                let run = self.run;
                let mut result = peer
                    .start_invoice(
                        request.clone().ok_or(ProviderError::Scope)?,
                        cancel,
                        move || {
                            coordinator
                                .acquire_dispatch(run, token)
                                .map_err(|_| ProviderError::Cancelled)
                        },
                    )
                    .await?;
                loop {
                    match result {
                        Observation::Completed(receipt) => break Ok::<_, ProviderError>(receipt),
                        Observation::Stopped => break Err(ProviderError::Cancelled),
                        Observation::Pending | Observation::Uncertain => {}
                    }
                    invoice
                        .check_owner(self.run, token, true)
                        .map_err(|_| ProviderError::Cancelled)?;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    result = peer.observe(&intent, cancel).await?;
                }
            });
            drop(done);
            monitor.join().map_err(|_| InvoiceError::Shutdown)?;
            result.map_err(|_| InvoiceError::ExternalRuntime)
        })?;
        let t = receipt.turn();
        if t.input_sha() != input.to_string()
            || t.started_at() < plan.seed.at
            || t.completed_at() > invoice.now()?
        {
            return Err(InvoiceError::Conflict);
        }
        if let Some(request) = request {
            let request = crate::completion_authority(
                &journal::load(&invoice.database)?,
                &request,
                t.completed_at(),
            )?;
            let attestation = Some(
                request
                    .attest(&receipt, &[])
                    .map_err(|_| InvoiceError::Conflict)?,
            );
            if !prior || self._temporary.is_none() {
                if prior {
                    invoice.authority()?;
                    if invoice.binding()?.seed != plan.seed {
                        return Err(InvoiceError::Conflict);
                    }
                }
                forgecrade_t3::RoleProof {
                    intent,
                    receipt: receipt.clone(),
                    attestation,
                }
                .attest_completion(&invoice.workspace)
                .map_err(|_| InvoiceError::Conflict)?;
            }
        }
        Ok((
            receipt.output().to_owned(),
            Turn {
                project_id: t.project_id().into(),
                thread_id: t.thread_id().into(),
                run_id: t.run_id().into(),
                worktree: t.worktree().into(),
                input_sha: input,
                started_at: t.started_at(),
                completed_at: t.completed_at(),
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires verified T3 0.1.16, adjacent sidecar and Linux sandbox"]
    async fn one_original_turn_survives_both_atomic_install_boundaries() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let bundle = std::env::var_os("FORGECRADE_TEST_T3_BUNDLE").expect("bundle");
        tokio::task::spawn_blocking(move || {
            let rt = Handle::current();
            let temp = tempfile::tempdir().unwrap();
            let area = temp.path().join("invoice");
            let open = || Invoice::open(&temp.path().join("db"), &area).unwrap();
            let mut first = OfflineInvoice::authorize(
                open(),
                bundle.into(),
                Limits {
                    concurrency: 1,
                    turns: 1,
                    ..Limits::default()
                },
                &rt,
            )
            .unwrap();
            let run = first.run;
            let file = area.join("net-1/net.txt");
            let receipt = area
                .join("t3-receipts")
                .join(format!("{run}-net-1.receipt"));
            let observed = receipt.clone();
            let controller = open();
            let boundaries = AtomicUsize::new(0);
            first.invoice.before_git = Some(Arc::new(move || {
                // Receipt retained, commit entry, then the synced private file.
                if observed.is_file() && boundaries.fetch_add(1, Ordering::SeqCst) == 2 {
                    controller
                        .control_offline(Control::new(run, crate::ControlAction::Pause))
                        .unwrap();
                }
            }));
            let held = first.drive(&rt).unwrap();
            assert!(held.paused && recoverable(&held) && !file.exists());
            let original = std::fs::read(&receipt).unwrap();
            drop(first);
            open()
                .control_offline(Control::new(run, crate::ControlAction::Resume))
                .unwrap();
            let mut second = OfflineInvoice::reopen(open(), &rt).unwrap();
            let installed = file.clone();
            let controller = open();
            second.invoice.before_git = Some(Arc::new(move || {
                if installed.exists() {
                    controller
                        .control_offline(Control::new(run, crate::ControlAction::Pause))
                        .unwrap();
                }
            }));
            let held = second.resume(&rt).unwrap();
            assert!(held.paused && recoverable(&held));
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "100\n");
            assert_eq!(
                open().repo().unwrap().head(&held.pending[0]).unwrap(),
                held.seed.base_sha
            );
            drop(second);
            open()
                .control_offline(Control::new(run, crate::ControlAction::Resume))
                .unwrap();
            let done = OfflineInvoice::reopen(open(), &rt)
                .unwrap()
                .resume(&rt)
                .unwrap();
            assert_eq!(done.status, Status::BudgetExhausted);
            assert_eq!((done.turns, done.reviews.len()), (1, 1));
            assert_eq!(
                open().repo().unwrap().parent(done.reviews[0].sha).unwrap(),
                done.seed.base_sha
            );
            assert_eq!(std::fs::read(&receipt).unwrap(), original);
            assert_eq!(
                std::fs::read_dir(area.join("t3-receipts"))
                    .unwrap()
                    .flatten()
                    .filter(|f| f.path().extension().is_some_and(|e| e == "intent"))
                    .count(),
                1
            );
        })
        .await
        .unwrap();
    }

    #[test]
    fn exact_write_and_staged_index_recover_one_commit_on_original_charge() {
        for cut in [2, 3, 4] {
            let dir = tempfile::tempdir().unwrap();
            let engine = Invoice::open(&dir.path().join("db"), dir.path()).unwrap();
            let seed = engine
                .prepare_seed(Limits {
                    concurrency: 1,
                    ..Limits::default()
                })
                .unwrap();
            engine.install_seed(&seed, false).unwrap();
            let events = engine
                .update(|p, events| {
                    Ok(vec![PlanEvent::Reserved {
                        at: engine.now()?,
                        jobs: p.unwrap().next_wave()?,
                        lease: Some(Lease {
                            pid: std::process::id(),
                            token: next(events),
                        }),
                    }])
                })
                .unwrap()
                .events;
            let plan = Invoice::required(&events).unwrap();
            let job = &plan.pending[0];
            let value = plan.seed.expected(job.task);
            let repo = engine.repo().unwrap();
            repo.prepare_offline(job, &|| Ok(())).unwrap();
            let parent = repo.head(job).unwrap();
            let calls = std::cell::Cell::new(0);
            let interrupted = repo.commit(&plan, job, value, &|| {
                calls.set(calls.get() + 1);
                if calls.get() == cut {
                    Err(InvoiceError::LeaseLost)
                } else {
                    Ok(())
                }
            });
            assert!(matches!(interrupted, Err(InvoiceError::LeaseLost)));
            let recovered = engine.repo().unwrap();
            assert_eq!(recovered.head(job).unwrap(), parent);
            let output = dir.path().join(job.name()).join("net.txt");
            if cut == 2 {
                assert!(!output.exists());
                std::fs::write(&output, b"").unwrap();
                assert!(recovered.commit(&plan, job, value, &|| Ok(())).is_err());
                assert_eq!(std::fs::read(&output).unwrap(), b"");
                std::fs::remove_file(output).unwrap();
            } else {
                assert_eq!(
                    std::fs::read_to_string(output).unwrap(),
                    format!("{value}\n")
                );
            }
            assert!(recovered.commit(&plan, job, value + 1, &|| Ok(())).is_err());
            recovered.commit(&plan, job, value, &|| Ok(())).unwrap();
            let proof = recovered.review(&plan, job).unwrap();
            assert!(proof.passed().unwrap());
            assert_eq!(recovered.parent(proof.sha).unwrap(), parent);
            assert_eq!(engine.snapshot().unwrap().unwrap().turns, 1);
        }
    }

    #[test]
    fn sudden_exit_before_dispatch_requires_both_fences_for_late_cancel() {
        for cancel_first in [false, true] {
            let state = tempfile::tempdir().unwrap();
            let open = || Invoice::open(&state.path().join("plan.sqlite"), state.path()).unwrap();
            let invoice = open();
            let seed = invoice.prepare_seed(Limits::default()).unwrap();
            invoice
                .bind_initial(&seed, state.path().join("absent"))
                .unwrap();
            invoice.install_seed(&seed, false).unwrap();
            std::fs::create_dir(state.path().join("t3-runtime")).unwrap();
            std::fs::File::create(state.path().join("t3-runtime/forgecrade.lock")).unwrap();
            let mut child = std::process::Command::new("sleep")
                .arg("30")
                .spawn()
                .unwrap();
            invoice
                .update(|current, events| {
                    Ok(vec![PlanEvent::Reserved {
                        at: invoice.now()?,
                        jobs: current.unwrap().next_wave()?,
                        lease: Some(Lease {
                            pid: child.id(),
                            token: next(events),
                        }),
                    }])
                })
                .unwrap();
            let cancel = Control::new(seed.run, crate::ControlAction::Cancel);
            if cancel_first {
                invoice.control_offline(cancel).unwrap();
            }
            let reserved = invoice.snapshot().unwrap();
            open().recover_authorization().unwrap();
            assert_eq!(open().snapshot().unwrap(), reserved);
            child.kill().unwrap();
            child.wait().unwrap();
            // A parallel reservation requires proof for both supervisors.
            open().recover_authorization().unwrap();
            assert_eq!(open().snapshot().unwrap(), reserved);
            std::fs::create_dir(state.path().join("t3-runtime-tax")).unwrap();
            std::fs::File::create(state.path().join("t3-runtime-tax/forgecrade.lock")).unwrap();
            let runtime = OfflineT3Session::fence_idle(state.path(), true).unwrap();
            open().recover_authorization().unwrap();
            assert_eq!(open().snapshot().unwrap(), reserved);
            drop(runtime);
            let git = invoice.repo().unwrap().idle_guard().unwrap();
            open().recover_authorization().unwrap();
            assert_eq!(open().snapshot().unwrap(), reserved);
            drop(git);
            open().recover_authorization().unwrap();
            if !cancel_first {
                let held = open().snapshot().unwrap().unwrap();
                assert!(recoverable(&held) && held.paused);
                assert_eq!(held.pending, reserved.unwrap().pending);
                open().control_offline(cancel).unwrap();
            }
            let stopped = open().snapshot().unwrap().unwrap();
            assert_eq!(stopped.status, Status::Cancelled);
            assert_eq!(stopped.turns, 2);
            open().recover_authorization().unwrap();
            assert_eq!(open().snapshot().unwrap(), Some(stopped));
        }
    }

    #[test]
    fn renewal_requires_active_token_and_never_extends_global_budget() {
        use std::sync::atomic::{AtomicU64, Ordering};
        let root = tempfile::tempdir().unwrap();
        let now = Arc::new(AtomicU64::new(10_000));
        let clock = now.clone();
        let invoice =
            Invoice::with_clock(&root.path().join("plan.sqlite"), root.path(), move || {
                Ok(clock.load(Ordering::SeqCst))
            })
            .unwrap();
        let seed = invoice
            .prepare_seed(Limits {
                duration_ms: 10_000,
                ..Limits::default()
            })
            .unwrap();
        invoice
            .bind_initial(&seed, root.path().join("bundle"))
            .unwrap();
        invoice.install_seed(&seed, false).unwrap();
        let events = invoice
            .update(|plan, events| {
                Ok(vec![PlanEvent::Reserved {
                    at: invoice.now()?,
                    jobs: plan.unwrap().next_wave()?,
                    lease: Some(Lease {
                        pid: std::process::id(),
                        token: next(events),
                    }),
                }])
            })
            .unwrap()
            .events;
        let reserved = Invoice::required(&events).unwrap();
        let token = reserved.lease.unwrap().token;
        let request = reserved.role_request("net-1", seed.base_sha).unwrap();
        now.store(15_000, Ordering::SeqCst);
        assert!(invoice.heartbeat(seed.run, token + 1, false).is_err());
        assert!(invoice.heartbeat(Uuid::new_v4(), token, false).is_err());
        invoice.heartbeat(seed.run, token, false).unwrap();
        let renewed = journal::load(&invoice.database).unwrap();
        let completed = crate::completion_authority(&renewed, &request, 19_000).unwrap();
        assert_eq!(completed.lease().expires_at(), 20_000);
        assert!(crate::verify_role(&events, &completed).is_err());
        crate::verify_role(&renewed, &completed).unwrap();
        assert!(crate::completion_authority(&renewed, &request, 20_000).is_err());
        now.store(19_100, Ordering::SeqCst);
        invoice
            .control_offline(Control::new(seed.run, crate::ControlAction::Pause))
            .unwrap();
        assert!(invoice.heartbeat(seed.run, token, false).is_err());
        invoice
            .control_offline(Control::new(seed.run, crate::ControlAction::Resume))
            .unwrap();
        now.store(20_000, Ordering::SeqCst);
        assert!(invoice.heartbeat(seed.run, token, false).is_err());
    }

    #[test]
    fn reaped_owner_recovers_same_pid_after_busy_finalization() {
        use forgecrade_persistence::{Store, TaskCommand};
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("plan.sqlite");
        let open = || Invoice::open(&db, root.path()).unwrap();
        let invoice = open();
        let seed = invoice.prepare_seed(Limits::default()).unwrap();
        invoice
            .bind_initial(&seed, root.path().join("bundle"))
            .unwrap();
        invoice.install_seed(&seed, false).unwrap();
        for dir in ["t3-runtime", "t3-runtime-tax"] {
            std::fs::create_dir(root.path().join(dir)).unwrap();
            std::fs::File::create(root.path().join(dir).join("forgecrade.lock")).unwrap();
        }
        invoice
            .update(|plan, events| {
                Ok(vec![PlanEvent::Reserved {
                    at: invoice.now()?,
                    jobs: plan.unwrap().next_wave()?,
                    lease: Some(Lease {
                        pid: std::process::id(),
                        token: next(events),
                    }),
                }])
            })
            .unwrap();
        let cancelling = invoice
            .control_offline(Control::new(seed.run, crate::ControlAction::Cancel))
            .unwrap();
        let token = cancelling.lease.unwrap().token;
        invoice.record_reaped(seed.run, token + 1).unwrap();
        assert_eq!(open().reconcile().unwrap(), Some(cancelling.clone()));
        let mut writer = Store::open(&db).unwrap();
        let held = writer.task_command(&TaskCommand::Register { key: "hold-writer" }, 1, |_| {
            invoice.record_reaped(seed.run, token).unwrap();
            assert!(matches!(
                invoice.update(|_, _| Ok(vec![])),
                Err(InvoiceError::Store(StoreError::Busy))
            ));
            Err(StoreError::Conflict("release"))
        });
        assert!(matches!(held, Err(StoreError::Conflict("release"))));
        let stopped = open().reconcile().unwrap().unwrap();
        assert_eq!(stopped.status, Status::Cancelled);
        assert!(stopped.lease.is_none());
        assert_eq!(stopped.turns, 2);
        assert_eq!(open().reconcile().unwrap(), Some(stopped));
    }

    #[test]
    fn failed_preflight_cannot_compensate_a_newer_resume() {
        use crate::ControlAction::{Pause, Resume};
        let state = tempfile::tempdir().unwrap();
        let invoice = Invoice::open(&state.path().join("db"), state.path()).unwrap();
        let seed = invoice.prepare_seed(Limits::default()).unwrap();
        invoice
            .bind_initial(&seed, state.path().join("absent"))
            .unwrap();
        invoice.recover_authorization().unwrap();
        let first = Control::new(seed.run, Resume);
        let second = Control::new(seed.run, Resume);
        invoice.control_offline(first).unwrap();
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                assert_eq!(invoice.pending_resume_command().unwrap(), Some(first));
                barrier.wait();
                barrier.wait();
                invoice.pause_failed_resume(first).unwrap();
            });
            barrier.wait();
            invoice
                .control_offline(Control::new(seed.run, Pause))
                .unwrap();
            invoice.control_offline(second).unwrap();
            barrier.wait();
            worker.join().unwrap();
        });
        assert_eq!(invoice.pending_resume_command().unwrap(), Some(second));
        invoice.pause_failed_resume(second).unwrap();
        assert!(invoice.snapshot().unwrap().unwrap().paused);
    }

    #[test]
    fn expired_resume_is_terminal_even_across_reopen_without_tools() {
        use std::sync::atomic::{AtomicU64, Ordering};
        for (restart, reserved) in [(true, true), (true, false), (false, true), (false, false)] {
            let state = tempfile::tempdir().unwrap();
            let clock = Arc::new(AtomicU64::new(system_time().unwrap()));
            let open = || {
                let clock = clock.clone();
                Invoice::with_clock(&state.path().join("db"), state.path(), move || {
                    Ok(clock.load(Ordering::SeqCst))
                })
                .unwrap()
            };
            let engine = open();
            let limits = Limits::default();
            let seed = engine.prepare_seed(limits).unwrap();
            engine
                .bind_initial(&seed, state.path().join("absent"))
                .unwrap();
            if reserved {
                engine.install_seed(&seed, false).unwrap();
                engine
                    .update(|current, events| {
                        let token = next(events);
                        let at = engine.now()?;
                        Ok(vec![
                            PlanEvent::Reserved {
                                at,
                                jobs: current.unwrap().next_wave()?,
                                lease: Some(Lease {
                                    token,
                                    pid: std::process::id(),
                                }),
                            },
                            PlanEvent::Unconfirmed { at, token },
                            PlanEvent::Controlled {
                                at,
                                command: Control::new(seed.run, crate::ControlAction::Pause),
                            },
                        ])
                    })
                    .unwrap();
            } else {
                engine.recover_authorization().unwrap();
            }
            let resume = Control::new(seed.run, crate::ControlAction::Resume);
            if restart {
                engine.control_offline(resume).unwrap();
            }
            clock.fetch_add(limits.duration_ms, Ordering::SeqCst);
            if !restart {
                engine.control_offline(resume).unwrap();
            }
            open().recover_authorization().unwrap();
            let done = open().snapshot().unwrap().unwrap();
            assert_eq!(done.status, Status::BudgetExhausted);
            assert_eq!(done.limit, Some(crate::BudgetLimit::Duration));
            assert_eq!(done.turns, if reserved { 2 } else { 0 });
            assert!(done.lease.is_none() && !done.paused);
            assert_eq!(open().control_offline(resume).unwrap(), done);
            assert!(!open().pending_resume().unwrap());
        }
    }

    #[test]
    fn synced_consent_recovers_only_its_original_seed_without_dispatch() {
        for planned in [false, true] {
            let state = tempfile::tempdir().unwrap();
            let open = || Invoice::open(&state.path().join("plan.sqlite"), state.path()).unwrap();
            let invoice = open();
            let seed = invoice.prepare_seed(Limits::default()).unwrap();
            invoice
                .bind_initial(&seed, state.path().join("absent"))
                .unwrap();
            if planned {
                invoice.install_seed(&seed, false).unwrap();
            }
            let reopened = open();
            reopened.recover_authorization().unwrap();
            let plan = reopened.snapshot().unwrap().unwrap();
            assert!(plan.paused && reopened.authorized_offline());
            assert_eq!(plan.seed, seed);
            assert_eq!(plan.turns, 0);
            open().recover_authorization().unwrap();
            assert_eq!(open().snapshot().unwrap(), Some(plan));
            assert!(!open().pending_resume().unwrap());
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires verified T3 0.1.16, adjacent sidecar and Linux sandbox"]
    async fn review_reopens_original_peer_after_receipt_loss_without_a_second_wave() {
        let bundle = std::env::var_os("FORGECRADE_TEST_T3_BUNDLE").expect("pinned bundle");
        let cancel = CancellationToken::new();
        let check = OfflineCheck::prepare(bundle.into(), &cancel).await.unwrap();
        tokio::task::spawn_blocking(move || {
            let rt = Handle::current();
            let profile = OfflineInvoice::create(check, Limits::default(), cancel).unwrap();
            let plan = profile.drive(&rt).unwrap();
            let gate = plan.gate.clone().unwrap();
            let sha = gate.candidate_sha.unwrap();
            let before = profile.invoice.audit().unwrap();
            let diff = profile.diff().unwrap().unwrap();
            let state = profile.invoice.workspace.as_path();
            let hash = sha.to_string();
            let object = state
                .join("repo/.git/objects")
                .join(&hash[..2])
                .join(&hash[2..]);
            let hidden = state.join("withheld-object");
            std::fs::rename(&object, &hidden).unwrap();
            assert!(profile.diff().is_err());
            std::fs::rename(hidden, object).unwrap();
            assert_eq!(profile.diff().unwrap(), Some(diff));
            assert_eq!(profile.invoice.audit().unwrap(), before);

            // Lose only the adapter copy. The validated SQLite turn and original
            // provider snapshot are retained across the runtime restart.
            let receipts = state.join("t3-receipts");
            let lost = receipts.join(format!("{}-review.receipt", plan.seed.run));
            std::fs::remove_file(&lost).unwrap();
            let delivered = profile
                .decide(
                    &rt,
                    Decision {
                        gate,
                        choice: Choice::Approve,
                    },
                )
                .unwrap();
            assert_eq!(delivered.integrated_sha, Some(sha));
            assert_eq!(delivered.turns, 4);
            assert_eq!(delivered.reviews, plan.reviews);
            assert_eq!(delivered.candidate, plan.candidate);
            assert!(!lost.exists());
            let intents = std::fs::read_dir(receipts)
                .unwrap()
                .filter(|entry| {
                    entry
                        .as_ref()
                        .unwrap()
                        .path()
                        .extension()
                        .is_some_and(|ext| ext == "intent")
                })
                .count();
            assert_eq!(intents, 4);
        })
        .await
        .unwrap();
    }
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires verified T3 0.1.16, adjacent sidecar and Linux sandbox"]
async fn paused_peer_reaped_before_late_cancel_never_recharges() {
    let bundle = std::env::var_os("FORGECRADE_TEST_T3_BUNDLE").expect("bundle");
    let cancel = CancellationToken::new();
    let check = OfflineCheck::prepare(bundle.into(), &cancel).await.unwrap();
    let profile = Arc::new(OfflineInvoice::create(check, Limits::default(), cancel).unwrap());
    let owner = profile.clone();
    let task = tokio::task::spawn_blocking(move || owner.drive(&Handle::current()));
    loop {
        assert!(!task.is_finished());
        if profile.snapshot().unwrap().status == Status::Reserved {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let control = |action| profile.control(Control::new(profile.run, action)).unwrap();
    control(crate::ControlAction::Pause);
    let held = task.await.unwrap().unwrap();
    assert!(held.paused && held.lease.is_none());
    assert_eq!(held.hold, Some(crate::Hold::Unconfirmed));
    let resumed = control(crate::ControlAction::Resume);
    assert_eq!(profile.drive(&Handle::current()).unwrap(), resumed);
    let done = control(crate::ControlAction::Cancel);
    assert_eq!(done.status, Status::Cancelled);
    assert_eq!(done.turns, 2);
    assert_eq!(profile.invoice.snapshot().unwrap(), Some(done));
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires verified T3 0.1.16, adjacent sidecar and Linux sandbox"]
async fn partial_wave_observes_committed_job_without_recharging() {
    let bundle = std::env::var_os("FORGECRADE_TEST_T3_BUNDLE").expect("bundle");
    tokio::task::spawn_blocking(move || {
        let dir = tempfile::tempdir().unwrap();
        let rt = Handle::current();
        let open = || {
            Invoice::open(
                &dir.path().join("journal.sqlite"),
                &dir.path().join("invoice"),
            )
            .unwrap()
        };
        let mut profile = OfflineInvoice::authorize(
            open(),
            bundle.into(),
            Limits {
                turns: 4,
                ..Default::default()
            },
            &rt,
        )
        .unwrap();
        let controller = open();
        profile.after_job = Some(Box::new(move |plan| {
            controller
                .control_offline(Control::new(plan.seed.run, crate::ControlAction::Pause))
                .unwrap();
        }));
        let held = profile.drive(&rt).unwrap();
        assert!(held.paused && held.lease.is_none());
        assert_eq!(held.turns, 2);
        let role = held.pending[0].name();
        let proof = profile.invoice.workspace.join(format!("{role}.verified"));
        let first: crate::model::Review = read_record(&proof).unwrap();
        let receipts = profile.invoice.workspace.join("t3-receipts");
        let lost = receipts.join(format!("{}-{role}.receipt", held.seed.run));
        let grant: serde_json::Value = read_record(&lost.with_extension("invoice")).unwrap();
        assert_eq!(grant["granted"], true);
        let original = std::fs::read(&lost).unwrap();
        std::fs::remove_file(&lost).unwrap();
        drop(profile);
        // Temporary loss of the first role's local claim must not prevent
        // recovery of the original second turn. No gate may result.
        let second = receipts.join(format!(
            "{}-{}.receipt",
            held.seed.run,
            held.pending[1].name()
        ));
        let later = std::fs::read(&second).unwrap();
        std::fs::remove_file(&second).unwrap();
        let claim = open().workspace.join(format!("{role}.claim"));
        let saved = claim.with_extension("saved");
        std::fs::rename(&claim, &saved).unwrap();
        assert!(OfflineInvoice::consolidate(&open(), &rt).is_err());
        assert_eq!(std::fs::read(&second).unwrap(), later);
        assert!(open().snapshot().unwrap().unwrap().gate.is_none());
        std::fs::rename(saved, claim).unwrap();
        OfflineInvoice::consolidate(&open(), &rt).unwrap();
        assert_eq!(std::fs::read(&lost).unwrap(), original);
        assert_eq!(open().snapshot().unwrap(), Some(held.clone()));
        std::fs::remove_file(&lost).unwrap();
        open()
            .control_offline(Control::new(held.seed.run, crate::ControlAction::Resume))
            .unwrap();
        let profile = OfflineInvoice::reopen(open(), &rt).unwrap();
        let gate = profile.resume(&rt).unwrap();
        assert_eq!(gate.status, Status::AwaitingApproval);
        assert_eq!(gate.turns, 4);
        assert_eq!(gate.reviews[0], first);
        assert_eq!(std::fs::read(&lost).unwrap(), original);
        assert_eq!(
            std::fs::read_dir(receipts)
                .unwrap()
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|ext| ext == "intent"))
                .count(),
            4
        );
        assert_eq!(profile.resume(&rt).unwrap(), gate);
    })
    .await
    .unwrap();
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires verified T3 0.1.16, adjacent sidecar and Linux sandbox"]
async fn owner_exit_between_jobs_observes_first_claim_and_preserves_charge() {
    const CHILD: &str = "FORGECRADE_INVOICE_CUT_CHILD";
    tokio::task::spawn_blocking(move || {
        let rt = Handle::current();
        let open = |root:&Path| Invoice::open(&root.join("journal.sqlite"),&root.join("invoice")).unwrap();
        if let Some(dir) = std::env::var_os(CHILD) {
            let bundle = std::env::var_os("FORGECRADE_TEST_T3_BUNDLE").expect("bundle");
            let invoice = open(Path::new(&dir));
            let mut profile = OfflineInvoice::authorize(invoice.clone(),bundle.into(),Limits{turns:4,..Default::default()},&rt).unwrap();
            let controller = invoice.clone();
            profile.after_job = Some(Box::new(move |plan| {
                controller.control_offline(Control::new(plan.seed.run,crate::ControlAction::Pause)).unwrap();
            }));
            let peer = profile.peers(&rt,&profile.snapshot().unwrap()).unwrap();
            let result = profile.waves(&rt,&peer,&mut None,None);
            peer.shutdown(&rt).unwrap();
            assert!(result.is_err());
            // End the process before the supervisor would journal cessation.
            assert!(profile.snapshot().unwrap().lease.is_some());
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored","--exact","planner::offline::owner_exit_between_jobs_observes_first_claim_and_preserves_charge"])
            .env(CHILD,dir.path()).status().unwrap();
        assert!(status.success());
        let invoice = open(dir.path());
        let before = invoice.snapshot().unwrap().unwrap();
        let role = before.pending[0].name();
        let proof = invoice.workspace.join(format!("{role}.verified"));
        let first: crate::model::Review = read_record(&proof).unwrap();
        invoice.recover_authorization().unwrap();
        let held = invoice.snapshot().unwrap().unwrap();
        assert!(recoverable(&held) && held.paused);
        assert_eq!(held.pending,before.pending);
        assert_eq!(held.turns,2);
        invoice.control_offline(Control::new(held.seed.run,crate::ControlAction::Resume)).unwrap();
        let profile = OfflineInvoice::reopen(invoice,&rt).unwrap();
        let gate = profile.resume(&rt).unwrap();
        assert_eq!(gate.status,Status::AwaitingApproval);
        assert_eq!(gate.turns,4);
        assert_eq!(gate.reviews[0],first);
        assert_eq!(profile.resume(&rt).unwrap(),gate);
        profile.verify_turns(&rt,&gate).unwrap();
        let decision = Decision {gate:gate.gate.clone().unwrap(), choice:Choice::Approve};
        let change = profile.invoice.update(|_, _|Ok(vec![PlanEvent::Decided{
            at:profile.invoice.now()?,decision:decision.clone(),snapshot:None
        }])).unwrap();
        let approved = Invoice::required(&change.events).unwrap();
        assert!(profile.invoice.reconcile().is_err());
        assert_eq!(profile.snapshot().unwrap(),approved);
        let sha = profile.invoice.repo().unwrap().deliver_offline(&approved,true,&||Ok(())).unwrap();
        drop(profile);
        let reopened = open(dir.path());
        let done = reopened.reconcile().unwrap().unwrap();
        assert_eq!(done.decision,Some(decision));
        assert_eq!(done.integrated_sha,Some(sha));
        assert_eq!(done.turns,4);
        assert_eq!(reopened.reconcile().unwrap(),Some(done));
    }).await.unwrap();
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires confined T3 0.1.16 and adjacent sidecar"]
async fn pause_between_preparation_and_grant_permits_only_the_original_first_send() {
    let bundle = std::env::var_os("FORGECRADE_TEST_T3_BUNDLE").expect("bundle");
    tokio::task::spawn_blocking(move || {
        let rt = Handle::current();
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("journal.sqlite");
        let area = dir.path().join("invoice");
        let open = || Invoice::open(&db, &area).unwrap();
        let mut engine = open();
        let (ready, rx) = std::sync::mpsc::channel();
        let released = Arc::new(std::sync::Barrier::new(3));
        engine.before_grant = Some(Arc::new({
            let released = released.clone();
            move || {
                ready.send(()).unwrap();
                released.wait();
            }
        }));
        let original = OfflineInvoice::authorize(
            engine,
            bundle.into(),
            Limits {
                turns: 4,
                ..Default::default()
            },
            &rt,
        )
        .unwrap();
        let run = original.run;
        // Preserve both pre-intent cut points in the same initial wave.
        // One checkout has no claim yet. The other has a prepared job claim.
        let engine = &original.invoice;
        let reserved = engine
            .update(|current, events| {
                Ok(vec![PlanEvent::Reserved {
                    at: engine.now()?,
                    jobs: current.unwrap().next_wave()?,
                    lease: Some(Lease {
                        pid: std::process::id(),
                        token: next(events),
                    }),
                }])
            })
            .unwrap();
        let first = Invoice::required(&reserved.events).unwrap();
        let token = first.lease.unwrap().token;
        let repo = engine.repo().unwrap();
        for job in &first.pending {
            repo.prepare_offline(job, &|| engine.live_lease(&first, token))
                .unwrap();
        }
        let job = &first.pending[1];
        let input = repo.head(job).unwrap();
        let role = job.name();
        publish(
            &area.join(format!("{role}.claim")),
            &JobClaim {
                version: 3,
                request: Some(first.role_request(&role, input).unwrap()),
                role,
                run,
                input,
                parents: job.parents.clone(),
            },
        )
        .unwrap();
        engine
            .control_offline(Control::new(run, crate::ControlAction::Pause))
            .unwrap();
        engine
            .update(|_, _| {
                Ok(vec![PlanEvent::Unconfirmed {
                    at: engine.now()?,
                    token,
                }])
            })
            .unwrap();
        engine
            .control_offline(Control::new(run, crate::ControlAction::Resume))
            .unwrap();
        let worker = std::thread::spawn(move || original.resume(&rt));
        for _ in 0..2 {
            rx.recv_timeout(Duration::from_secs(90)).unwrap();
        }
        let paused = open()
            .control_offline(Control::new(run, crate::ControlAction::Pause))
            .unwrap();
        released.wait();
        let held = worker.join().unwrap().unwrap();
        assert_eq!(held.pending, paused.pending);
        assert!(held.paused && recoverable(&held));
        for job in &held.pending {
            let path = area
                .join("t3-receipts")
                .join(format!("{run}-{}.invoice", job.name()));
            let saved: serde_json::Value = read_record(&path).unwrap();
            assert_eq!(saved["granted"], false);
            assert!(!path.with_extension("receipt").exists());
        }
        open()
            .control_offline(Control::new(run, crate::ControlAction::Resume))
            .unwrap();
        let rt = Handle::current();
        let profile = OfflineInvoice::reopen(open(), &rt).unwrap();
        let gate = profile.resume(&rt).unwrap();
        assert_eq!(gate.status, Status::AwaitingApproval);
        assert_eq!((gate.seed.run, gate.turns), (run, 4));
        assert_eq!(profile.resume(&rt).unwrap(), gate);
        for job in &held.pending {
            let path = area
                .join("t3-receipts")
                .join(format!("{run}-{}.invoice", job.name()));
            let saved: serde_json::Value = read_record(&path).unwrap();
            assert_eq!(saved["granted"], true);
            assert!(path.with_extension("receipt").exists());
        }
    })
    .await
    .unwrap();
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires confined T3 0.1.16 and adjacent sidecar"]
async fn global_deadline_after_grant_keeps_charges_and_stops_the_slow_peer() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let bundle = std::env::var_os("FORGECRADE_TEST_T3_BUNDLE").expect("bundle");
    tokio::task::spawn_blocking(move || {
        let rt = Handle::current();
        let dir = tempfile::tempdir().unwrap();
        let offset = Arc::new(AtomicU64::new(0));
        let clock = offset.clone();
        let area = dir.path().join("invoice");
        let engine = Invoice::with_clock(&dir.path().join("db"), &area, move || {
            Ok(system_time()? + clock.load(Ordering::SeqCst))
        })
        .unwrap();
        let profile = OfflineInvoice::authorize_inputs(
            engine.clone(),
            bundle.into(),
            Limits::default(),
            Some(crate::InvoiceInputs { net: 21, tax: 4 }),
            &rt,
        )
        .unwrap();
        let run = profile.run;
        let task = std::thread::spawn(move || profile.drive(&rt));
        let until = std::time::Instant::now() + Duration::from_secs(90);
        for role in ["tax-1", "net-1"] {
            let path = area
                .join("t3-receipts")
                .join(format!("{run}-{role}.invoice"));
            while !read_record::<serde_json::Value>(&path).is_ok_and(|v| v["granted"] == true) {
                assert!(std::time::Instant::now() < until && !task.is_finished());
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        offset.store(300_000, Ordering::SeqCst);
        let stopped = task.join().unwrap().unwrap();
        assert_eq!(stopped.status, Status::BudgetExhausted);
        assert_eq!(stopped.limit, Some(crate::BudgetLimit::Duration));
        assert_eq!(stopped.turns, 2);
        assert!(stopped.lease.is_none() && stopped.gate.is_none());
        assert_eq!(engine.snapshot().unwrap(), Some(stopped));
        assert!(!area.join("total-1.claim").exists());
    })
    .await
    .unwrap();
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires confined T3 0.1.16 and adjacent sidecar"]
async fn pause_after_both_grants_drains_before_resume() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let bundle = std::env::var_os("FORGECRADE_TEST_T3_BUNDLE").expect("bundle");
    tokio::task::spawn_blocking(move || {
        let rt = Handle::current();
        let dir = tempfile::tempdir().unwrap();
        let offset = Arc::new(AtomicU64::new(0));
        let clock = offset.clone();
        let area = dir.path().join("invoice");
        let engine = Invoice::with_clock(&dir.path().join("db"), &area, move || {
            Ok(system_time()? + clock.load(Ordering::SeqCst))
        })
        .unwrap();
        let profile = OfflineInvoice::authorize_inputs(
            engine.clone(),
            bundle.into(),
            Limits::default(),
            Some(crate::InvoiceInputs { net: 21, tax: 4 }),
            &rt,
        )
        .unwrap();
        let run = profile.run;
        let task = std::thread::spawn(move || profile.drive(&rt));
        let until = std::time::Instant::now() + Duration::from_secs(90);
        for role in ["tax-1", "net-1"] {
            let path = area
                .join("t3-receipts")
                .join(format!("{run}-{role}.invoice"));
            while !read_record::<serde_json::Value>(&path).is_ok_and(|v| v["granted"] == true) {
                assert!(std::time::Instant::now() < until && !task.is_finished());
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        let paused = engine
            .control_offline(Control::new(run, crate::ControlAction::Pause))
            .unwrap();
        assert_eq!(paused.turns, 2);
        let held = task.join().unwrap().unwrap();
        assert!(held.paused && recoverable(&held));
        let receipts = area.join("t3-receipts");
        let originals = ["net-1", "tax-1"].map(|role| {
            let path = receipts.join(format!("{run}-{role}.receipt"));
            let bytes = std::fs::read(&path).unwrap();
            (path, bytes)
        });
        assert!(!area.join("total-1.claim").exists());
        engine
            .control_offline(Control::new(run, crate::ControlAction::Resume))
            .unwrap();
        let rt = Handle::current();
        let done = OfflineInvoice::reopen(engine, &rt)
            .unwrap()
            .resume(&rt)
            .unwrap();
        assert_eq!(done.status, Status::AwaitingApproval);
        assert_eq!(done.turns, 4);
        for (path, bytes) in originals {
            assert_eq!(std::fs::read(path).unwrap(), bytes);
        }
    })
    .await
    .unwrap();
}
