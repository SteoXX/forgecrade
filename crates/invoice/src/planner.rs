use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use forgecrade_persistence::{InvoiceUpdate, StoreError};
use thiserror::Error;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::journal;
use crate::model::{
    AuditEntry, Choice, Control, Decision, Graph, LEASE_MS, Lease, Limits, Plan, PlanError,
    PlanEvent, Scenario, Seed, Status, StopReason,
};
use crate::repository::{Publication, Repository};

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(crate) mod offline;

type Result<T> = std::result::Result<T, InvoiceError>;

/// Locally actionable failures of the Invoice profile.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum InvoiceError {
    #[error("the local invoice journal could not be opened or updated")]
    Store(#[from] StoreError),
    #[error(transparent)]
    Plan(#[from] PlanError),
    #[error("the request conflicts with the current Invoice plan")]
    Conflict,
    #[error("the current platform cannot verify isolated Invoice Git effects")]
    UnsupportedPlatform,
    #[error("the run belongs to the external T3 runtime")]
    ExternalRuntime,
    #[error("the Invoice checkout or evidence failed verification")]
    Repository,
    #[error("the Invoice Git process exceeded its deadline")]
    GitTimeout,
    #[error("another process holds the Invoice Git lock")]
    GitBusy,
    #[error("the private Invoice destination is a symbolic reference")]
    SymbolicRef,
    #[error("the Invoice worker no longer holds a valid lease")]
    LeaseLost,
    #[error("the Invoice approval expired before publication")]
    Expired,
    #[error("the Invoice session is closing")]
    Shutdown,
    #[error("the local Invoice filesystem operation failed")]
    Io(#[from] std::io::Error),
    #[error("the local clock cannot timestamp Invoice events")]
    Clock,
}

/// Entry point for the one-run synthetic Invoice fixture.
///
/// Use a dedicated managed workspace for Git effects. Reads and controls may run
/// concurrently with execution via separate SQLite connections.
#[derive(Clone)]
pub struct Invoice {
    database: PathBuf,
    workspace: PathBuf,
    clock: Arc<dyn Fn() -> Result<u64> + Send + Sync>,
    cancel: CancellationToken,
    #[cfg(test)]
    before_reserve: Option<Arc<dyn Fn() + Send + Sync>>,
    #[cfg(test)]
    before_git: Option<Arc<dyn Fn() + Send + Sync>>,
    #[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
    before_grant: Option<Arc<dyn Fn() + Send + Sync>>,
}

// A live PID alone is not proof that its dispatcher survived a failed write.
// Only this process can attest that one of its own executions has unwound.
type Execution = (Uuid, u64);
static ENDED: std::sync::Mutex<std::collections::BTreeSet<Execution>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());
struct ExecutionOwner(Execution);
impl Drop for ExecutionOwner {
    fn drop(&mut self) {
        if let Ok(mut ended) = ENDED.lock() {
            ended.insert(self.0);
        }
    }
}

impl Invoice {
    /// Binds an Invoice planner to its journal and private workspace.
    ///
    /// # Errors
    ///
    /// Returns an error when the supplied paths cannot be made absolute.
    pub fn open(database: &Path, workspace: &Path) -> Result<Self> {
        Self::with_clock(database, workspace, system_time)
    }

    fn with_clock(
        database: &Path,
        workspace: &Path,
        clock: impl Fn() -> Result<u64> + Send + Sync + 'static,
    ) -> Result<Self> {
        Ok(Self {
            database: std::path::absolute(database)?,
            workspace: std::path::absolute(workspace)?,
            clock: Arc::new(clock),
            cancel: CancellationToken::new(),
            #[cfg(test)]
            before_reserve: None,
            #[cfg(test)]
            before_git: None,
            #[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
            before_grant: None,
        })
    }

    /// Bind shutdown authority to this planner and any clones made from it.
    ///
    /// Closing the session prevents further leased writes and new publication.
    /// A Git operation already sent to its owner may finish and is reconciled from evidence.
    pub fn with_cancellation(mut self, cancel: CancellationToken) -> Self {
        self.cancel = cancel;
        self
    }

    /// Whether this host has the Git and inherited filesystem lock required for local execution.
    pub fn execution_supported() -> bool {
        Repository::available()
    }

    /// Reads the current validated plan without starting or resubmitting work.
    ///
    /// # Errors
    ///
    /// Returns an error if SQLite or journal validation fails.
    pub fn snapshot(&self) -> Result<Option<Plan>> {
        journal::state(&journal::load(&self.database)?)
    }

    /// Reads the combined per-module diff and exact SHA for the active approval.
    ///
    /// The diff is recalculated from validated review commits. A paused or expired
    /// gate, replaced destination, changed checkout or concurrent decision withdraws it.
    ///
    /// # Errors
    ///
    /// Returns an error when the persisted state or Git evidence cannot be verified.
    pub fn diff(&self) -> Result<Option<String>> {
        let Some(plan) = self.snapshot()? else {
            return Ok(None);
        };
        if plan.reviews.is_empty() {
            return Ok(None);
        }
        if plan.seed.runtime.is_some()
            || plan.status != Status::AwaitingApproval
            || !Self::execution_supported()
        {
            let diff = Repository::new(&self.workspace)?.diff(&plan)?;
            return Ok((self.snapshot()?.as_ref() == Some(&plan)).then_some(diff));
        }
        let gate = plan.gate.as_ref().ok_or(InvoiceError::Conflict)?;
        if plan.paused || self.now()? >= gate.expires_at {
            return Ok(None);
        }
        Self::local(&plan)?;
        let diff = self.repo()?.diff(&plan)?;
        let current = self.snapshot()?;
        Ok(current
            .filter(|current| {
                current.status == Status::AwaitingApproval
                    && !current.paused
                    && current.gate.as_ref() == Some(gate)
            })
            .filter(|_| self.now().is_ok_and(|at| at < gate.expires_at))
            .map(|_| diff))
    }

    /// Returns the ordered timeline without raw payloads or process IDs.
    ///
    /// # Errors
    ///
    /// Returns an error when the durable history cannot be validated.
    pub fn audit(&self) -> Result<Vec<AuditEntry>> {
        let events = journal::load(&self.database)?;
        journal::state(&events)?;
        Ok(events
            .iter()
            .enumerate()
            .map(|(index, event)| event.audit(index as u64 + 1))
            .collect())
    }

    /// Starts this fixture, advances the existing compatible run, or reconciles existing effects.
    ///
    /// # Errors
    ///
    /// Returns an error for an incompatible run, unsupported host, invalid limits, or inaccessible state.
    pub fn run(&self, scenario: Scenario, limits: Option<Limits>) -> Result<Plan> {
        self.run_observed(scenario, limits, |_| {})
    }

    /// Reports each committed reservation before the first worker effect.
    /// The observer runs outside the writer transaction and consumes lease time.
    ///
    /// # Errors
    ///
    /// Returns the same validation, authority and repository errors as [Self::run].
    pub fn run_observed(
        &self,
        scenario: Scenario,
        limits: Option<Limits>,
        reserved: impl FnMut(&Plan),
    ) -> Result<Plan> {
        self.run_bound(scenario, limits, None, reserved)
    }

    fn run_bound(
        &self,
        scenario: Scenario,
        limits: Option<Limits>,
        resume: Option<Control>,
        mut reserved: impl FnMut(&Plan),
    ) -> Result<Plan> {
        self.authority()?;
        let chosen_limits = limits.unwrap_or_default();
        chosen_limits.validate()?;
        let repo = self.repo()?;
        let compatible = |plan: &Plan| {
            Self::local(plan)?;
            if plan.seed.scenario != scenario
                || limits.is_some_and(|limits| Some(limits) != plan.seed.limits)
            {
                return Err(InvoiceError::Conflict);
            }
            Ok(())
        };

        // Observing a compatible run needs no write lock. In particular a
        // concurrent scheduler must be able to read a lease during Git work.
        let current = if let Some(plan) = self.snapshot()? {
            compatible(&plan)?;
            plan
        } else {
            // The desktop instance excludes a second dispatch process. Serialize
            // competing schedulers without keeping a SQLite writer across Git.
            static SEED: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let _seed = SEED.lock().map_err(|_| InvoiceError::GitBusy)?;
            let base_sha = if let Some(existing) = self.snapshot()? {
                compatible(&existing)?;
                existing.seed.base_sha
            } else {
                repo.seed(&|| self.authority())?
            };
            let started = self.update(|current, _| {
                self.authority()?;
                // Another scheduler may have created the seed since our read.
                if let Some(plan) = current {
                    compatible(plan)?;
                    return Ok(Vec::new());
                }
                let at = self.now()?;
                Ok(vec![PlanEvent::Planned(Seed {
                    at,
                    run: Uuid::new_v4(),
                    base_sha,
                    graph: Graph::local(),
                    scenario,
                    limits: Some(chosen_limits),
                    runtime: None,
                    dispatch_version: None,
                    reviewer_lease: None,
                    inputs: None,
                })])
            })?;
            Self::required(&started.events)?
        };
        self.authority()?;
        let mut plan = self.recover(&repo, current)?;
        while plan.status == Status::Running && !plan.paused {
            let verified = repo.verify(&plan, true).is_ok();
            let observed = &plan;
            #[cfg(test)]
            if let Some(hook) = &self.before_reserve {
                hook();
            }
            let claim = self.update(|current, events| {
                if let Some(expected) = resume {
                    let latest = events.iter().rev().find_map(|event| match event {
                        PlanEvent::Controlled { command, .. } => Some(*command),
                        _ => None,
                    });
                    if latest != Some(expected) {
                        return Ok(Vec::new());
                    }
                }
                self.authority()?;
                let Some(plan) = current.filter(|p| *p == observed) else {
                    return Ok(Vec::new());
                };

                self.authority()?;
                if !verified {
                    return Ok(vec![PlanEvent::Invalidated { at: self.now()? }]);
                }
                let jobs = plan.next_wave()?;
                let at = self.now()?;
                let event = if let Some(reason) = plan.limit_reason(at, jobs.len()) {
                    PlanEvent::Limited { at, reason }
                } else if jobs.is_empty() {
                    PlanEvent::Requested {
                        at,
                        gate: plan.approval(Uuid::new_v4(), at)?,
                    }
                } else {
                    PlanEvent::Reserved {
                        at,
                        jobs,
                        lease: Some(Lease {
                            token: next(events),
                            pid: std::process::id(),
                        }),
                    }
                };
                self.authority()?;
                Ok(vec![event])
            })?;
            let current = Self::required(&claim.events)?;
            let Some(lease) = current.lease.filter(|_| claim.appended) else {
                return Ok(current);
            };
            let owner = ExecutionOwner((current.seed.run, lease.token));
            reserved(&current);
            plan = self.execute(&repo, lease.token)?;
            let key = owner.0;
            drop(owner);
            ENDED
                .lock()
                .map_err(|_| InvoiceError::LeaseLost)?
                .remove(&key);
        }
        Ok(plan)
    }

    /// Reconciles existing Git effects without reserving any new work.
    ///
    /// # Errors
    ///
    /// Returns an error when state cannot be validated or the local effect cannot be observed safely.
    pub fn reconcile(&self) -> Result<Option<Plan>> {
        self.authority()?;
        let Some(plan) = self.snapshot()? else {
            return Ok(None);
        };
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if plan.seed.runtime.is_some() && self.authorized_offline() {
            if plan.status == Status::Approved {
                return self.observe_delivery(&plan).map(Some);
            }
            self.recover_authorization()?;
            return self.snapshot();
        }
        let repo = self.repo()?;
        self.recover(&repo, plan).map(Some)
    }

    /// Pauses, resumes or revokes the existing authorization using a durable idempotency key.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid transition, wrong run, or a reused key with a different payload.
    pub fn control(&self, command: Control) -> Result<Plan> {
        self.control_with(command, Self::local)
    }

    fn control_with(
        &self,
        command: Control,
        validate: impl FnOnce(&Plan) -> Result<()>,
    ) -> Result<Plan> {
        let change = self.update(|current, events| {
            let plan = current.ok_or(InvoiceError::Conflict)?;
            validate(plan)?;
            if plan.seed.run != command.run {
                return Err(InvoiceError::Conflict);
            }
            for event in events {
                match event {
                    PlanEvent::Controlled { command: prior, .. } if prior.key == command.key => {
                        return if *prior == command {
                            Ok(Vec::new())
                        } else {
                            Err(InvoiceError::Conflict)
                        };
                    }
                    PlanEvent::DashboardRequested { command: prior, .. }
                        if prior.key == command.key =>
                    {
                        return Err(InvoiceError::Conflict);
                    }
                    _ => {}
                }
            }
            let at = self.now()?;
            let mut append = vec![PlanEvent::Controlled { at, command }];
            if command.action == crate::ControlAction::Resume
                && plan.seed.runtime.is_some()
                && plan.lease.is_none()
                && matches!(plan.status, Status::Running | Status::Reserved)
                && let Some(reason) = plan.limit_reason(at, 0)
            {
                append.push(PlanEvent::Limited { at, reason });
            }
            if command.action == crate::ControlAction::Cancel
                && plan.seed.runtime.is_some()
                && plan.status == Status::Reserved
                && plan.lease.is_none()
                && plan.hold == Some(crate::Hold::Unconfirmed)
            {
                append.push(PlanEvent::Stopped {
                    at,
                    token: next(events) + 1,
                    reason: StopReason::Cancel,
                });
            }
            Ok(append)
        })?;
        Self::required(&change.events)
    }

    /// Is an unconsumed local resume waiting for its session owner?
    ///
    /// # Errors
    /// Refuses inconsistent or unavailable evidence.
    pub fn pending_resume(&self) -> Result<bool> {
        Ok(self.pending_resume_command()?.is_some())
    }

    /// Identify the precise unconsumed durable command, including its idempotency key.
    ///
    /// # Errors
    /// Refuses inconsistent or unavailable evidence.
    pub fn pending_resume_command(&self) -> Result<Option<Control>> {
        let events = journal::load(&self.database)?;
        let Some(plan) = journal::state(&events)? else {
            return Ok(None);
        };
        let Some(PlanEvent::Controlled { command, .. }) = events.last() else {
            return Ok(None);
        };
        if plan.paused
            || command.run != plan.seed.run
            || command.action != crate::ControlAction::Resume
        {
            return Ok(None);
        }
        if plan.seed.runtime.is_none() {
            return Ok((plan.status == Status::Running).then_some(*command));
        }
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        return Ok((self.authorized_offline()
            && (plan.status == Status::Running || offline::recoverable(&plan)))
        .then_some(*command));
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        Ok(None)
    }

    /// Continue only a durable resume that has not yet produced a reservation.
    /// A replay after the first subsequent event is observation only.
    ///
    /// # Errors
    ///
    /// Rejects inconsistent journal state and propagates scoped execution failures.
    pub fn resume_pending(&self) -> Result<Option<Plan>> {
        self.resume_observed(|_| {})
    }

    /// Observe reservations made while consuming a durable local resume.
    ///
    /// # Errors
    /// Propagates journal and execution errors.
    pub fn resume_observed(&self, reserved: impl FnMut(&Plan)) -> Result<Option<Plan>> {
        match self.pending_resume_command()? {
            Some(expected) => self.resume_for_observed(expected, reserved),
            None => self.snapshot(),
        }
    }

    /// Consume only the named local resume, including at the reservation boundary.
    ///
    /// # Errors
    /// Propagates storage and execution errors for the matching resume.
    pub fn resume_for_observed(
        &self,
        expected: Control,
        reserved: impl FnMut(&Plan),
    ) -> Result<Option<Plan>> {
        let events = journal::load(&self.database)?;
        let Some(plan) = journal::state(&events)? else {
            return Ok(None);
        };
        if plan.seed.runtime.is_none()
            && plan.status == Status::Running
            && !plan.paused
            && matches!(events.last(),Some(PlanEvent::Controlled{command,..}) if *command == expected && command.run==plan.seed.run && command.action==crate::ControlAction::Resume)
        {
            return self
                .run_bound(
                    plan.seed.scenario,
                    plan.seed.limits,
                    Some(expected),
                    reserved,
                )
                .map(Some);
        }
        Ok(Some(plan))
    }

    /// Records a decision for an exact gate and settles the synthetic local effect.
    ///
    /// A replay can confirm an earlier effect. The invocation that commits a new
    /// approval is the only one authorized to attempt publication.
    ///
    /// # Errors
    ///
    /// Returns an error for a mismatched decision or when durable state and effects cannot be verified.
    pub fn decide(&self, decision: Decision) -> Result<Plan> {
        self.authority()?;
        let repo = self.repo()?;
        let observed = self.snapshot()?.ok_or(InvoiceError::Conflict)?;
        Self::local(&observed)?;
        let valid = observed.status == Status::AwaitingApproval
            && observed.gate.as_ref() == Some(&decision.gate)
            && repo.verify(&observed, true).is_ok();
        let committed = self.update(|current, _| {
            self.authority()?;
            let plan = current.ok_or(InvoiceError::Conflict)?;
            Self::local(plan)?;
            if plan.decision.as_ref() == Some(&decision) {
                return Ok(Vec::new());
            }
            if plan.status != Status::AwaitingApproval
                || plan.paused
                || plan.gate.as_ref() != Some(&decision.gate)
            {
                return Err(InvoiceError::Conflict);
            }
            if *plan != observed {
                return Err(InvoiceError::Conflict);
            }
            let at = self.now()?;
            self.authority()?;
            let event = if valid && at < decision.gate.expires_at {
                PlanEvent::Decided {
                    at,
                    decision,
                    snapshot: None,
                }
            } else {
                PlanEvent::Invalidated { at }
            };
            Ok(vec![event])
        })?;
        let plan = Self::required(&committed.events)?;
        if plan.status != Status::Approved {
            return Ok(plan);
        }
        let owner = committed.appended.then_some(committed.events.len());
        self.settle(&repo, owner)
    }

    fn local(plan: &Plan) -> Result<()> {
        if plan.seed.runtime.is_some() {
            Err(InvoiceError::ExternalRuntime)
        } else {
            Ok(())
        }
    }

    fn recover(&self, repo: &Repository, mut plan: Plan) -> Result<Plan> {
        Self::local(&plan)?;
        if plan.status == Status::Approved {
            return self.settle(repo, None);
        }
        if let Some(lease) = plan.lease {
            let key = (plan.seed.run, lease.token);
            let ended = lease.pid == std::process::id()
                && ENDED
                    .lock()
                    .map_err(|_| InvoiceError::LeaseLost)?
                    .contains(&key);
            if !ended && !owner_exited(lease.pid) {
                return Ok(plan);
            }
            repo.assert_idle()?;
            plan = self.stop(repo, lease.token, StopReason::Interrupted)?;
            ENDED
                .lock()
                .map_err(|_| InvoiceError::LeaseLost)?
                .remove(&key);
        }
        if plan.status == Status::Reserved && !plan.pending.is_empty() {
            plan = self.collect(repo, None)?;
        }
        Ok(plan)
    }

    fn execute(&self, repo: &Repository, token: u64) -> Result<Plan> {
        let prepared = self.prepare(repo, token);
        if let Ok(inputs) = prepared {
            let values = thread::scope(|scope| {
                self.authority()?;
                let workers: Vec<_> = inputs
                    .iter()
                    .map(|input| scope.spawn(|| input.calculate()))
                    .collect();
                workers
                    .into_iter()
                    .map(|worker| worker.join().map_err(|_| InvoiceError::Repository)?)
                    .collect::<Result<Vec<_>>>()
            });
            if let Ok(values) = values {
                let outcome = (|| {
                    let observed = self.snapshot()?.ok_or(InvoiceError::Conflict)?;
                    self.lease(&observed, token)?;
                    if repo.verify(&observed, true).is_err() {
                        self.update(|current, _| {
                            let plan = current.ok_or(InvoiceError::Conflict)?;
                            self.lease(plan, token)?;
                            Ok(vec![PlanEvent::Invalidated { at: self.now()? }])
                        })?;
                        return Ok(());
                    }
                    let guard = || self.live_lease(&observed, token);
                    for (job, value) in observed.pending.iter().zip(values) {
                        guard()?;
                        repo.commit(&observed, job, value, &guard)?;
                    }
                    Ok(())
                })();
                match outcome {
                    Ok(_)
                    | Err(
                        InvoiceError::Repository
                        | InvoiceError::GitTimeout
                        | InvoiceError::GitBusy
                        | InvoiceError::Io(_)
                        | InvoiceError::LeaseLost
                        | InvoiceError::Shutdown
                        | InvoiceError::SymbolicRef,
                    ) => {}
                    Err(error) => return Err(error),
                }
            }
        } else if !matches!(
            prepared,
            Err(InvoiceError::Repository
                | InvoiceError::GitTimeout
                | InvoiceError::GitBusy
                | InvoiceError::Io(_)
                | InvoiceError::LeaseLost
                | InvoiceError::Shutdown
                | InvoiceError::SymbolicRef)
        ) {
            prepared?;
        }
        let current = self.collect(repo, Some(token))?;
        if current.lease.is_some_and(|lease| lease.token == token) {
            let reason = if self.cancel.is_cancelled() {
                StopReason::Interrupted
            } else {
                StopReason::Uncertain
            };
            self.stop(repo, token, reason)
        } else {
            Ok(current)
        }
    }

    fn prepare(&self, repo: &Repository, token: u64) -> Result<Vec<crate::repository::Input>> {
        let renewed = self.update(|current, _| {
            let plan = current.ok_or(InvoiceError::Conflict)?;
            self.lease(plan, token)?;
            let lease = plan.lease.ok_or(InvoiceError::LeaseLost)?;
            let at = self.now()?;
            Ok(if lease.expires_at.saturating_sub(at) <= LEASE_MS / 2 {
                vec![PlanEvent::Heartbeat { at, token }]
            } else {
                Vec::new()
            })
        })?;
        let observed = Self::required(&renewed.events)?;
        let guard = || self.live_lease(&observed, token);
        for job in &observed.pending {
            guard()?;
            repo.prepare(job, &guard)?;
        }
        let mut inputs = Vec::new();
        for job in &observed.pending {
            self.lease(&self.snapshot()?.ok_or(InvoiceError::Conflict)?, token)?;
            inputs.push(repo.input(&observed, job)?);
        }
        Ok(inputs)
    }

    fn collect(&self, repo: &Repository, token: Option<u64>) -> Result<Plan> {
        let observed = self.snapshot()?.ok_or(InvoiceError::Conflict)?;
        if self.cancel.is_cancelled()
            || observed.status != Status::Reserved
            || observed.lease.map(|l| l.token) != token
            || observed.lease_expired(self.now()?)
        {
            return Ok(observed);
        }
        let valid = repo.verify(&observed, true).is_ok();
        let reviews: Vec<_> = observed
            .pending
            .iter()
            .filter(|_| valid)
            .filter_map(|job| repo.review(&observed, job).ok())
            .collect();
        let collected = self.update(|current, _| {
            let plan = current.ok_or(InvoiceError::Conflict)?;
            if plan.pending != observed.pending
                || plan.seed != observed.seed
                || self.cancel.is_cancelled()
                || plan.status != Status::Reserved
                || plan.lease.map(|lease| lease.token) != token
                || plan.lease_expired(self.now()?)
            {
                return Ok(Vec::new());
            }
            if !valid {
                let at = self.now()?;
                return Ok(if plan.lease_expired(at) {
                    Vec::new()
                } else {
                    vec![PlanEvent::Invalidated { at }]
                });
            }
            let at = self.now()?;
            if self.cancel.is_cancelled() || plan.lease_expired(at) {
                return Ok(Vec::new());
            }
            if reviews.len() == plan.pending.len() && !reviews.is_empty() {
                Ok(vec![PlanEvent::Reviewed { reviews, at }])
            } else if reviews.iter().any(|review| !review.scope.pass) {
                Ok(vec![PlanEvent::Invalidated { at }])
            } else if plan.lease.is_none()
                && let Some(reason) = plan.limit_reason(at, 0)
            {
                Ok(vec![PlanEvent::Limited { at, reason }])
            } else {
                // Incomplete evidence leaves the reservation intact. Recovery cannot re-dispatch it.
                Ok(Vec::new())
            }
        })?;
        Self::required(&collected.events)
    }

    fn stop(&self, repo: &Repository, token: u64, fallback: StopReason) -> Result<Plan> {
        repo.assert_idle()?;
        let stopped = self.update(|current, _| {
            let plan = current.ok_or(InvoiceError::Conflict)?;
            let Some(lease) = plan.lease.filter(|lease| lease.token == token) else {
                return Ok(Vec::new());
            };
            let at = self.now()?;
            let reason = if plan.status == Status::Cancelling {
                StopReason::Cancel
            } else if at >= lease.expires_at {
                StopReason::Expired
            } else {
                fallback
            };
            Ok(vec![PlanEvent::Stopped { at, token, reason }])
        })?;
        let plan = Self::required(&stopped.events)?;
        if plan.status != Status::Reserved {
            return Ok(plan);
        }
        let limited = self.update(|current, _| {
            let current = current.ok_or(InvoiceError::Conflict)?;
            if current.status != Status::Reserved || current.lease.is_some() {
                return Ok(Vec::new());
            }
            let at = self.now()?;
            Ok(current
                .limit_reason(at, 0)
                .into_iter()
                .map(|reason| PlanEvent::Limited { at, reason })
                .collect())
        })?;
        Self::required(&limited.events)
    }

    fn settle(&self, repo: &Repository, approval_sequence: Option<usize>) -> Result<Plan> {
        let events = journal::load(&self.database)?;
        let plan = Self::required(&events)?;
        Self::local(&plan)?;
        if plan.status != Status::Approved {
            return Ok(plan);
        }
        let decision = plan
            .decision
            .as_ref()
            .filter(|d| d.choice == Choice::Approve)
            .ok_or(InvoiceError::Conflict)?;
        let owner = Some(events.len()) == approval_sequence;
        let guard = || {
            if self.now()? < decision.gate.expires_at {
                self.authority()
            } else {
                Err(InvoiceError::Expired)
            }
        };
        let publication = repo.integrate(&plan, owner, &guard);
        let result = self.update(|current, _| {
            if current != Some(&plan) {
                return Ok(Vec::new());
            }
            let at = self.now()?;
            Ok(match publication {
                Ok(Publication::Integrated(sha)) => vec![PlanEvent::Integrated { at, sha }],
                Ok(Publication::Conflict) => vec![PlanEvent::Conflict { at }],
                Ok(Publication::Invalidated) | Err(InvoiceError::Expired) => {
                    vec![PlanEvent::Invalidated { at }]
                }
                Ok(Publication::Pending) => Vec::new(),
                Err(error) => return Err(error),
            })
        })?;
        Self::required(&result.events)
    }

    fn update(
        &self,
        transition: impl FnOnce(Option<&Plan>, &[PlanEvent]) -> Result<Vec<PlanEvent>>,
    ) -> Result<InvoiceUpdate<PlanEvent>> {
        journal::update(&self.database, transition)
    }

    fn required(events: &[PlanEvent]) -> Result<Plan> {
        journal::state(events)?.ok_or(InvoiceError::Conflict)
    }

    fn repo(&self) -> Result<Repository> {
        if !Self::execution_supported() {
            return Err(InvoiceError::UnsupportedPlatform);
        }
        Repository::new(&self.workspace)
    }

    fn now(&self) -> Result<u64> {
        (self.clock)()
    }

    fn authority(&self) -> Result<()> {
        if self.cancel.is_cancelled() {
            Err(InvoiceError::Shutdown)
        } else {
            Ok(())
        }
    }

    fn live_lease(&self, observed: &Plan, token: u64) -> Result<()> {
        #[cfg(test)]
        if let Some(hook) = &self.before_git {
            hook();
        }
        let live = self.snapshot()?.ok_or(InvoiceError::LeaseLost)?;
        if live.seed != observed.seed || live.pending != observed.pending {
            return Err(InvoiceError::LeaseLost);
        }
        self.lease(&live, token)
    }

    fn lease(&self, plan: &Plan, token: u64) -> Result<()> {
        self.authority()?;
        if plan.status == Status::Reserved
            && plan.lease.is_some_and(|lease| lease.token == token)
            && !plan.lease_expired(self.now()?)
        {
            self.authority()
        } else {
            Err(InvoiceError::LeaseLost)
        }
    }
}

fn system_time() -> Result<u64> {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| InvoiceError::Clock)?
        .as_millis();
    u64::try_from(ms).map_err(|_| InvoiceError::Clock)
}

fn next(events: &[PlanEvent]) -> u64 {
    events.len() as u64 + 1
}

fn owner_exited(pid: u32) -> bool {
    // Recovery requires the same PID namespace. A reused or uninspectable PID
    // remains ambiguous. The inherited Git lock protects effects after exit.
    cfg!(target_os = "linux")
        && Path::new("/proc/self/stat").is_file()
        && std::fs::symlink_metadata(format!("/proc/{pid}"))
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Barrier};

    use tempfile::TempDir;

    use super::*;
    use crate::{ControlAction, EventKind, Hold, Module};

    fn test_fixture()
    -> std::result::Result<(TempDir, Invoice, Arc<AtomicU64>), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let clock = Arc::new(AtomicU64::new(1_800_000_000_000));
        let invoice = Invoice::with_clock(
            &temp.path().join("state.sqlite"),
            &temp.path().join("invoice"),
            {
                let clock = Arc::clone(&clock);
                move || Ok(clock.load(Ordering::SeqCst))
            },
        )?;
        Ok((temp, invoice, clock))
    }

    fn reserve(invoice: &Invoice, repo: &Repository, now: u64, pid: u32) -> Result<Plan> {
        let event = PlanEvent::Planned(Seed {
            at: now,
            run: Uuid::new_v4(),
            base_sha: repo.seed(&|| Ok(()))?,
            scenario: Scenario::Standard,
            graph: Graph::local(),
            limits: Some(Limits::default()),
            runtime: None,
            dispatch_version: None,
            reviewer_lease: None,
            inputs: None,
        });
        let plan = Invoice::required(std::slice::from_ref(&event))?;
        let reserved = PlanEvent::Reserved {
            at: now,
            jobs: plan.next_wave()?,
            lease: Some(Lease { token: 2, pid }),
        };
        let seeded = invoice.update(|_, _| Ok(vec![event, reserved]))?;
        Invoice::required(&seeded.events)
    }

    #[test]
    fn lost_approval_receipt_reconciles_only_after_published_objects_are_restored() {
        let (temp, invoice, _) = test_fixture().unwrap();
        let staged = invoice.run(Scenario::Standard, None).unwrap();
        let approval = staged.gate.unwrap();
        let decided = invoice
            .update(|_, _| {
                Ok(vec![PlanEvent::Decided {
                    at: invoice.now()?,
                    decision: Decision {
                        gate: approval,
                        choice: Choice::Approve,
                    },
                    snapshot: None,
                }])
            })
            .unwrap();
        let plan = Invoice::required(&decided.events).unwrap();
        let repo = invoice.repo().unwrap();
        let ready = invoice.reconcile().unwrap().unwrap();
        assert_eq!(ready.status, Status::Approved);
        let published = repo.integrate(&plan, true, &|| Ok(())).unwrap();
        let Publication::Integrated(published) = published else {
            panic!("expected effect")
        };
        // Restart with the exact ref present but its commit temporarily unreadable.
        let sha = published.to_string();
        let objects = temp.path().join("invoice/repo/.git/objects");
        let object = objects.join(&sha[..2]).join(&sha[2..]);
        let aside = temp.path().join("synthetic-object");
        fs::rename(&object, &aside).unwrap();
        let restarted = Invoice::with_clock(&invoice.database, &invoice.workspace, move || {
            Ok(1_800_000_000_000)
        })
        .unwrap();
        assert_eq!(
            restarted.reconcile().unwrap().unwrap().status,
            Status::Approved
        );
        fs::rename(aside, object).unwrap();
        // Reconciled publication survives later edits in an unneeded mutable checkout.
        fs::write(temp.path().join("invoice/net-1/net.txt"), "101\n").unwrap();
        let recovered = restarted.reconcile().unwrap().unwrap();
        assert_eq!(recovered.integrated_sha, Some(published));
        assert_eq!(recovered.status, Status::Integrated);
        assert_eq!(invoice.reconcile().unwrap().unwrap(), recovered);
        assert_eq!(
            invoice
                .audit()
                .unwrap()
                .iter()
                .filter(|e| e.kind == EventKind::Integrated)
                .count(),
            1
        );
    }

    #[test]
    fn missing_wave_receipts_never_causes_another_dispatch() {
        let (temp, invoice, clock) = test_fixture().unwrap();
        let repo = invoice.repo().unwrap();
        // PID above the current Linux pid_max cannot exist. Keep machine-dependent
        // PID behavior out of the replay and use the exact legacy recovery path.
        let departed = 4_194_304;
        assert!(owner_exited(departed));
        let plan = reserve(&invoice, &repo, clock.load(Ordering::SeqCst), departed).unwrap();
        let net = &plan.pending[0];
        assert_eq!(net.task, Module::Net);
        repo.prepare(net, &|| Ok(())).unwrap();
        repo.commit(&plan, net, 100, &|| Ok(())).unwrap();
        let resumed = invoice.run(Scenario::Standard, None).unwrap();
        assert_eq!(resumed.status, Status::Reserved);
        assert_eq!(resumed.hold, Some(Hold::Interrupted));
        assert_eq!(resumed.turns, 2);
        assert_eq!(resumed.pending, plan.pending);
        assert!(!temp.path().join("invoice/tax-1").exists());
        assert_eq!(
            invoice
                .audit()
                .unwrap()
                .iter()
                .filter(|e| e.kind == EventKind::Reserved)
                .count(),
            1
        );
    }

    #[test]
    fn cancelled_wave_and_expired_owner_cannot_write() {
        let (temp, invoice, clock) = test_fixture().unwrap();
        let repo = invoice.repo().unwrap();
        let plan = reserve(
            &invoice,
            &repo,
            clock.load(Ordering::SeqCst),
            std::process::id(),
        )
        .unwrap();
        let paused = invoice
            .control(Control::new(plan.seed.run, ControlAction::Cancel))
            .unwrap();
        assert_eq!(paused.status, Status::Cancelling);
        let drained = invoice.execute(&repo, 2).unwrap();
        assert_eq!(drained.status, Status::Cancelled);
        assert!(!temp.path().join("invoice/net-1").exists());

        let (temp, invoice, clock) = test_fixture().unwrap();
        let repo = invoice.repo().unwrap();
        let plan = reserve(
            &invoice,
            &repo,
            clock.load(Ordering::SeqCst),
            std::process::id(),
        )
        .unwrap();
        clock.fetch_add(LEASE_MS, Ordering::SeqCst);
        let busy = invoice.run(Scenario::Standard, None).unwrap();
        assert_eq!(busy.lease, plan.lease);
        let expired = invoice.execute(&repo, 2).unwrap();
        assert_eq!(expired.hold, Some(Hold::Expired));
        assert!(!temp.path().join("invoice/net-1").exists());
    }

    #[test]
    fn closing_a_reserved_wave_stops_it_without_new_checkouts_or_claims() {
        let (temp, invoice, clock) = test_fixture().unwrap();
        let token = CancellationToken::new();
        let invoice = invoice.with_cancellation(token.clone());
        let repo = invoice.repo().unwrap();
        let reserved = reserve(
            &invoice,
            &repo,
            clock.load(Ordering::SeqCst),
            std::process::id(),
        )
        .unwrap();
        token.cancel();
        let stopped = invoice
            .execute(&repo, reserved.lease.unwrap().token)
            .unwrap();
        assert_eq!(stopped.status, Status::Reserved);
        assert_eq!(stopped.hold, Some(Hold::Interrupted));
        assert!(stopped.lease.is_none());
        assert!(!temp.path().join("invoice/net-1").exists());
        assert!(matches!(
            invoice.run(Scenario::Standard, None),
            Err(InvoiceError::Shutdown)
        ));
        assert_eq!(
            invoice
                .audit()
                .unwrap()
                .iter()
                .filter(|e| e.kind == EventKind::Reserved)
                .count(),
            1
        );
    }

    #[test]
    fn shutdown_after_git_ref_preparation_aborts_an_already_durable_approval() {
        let (temp, invoice, _) = test_fixture().unwrap();
        let token = CancellationToken::new();
        let invoice = invoice.with_cancellation(token.clone());
        let staged = invoice.run(Scenario::Standard, None).unwrap();
        let gate = staged.gate.unwrap();
        let decided = invoice
            .update(|_, _| {
                Ok(vec![PlanEvent::Decided {
                    at: invoice.now()?,
                    decision: Decision {
                        gate,
                        choice: Choice::Approve,
                    },
                    snapshot: None,
                }])
            })
            .unwrap();
        let plan = Invoice::required(&decided.events).unwrap();
        let repo = invoice.repo().unwrap();
        let ref_file = temp
            .path()
            .join("invoice/repo/.git")
            .join(crate::Destination::REF);
        let lock = ref_file.with_extension("lock");
        let attempt = repo.integrate(&plan, true, &|| {
            if lock.is_file() {
                token.cancel();
            }
            invoice.authority()
        });
        assert!(matches!(attempt, Err(InvoiceError::Shutdown)));
        assert!(!ref_file.exists() && !lock.exists());
        let reopened = invoice.with_cancellation(CancellationToken::new());
        assert_eq!(
            reopened.reconcile().unwrap().unwrap().status,
            Status::Approved
        );
        assert!(!ref_file.exists());
    }

    #[test]
    fn concurrent_scheduler_reads_a_live_reservation_while_its_owner_holds_the_writer() {
        let (_temp, invoice, _) = test_fixture().unwrap();
        let repo = invoice.repo().unwrap();
        let plan = reserve(&invoice, &repo, invoice.now().unwrap(), std::process::id()).unwrap();
        // Keep the worker's write transaction open until the second scheduler
        // has observed the committed lease using a separate connection.
        invoice
            .update(|_, _| {
                assert_eq!(invoice.run(Scenario::Standard, None)?, plan);
                assert!(matches!(
                    invoice.run(Scenario::Conflict, None),
                    Err(InvoiceError::Conflict)
                ));
                Ok(Vec::new())
            })
            .unwrap();
        assert_eq!(invoice.snapshot().unwrap(), Some(plan));
    }

    #[test]
    fn superseded_local_resume_cannot_reserve_on_behalf_of_its_successor() {
        let (_temp, invoice, _) = test_fixture().unwrap();
        let paused = invoice
            .run_observed(Scenario::Standard, None, |plan| {
                invoice
                    .control(Control::new(plan.seed.run, ControlAction::Pause))
                    .unwrap();
            })
            .unwrap();
        assert!(paused.paused);
        let run = paused.seed.run;
        let a = Control::new(run, ControlAction::Resume);
        invoice.control(a).unwrap();
        let mut old = invoice.clone();
        let (ready, wait) = std::sync::mpsc::channel();
        let (release, latch) = std::sync::mpsc::channel();
        let latch = std::sync::Mutex::new(latch);
        old.before_reserve = Some(Arc::new(move || {
            ready.send(()).unwrap();
            latch
                .lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
        }));
        let worker =
            thread::spawn(move || old.resume_for_observed(a, |_| panic!("obsolete reservation")));
        wait.recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        invoice
            .control(Control::new(run, ControlAction::Pause))
            .unwrap();
        let b = Control::new(run, ControlAction::Resume);
        let current = invoice.control(b).unwrap();
        release.send(()).unwrap();
        assert_eq!(worker.join().unwrap().unwrap(), Some(current));
        assert_eq!(invoice.pending_resume_command().unwrap(), Some(b));
        assert_eq!(invoice.snapshot().unwrap().unwrap().turns, paused.turns);
        let mut charges = vec![];
        let done = invoice
            .resume_for_observed(b, |p| charges.push(p.turns))
            .unwrap()
            .unwrap();
        assert_eq!(done.status, Status::AwaitingApproval);
        assert!(charges[0] > paused.turns);
        assert_eq!(invoice.pending_resume_command().unwrap(), None);
    }

    #[test]
    fn cancellation_during_git_preparation_fences_the_first_checkout() {
        let (temp, invoice, _) = test_fixture().unwrap();
        let mut dispatcher = invoice.clone();
        let count = AtomicU64::new(0);
        let (ready, waiting) = std::sync::mpsc::channel();
        let (release, latch) = std::sync::mpsc::channel();
        let latch = std::sync::Mutex::new(latch);
        dispatcher.before_git = Some(Arc::new(move || {
            // The second guard is inside Repository::prepare, after Git reads
            // and immediately before the first worktree would be created.
            if count.fetch_add(1, Ordering::SeqCst) == 1 {
                ready.send(()).unwrap();
                latch
                    .lock()
                    .unwrap()
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .unwrap();
            }
        }));
        let worker = thread::spawn(move || dispatcher.run(Scenario::Standard, None));
        waiting
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let plan = invoice.snapshot().unwrap().unwrap();
        invoice
            .control(Control::new(plan.seed.run, ControlAction::Cancel))
            .unwrap();
        release.send(()).unwrap();
        let _result = worker.join().unwrap();
        let stopped = invoice.reconcile().unwrap().unwrap();
        assert_eq!(stopped.status, Status::Cancelled);
        assert_eq!(stopped.turns, plan.turns);
        assert!(stopped.reviews.is_empty());
        for job in &plan.pending {
            assert!(!temp.path().join("invoice").join(job.name()).exists());
        }
    }

    #[test]
    fn same_process_abandoned_wave_can_be_cancelled_once() {
        let (_temp, invoice, _) = test_fixture().unwrap();
        let other = invoice.clone();
        let (hold, wait) = std::sync::mpsc::channel();
        let (go, start) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || {
            other.run_observed(Scenario::Standard, None, |plan| {
                hold.send(plan.clone()).unwrap();
                start
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .unwrap();
            })
        });
        let active = wait
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        assert_eq!(invoice.reconcile().unwrap(), Some(active));
        invoice
            .update(|_, _| {
                go.send(()).unwrap();
                assert!(matches!(
                    worker.join().unwrap(),
                    Err(InvoiceError::Store(_))
                ));
                Ok(Vec::new())
            })
            .unwrap();
        let plan = invoice.snapshot().unwrap().unwrap();
        invoice
            .control(Control::new(plan.seed.run, crate::ControlAction::Cancel))
            .unwrap();
        let stopped = invoice.reconcile().unwrap().unwrap();
        assert_eq!(stopped.status, Status::Cancelled);
        assert_eq!(stopped.turns, plan.turns);
        assert_eq!(invoice.reconcile().unwrap(), Some(stopped));
    }

    #[test]
    fn competing_schedulers_share_one_seed_and_one_reservation_per_wave() {
        let (_temp, invoice, _) = test_fixture().unwrap();
        let ready = Barrier::new(2);
        thread::scope(|scope| {
            let run = || {
                ready.wait();
                invoice.run(Scenario::Standard, None).unwrap()
            };
            let left = scope.spawn(run);
            let right = scope.spawn(run);
            assert_eq!(
                left.join().unwrap().seed.run,
                right.join().unwrap().seed.run
            );
        });
        let current = invoice.snapshot().unwrap().unwrap();
        assert_eq!(current.status, Status::AwaitingApproval);
        assert_eq!(current.turns, 5);
        let audit = invoice.audit().unwrap();
        assert_eq!(
            audit
                .iter()
                .filter(|e| e.kind == EventKind::Planned)
                .count(),
            1
        );
        assert_eq!(
            audit
                .iter()
                .filter(|e| e.kind == EventKind::Reserved)
                .count(),
            3
        );
    }
}
