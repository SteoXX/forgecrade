use std::{
    fs::{self, OpenOptions, TryLockError},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use forgecrade_domain::{
    APPROVAL_LIFETIME_MS, ApprovalPhase, Choice, Digest, IntakeRun, IntakeStatus, PLAN_MS,
    ProjectAction, ProjectId, ProjectView, RunId, WorkGate, WorkHold, WorkMode, WorkStep, Workflow,
    validate_work,
};
use forgecrade_domain::{PlanSource, TextSelection};
use forgecrade_persistence::{Append, Store, StoreError};
use forgecrade_runtime::QaPhase;
use tokio_util::sync::CancellationToken;

use crate::{
    Result, TextError,
    git::{Profile, WorkRepository},
};

const COMMAND_DEADLINE: Duration = Duration::from_secs(8);

// Keep the T3 request through process qualification and preflight. Only the
// persisted evidence discriminator differs: a historical live T3 event has no
// native process grant and must never acquire one by replay.
fn journal_request(action: &ProjectAction) -> std::borrow::Cow<'_, ProjectAction> {
    let mut record = std::borrow::Cow::Borrowed(action);
    if matches!(
        action,
        ProjectAction::Launch {
            mode: WorkMode::T3,
            ..
        }
    ) && let ProjectAction::Launch { mode, .. } = record.to_mut()
    {
        *mode = WorkMode::Offline;
    }
    record
}

/// Owns the cooperative lifecycle of Text work in a private application state directory.
#[derive(Debug, Clone)]
pub struct TextWorkflow {
    database: PathBuf,
    state: PathBuf,
    catalog: Option<CatalogSource>,
}

#[derive(Debug, Clone)]
struct CatalogSource {
    lost_reply: Option<tokio::sync::mpsc::Sender<()>>,
    path: PathBuf,
    identity: String,
}

#[derive(Clone, Copy)]
pub(crate) struct Scope {
    pub(crate) root: Digest,
    pub(crate) project: ProjectId,
    pub(crate) run: RunId,
}

impl Scope {
    fn step(self, step: WorkStep) -> ProjectAction {
        ProjectAction::Step {
            project: self.project,
            run: self.run,
            step,
        }
    }

    pub(crate) fn run(self, view: &ProjectView) -> Result<&IntakeRun> {
        view.runs
            .iter()
            .find(|run| run.id == self.run)
            .ok_or(TextError::State)
    }
}

pub(crate) struct Control {
    pub(crate) peer: Option<forgecrade_t3::OfflineCheck>,
    pub(crate) scope: Scope,
    pub(crate) deadline: Instant,
    pub(crate) cancel: CancellationToken,
    pub(crate) owner: Arc<fs::File>,
}

impl Control {
    pub(crate) fn check(&self) -> Result<()> {
        check_deadline(&self.cancel, self.deadline)
    }
}

impl TextWorkflow {
    /// References the project database and existing private desktop state directory.
    pub fn new(database: PathBuf, state: PathBuf) -> Self {
        Self {
            database,
            state,
            catalog: None,
        }
    }

    /// Explicitly opts a private benchmark into the synthetic M14 Catalog.
    ///
    /// The catalog must be the exact root, with the full verified graph,
    /// no remotes and a stable repository identity. Normal project use
    /// leaves this capability absent.
    pub fn with_catalog(mut self, source: &forgecrade_git::Repository) -> Result<Self> {
        source.require_local()?;
        if source.head("main")? != forgecrade_git::CATALOG_BASE {
            return Err(TextError::Source);
        }
        source.verify_catalog(forgecrade_git::CATALOG_BASE)?;
        self.catalog = Some(CatalogSource {
            lost_reply: None,
            path: source.path().to_owned(),
            identity: source.identity().to_owned(),
        });
        Ok(self)
    }

    /// Inject loss at the synthetic Catalog worker boundary after durable delivery.
    pub fn lose_catalog_reply(mut self, lost: tokio::sync::mpsc::Sender<()>) -> Result<Self> {
        self.catalog
            .as_mut()
            .ok_or(TextError::Unavailable)?
            .lost_reply = Some(lost);
        Ok(self)
    }

    /// Classifies a source using this coordinator's explicit fixture capability.
    pub fn inspect_source(
        &self,
        repo: &forgecrade_git::Repository,
        run: &IntakeRun,
        selection: &TextSelection,
    ) -> Result<PlanSource> {
        let names = crate::spec::names(selection)?;
        let profile = self.profile(repo, run)?;
        let [module, suite] = crate::git::read_source_for(repo, run, names, profile)?;
        crate::spec::source_kind(names, &module, &suite)
    }

    pub(crate) fn profile(
        &self,
        repo: &forgecrade_git::Repository,
        run: &IntakeRun,
    ) -> Result<Profile> {
        let Some(catalog) = &self.catalog else {
            return Ok(Profile::Flat);
        };
        if catalog.path != repo.path()
            || catalog.identity != repo.identity()
            || run.sha().as_str() != forgecrade_git::CATALOG_BASE
            || run.branch.as_str() != "main"
        {
            return Err(TextError::Source);
        }
        Ok(Profile::Catalog)
    }

    /// Applies a scoped Text launch, decision, or pause.
    ///
    /// Launch waits for the bounded workflow to reach its next terminal or approval phase.
    /// Approval waits for private publication or records the attempt as uncertain.
    /// A concurrent caller can observe SQLite or invoke a scoped pause while work is active.
    ///
    /// # Errors
    ///
    /// Returns an error if command authority, isolated execution or evidence
    /// cannot be verified. An error after a reservation records a safe stop
    /// when storage is available.
    pub async fn apply(
        &self,
        root: Digest,
        action: ProjectAction,
        cancel: CancellationToken,
    ) -> Result<ProjectView> {
        self.apply_with_bundle(root, action, None, cancel).await
    }

    /// Apply a Text command with a separate, explicit grant for the synthetic roles.
    ///
    /// # Errors
    /// An absent or mismatched grant cannot authorize a dispatch.
    pub async fn apply_with_bundle(
        &self,
        root: Digest,
        action: ProjectAction,
        bundle: Option<PathBuf>,
        cancel: CancellationToken,
    ) -> Result<ProjectView> {
        match (&action, bundle.as_ref()) {
            (
                ProjectAction::Launch {
                    mode: WorkMode::T3 | WorkMode::Offline,
                    confirmation: Some(_),
                    ..
                },
                Some(_),
            ) => {}
            (
                ProjectAction::Launch {
                    mode: WorkMode::T3 | WorkMode::Offline,
                    ..
                },
                _,
            )
            | (_, Some(_)) => return Err(TextError::Unavailable),
            _ => {}
        }
        let run = match &action {
            ProjectAction::Launch { run, .. }
            | ProjectAction::Decide { run, .. }
            | ProjectAction::RequestStop { run, .. } => *run,
            _ => return Err(TextError::State),
        };
        let scope = Scope {
            root,
            project: action.project(),
            run,
        };
        if cancel.is_cancelled() {
            return Err(TextError::Stopped);
        }
        self.blocking(move |this| {
            let view = this.read(scope)?;
            if scope
                .run(&view)?
                .workflow
                .as_ref()
                .is_some_and(|flow| flow.mode == WorkMode::T3)
            {
                return Err(TextError::Unavailable);
            }
            Ok(())
        })
        .await?;
        // Journal fences both non-executing commands without acquiring the worker lock.
        if matches!(
            &action,
            ProjectAction::RequestStop { .. }
                | ProjectAction::Decide {
                    choice: Choice::Reject,
                    ..
                }
        ) {
            return self
                .blocking(move |this| {
                    let _permit = this.admission_lock()?;
                    this.append(scope, &action).map(Append::into_value)
                })
                .await;
        }

        let (action, prior, owner) = self
            .blocking(move |this| {
                let prior = this.replayed(scope, &journal_request(&action))?;
                let owner = if prior.is_none() {
                    Some(Arc::new(this.acquire()?))
                } else {
                    None
                };
                Ok((action, prior, owner))
            })
            .await?;
        if let Some(view) = prior {
            return Ok(view);
        }
        let cancel = cancel.child_token();
        let _cancel_on_drop = cancel.clone().drop_guard();
        let peer = if let Some(bundle) = bundle {
            Some(
                forgecrade_t3::OfflineCheck::prepare(bundle, &cancel)
                    .await
                    .map_err(|_| TextError::Unavailable)?,
            )
        } else {
            None
        };
        let control = Control {
            peer,
            scope,
            deadline: Instant::now() + Duration::from_millis(PLAN_MS),
            cancel,
            owner: owner.ok_or(TextError::State)?,
        };
        control.check()?;
        let approved = match &action {
            ProjectAction::Launch {
                mode: WorkMode::Local | WorkMode::Offline | WorkMode::T3,
                ..
            } => None,
            ProjectAction::Decide { gate, .. } => Some(*gate),
            _ => return Err(TextError::Unavailable),
        };
        if approved.is_none() && !forgecrade_runtime::probe_check_support().await {
            control.check()?;
            return Err(TextError::Unavailable);
        }
        let owner = Arc::clone(&control.owner);
        let token = control.cancel.clone();
        let appended = self
            .blocking(move |this| {
                let _owner = owner;
                if let Err(error) = this.preflight(scope, &action) {
                    if let ProjectAction::Decide { gate, .. } = action
                        && matches!(error, TextError::Source | TextError::Git(_))
                    {
                        this.invalidate(scope, gate, WorkHold::Conflict)?;
                    }
                    return Err(error);
                }
                if token.is_cancelled() {
                    return Err(TextError::Stopped);
                }
                this.append(scope, &journal_request(&action))
            })
            .await?;
        if let Append::Replayed(view) = appended {
            return Ok(view);
        }

        let result = if let Some(gate) = approved {
            self.publish(&control, gate).await
        } else {
            forgecrade_runtime::with_text_owner(Arc::clone(&control.owner), self.execute(&control))
                .await?
        };
        match result {
            Ok(()) => {
                if approved.is_some()
                    && let Some(lost) = self
                        .catalog
                        .as_ref()
                        .and_then(|catalog| catalog.lost_reply.as_ref())
                {
                    lost.try_send(()).map_err(|_| TextError::State)?;
                    return Err(TextError::State);
                }
                self.blocking(move |this| this.read(scope)).await
            }
            Err(error) => {
                let reason = if approved.is_some() {
                    WorkHold::Ambiguous
                } else {
                    hold_reason(&error)
                };
                self.hold(&control, reason).await?;
                tracing::debug!(?reason, "Text workflow held");
                Err(error)
            }
        }
    }

    /// Reconciles an orphaned run or a consumed approval from durable evidence.
    ///
    /// An owner lock prevents reconciliation from changing the state of active work.
    /// The method never dispatches, re-runs QA, or republishes a private reference.
    ///
    /// # Errors
    ///
    /// Returns an error if scoped state cannot be read or a reconciliation
    /// transition cannot be recorded.
    pub async fn reconcile(
        &self,
        root: Digest,
        project: ProjectId,
        run: RunId,
    ) -> Result<ProjectView> {
        let scope = Scope { root, project, run };
        self.blocking(move |this| {
            let _owner = match this.acquire() {
                Ok(owner) => owner,
                Err(TextError::Busy) => return this.read(scope),
                Err(error) => return Err(error),
            };
            let view = this.read(scope)?;
            let Some(flow) = scope.run(&view)?.workflow.as_ref() else {
                return Ok(view);
            };
            if flow.mode == WorkMode::T3 {
                return Ok(view);
            }
            if flow.mode == WorkMode::Offline {
                this.reconcile_text_evidence(scope, flow)?;
            }
            match flow.phase {
                ApprovalPhase::Paused {
                    reason: WorkHold::Stopping,
                    gate: None,
                } => {
                    // The exclusive lease is unavailable until both worker and QA namespace leave.
                    this.append_step(
                        scope,
                        WorkStep::Hold {
                            reason: WorkHold::Stopped,
                        },
                    )?;
                }
                ApprovalPhase::Running => {
                    this.append_step(
                        scope,
                        WorkStep::Hold {
                            reason: WorkHold::Ambiguous,
                        },
                    )?;
                }
                ApprovalPhase::DeliveryUncertain(gate) | ApprovalPhase::Approved(gate) => {
                    let recovered = this.verify_publication(scope, gate, &view);
                    if recovered.is_ok() {
                        this.append_step(
                            scope,
                            WorkStep::Delivered {
                                candidate: gate.candidate,
                            },
                        )?;
                    } else if matches!(flow.phase, ApprovalPhase::Approved(_)) {
                        this.append_step(
                            scope,
                            WorkStep::Hold {
                                reason: WorkHold::Ambiguous,
                            },
                        )?;
                    }
                }
                ApprovalPhase::Gate(gate) => {
                    if now()? >= gate.expires_at {
                        this.invalidate(scope, gate, WorkHold::Expired)?;
                    } else if this.verify_candidate(scope, &view).is_err() {
                        this.invalidate(scope, gate, WorkHold::Conflict)?;
                    }
                }
                ApprovalPhase::Paused { .. }
                | ApprovalPhase::Rejected(_)
                | ApprovalPhase::Delivered(_) => {}
            }
            this.read(scope)
        })
        .await
    }

    /// Reads the diff only while the same unexpired gate and evidence remain current.
    ///
    /// # Errors
    ///
    /// Returns an error if fetching the scoped state or verified diff fails.
    pub async fn candidate_diff(
        &self,
        root: Digest,
        project: ProjectId,
        run: RunId,
    ) -> Result<Option<String>> {
        Ok(self
            .candidate_review(root, project, run)
            .await?
            .map(|review| review.diff))
    }

    /// Verify the candidate and distinguish observation from publication authority.
    pub async fn candidate_review(
        &self,
        root: Digest,
        project: ProjectId,
        run: RunId,
    ) -> Result<Option<crate::CandidateReview>> {
        let scope = Scope { root, project, run };
        self.blocking(move |this| {
            let view = this.read(scope)?;
            let request = scope.run(&view)?;
            let Some(ApprovalPhase::Gate(gate)) = request.workflow.as_ref().map(|flow| flow.phase)
            else {
                return Ok(None);
            };
            if now()? >= gate.expires_at {
                return Ok(None);
            }
            let work = this.verify_candidate(scope, &view)?;
            let diff = work.diff(request.sha(), gate.candidate)?;
            let current = this.read(scope)?;
            if now()? >= gate.expires_at || phase(scope, &current)? != ApprovalPhase::Gate(gate) {
                return Ok(None);
            }
            Ok(Some(crate::CandidateReview {
                diff,
                can_publish: work.owned().is_ok(),
            }))
        })
        .await
    }

    fn preflight(&self, scope: Scope, action: &ProjectAction) -> Result<()> {
        let view = self.read(scope)?;
        if action.expected_version() != Some(view.version) {
            return Err(TextError::State);
        }
        let run = scope.run(&view)?;
        match action {
            ProjectAction::Launch {
                sha, mode, plan, ..
            } => {
                let binding = plan.binding.as_ref().ok_or(TextError::State)?;
                crate::git::verify_planner(&self.state, run)?;
                if matches!(mode, WorkMode::T3 | WorkMode::Offline)
                    && (!binding.selection.supports_offline_roles()
                        || binding.source != PlanSource::Standard)
                {
                    return Err(TextError::Unavailable);
                }
                if run.status != IntakeStatus::Ready
                    || run.sha() != *sha
                    || run.proposal.as_ref() != Some(plan)
                {
                    return Err(TextError::State);
                }
                validate_work(run, plan, scope.project)?;
                let source = self.source(scope, Instant::now() + COMMAND_DEADLINE)?;
                if self.inspect_source(&source, run, &binding.selection)? != binding.source {
                    return Err(TextError::Source);
                }
            }
            ProjectAction::Decide {
                gate,
                choice: Choice::Approve,
                ..
            } => {
                if phase(scope, &view)? != ApprovalPhase::Gate(*gate) || now()? >= gate.expires_at {
                    return Err(TextError::State);
                }
                self.verify_candidate(scope, &view)?.owned()?;
            }
            _ => return Err(TextError::State),
        }
        Ok(())
    }

    pub(crate) fn read(&self, scope: Scope) -> Result<ProjectView> {
        Ok(Store::open(&self.database)?.read_project(scope.root, scope.project)?)
    }

    fn replayed(&self, scope: Scope, action: &ProjectAction) -> Result<Option<ProjectView>> {
        let mut store = Store::open(&self.database)?;
        let existing = store
            .project_events(scope.root, scope.project)?
            .into_iter()
            .find(|event| event.data.key() == action.key());
        if let Some(event) = existing {
            if !event.data.same_request(action) {
                return Err(TextError::State);
            }
            return Ok(Some(store.read_project(scope.root, scope.project)?));
        }
        Ok(None)
    }

    fn append(&self, scope: Scope, action: &ProjectAction) -> Result<Append<ProjectView>> {
        self.append_at(scope, action, now()?)
    }

    fn append_at(
        &self,
        scope: Scope,
        action: &ProjectAction,
        at: u64,
    ) -> Result<Append<ProjectView>> {
        Ok(Store::open(&self.database)?.append_project_event(scope.root, action, at)?)
    }

    pub(crate) fn append_step(&self, scope: Scope, step: WorkStep) -> Result<ProjectView> {
        self.append(scope, &scope.step(step))
            .map(Append::into_value)
    }

    pub(crate) fn issue_gate(&self, scope: Scope, candidate: forgecrade_domain::Sha) -> Result<()> {
        let at = now()?;
        let gate = WorkGate {
            id: forgecrade_domain::GateId::new(),
            candidate,
            expires_at: at + APPROVAL_LIFETIME_MS,
        };
        self.append_at(scope, &scope.step(WorkStep::Gate { gate }), at)?;
        Ok(())
    }

    pub(crate) fn source(
        &self,
        scope: Scope,
        deadline: Instant,
    ) -> Result<forgecrade_git::Repository> {
        let store = Store::open(&self.database)?;
        let project = store
            .projects_in(scope.root)?
            .into_iter()
            .find(|project| project.id == scope.project)
            .ok_or(TextError::Source)?;
        let path = store
            .project_directory(scope.project)?
            .ok_or(TextError::Source)?;
        let repo = forgecrade_git::Repository::inspect_before(&path, deadline)?;
        let identity = project.identity.ok_or(TextError::Source)?;
        if repo.scope() != scope.root.as_str() || repo.identity() != identity.as_str() {
            return Err(TextError::Source);
        }
        Ok(repo)
    }

    pub(crate) fn workspace(&self) -> Result<PathBuf> {
        let base = fs::canonicalize(&self.state)?;
        let directory = base.join("workflows");
        create_private_dir(&directory)?;
        Ok(directory)
    }

    fn admission_lock(&self) -> Result<fs::File> {
        let file = self.lock_file(".text-admission")?;
        file.lock()?;
        Ok(file)
    }

    // Stop and each individual mutation share one short critical section.
    // No database transaction spans the Git command or provider call.
    pub(crate) fn admit_write(
        &self,
        scope: Scope,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> std::result::Result<fs::File, forgecrade_git::GitError> {
        let permit = self
            .admission_lock()
            .map_err(|_| forgecrade_git::GitError::Unverified)?;
        self.running(scope)
            .and_then(|_| check_deadline(cancel, deadline))
            .map_err(|_| forgecrade_git::GitError::Unverified)?;
        Ok(permit)
    }

    fn lock_file(&self, name: &str) -> Result<fs::File> {
        let path = self.workspace()?.join(name);
        let file = match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                if !fs::symlink_metadata(&path)?.file_type().is_file() {
                    return Err(TextError::Source);
                }
                OpenOptions::new().read(true).write(true).open(&path)?
            }
            Err(error) => return Err(error.into()),
        };
        let opened = file.metadata()?;
        let current = fs::symlink_metadata(&path)?;
        if !current.file_type().is_file() || !opened.is_file() || !same_file(&opened, &current) {
            return Err(TextError::Source);
        }
        Ok(file)
    }

    fn acquire(&self) -> Result<fs::File> {
        let file = self.lock_file(".text-owner")?;
        // Namespace owners inherit a duplicate. Never unlock while such a child is alive.
        // An unrelated fork briefly inherits close-on-exec descriptors. Bound the
        // grace period on this blocking worker and still require an exclusive lock.
        for attempt in 0..=10 {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(TryLockError::WouldBlock) if attempt < 10 => {
                    std::thread::sleep(Duration::from_millis(2))
                }
                Err(TryLockError::WouldBlock) => return Err(TextError::Busy),
                Err(TryLockError::Error(error)) => return Err(error.into()),
            }
        }
        Err(TextError::Busy)
    }

    pub(crate) fn running(&self, scope: Scope) -> Result<ProjectView> {
        let view = self.read(scope)?;
        if phase(scope, &view)? != ApprovalPhase::Running {
            return Err(TextError::Stopped);
        }
        Ok(view)
    }

    fn verify_candidate(&self, scope: Scope, view: &ProjectView) -> Result<WorkRepository> {
        // A Catalog decision rechecks over 5,000 checkout paths and the
        // authenticated graphs before transferring any objects.
        let budget = if self.catalog.is_some() {
            Duration::from_secs(45)
        } else {
            COMMAND_DEADLINE
        };
        let deadline = Instant::now() + budget;
        let run = scope.run(view)?;
        let source = self.source(scope, deadline)?;
        let profile = self.profile(&source, run)?;
        let work = WorkRepository::open(&self.workspace()?, source, run, profile)?;
        work.verify(run)?;
        Ok(work)
    }

    fn invalidate(&self, scope: Scope, gate: WorkGate, reason: WorkHold) -> Result<()> {
        let current = self.read(scope)?;
        if phase(scope, &current)? == ApprovalPhase::Gate(gate) {
            match self.append_step(scope, WorkStep::Hold { reason }) {
                Ok(_) | Err(TextError::Journal(StoreError::Conflict(_))) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn verify_publication(&self, scope: Scope, gate: WorkGate, view: &ProjectView) -> Result<()> {
        let work = self.verify_candidate(scope, view)?;
        work.confirm(scope.run(view)?, gate)
    }

    async fn publish(&self, control: &Control, gate: WorkGate) -> Result<()> {
        control.check()?;
        let scope = control.scope;
        let owner = Arc::clone(&control.owner);
        let cancel = control.cancel.clone();
        self.blocking(move |this| {
            let _owner = owner;
            let view = this.read(scope)?;
            if phase(scope, &view)? != ApprovalPhase::Approved(gate) {
                return Err(TextError::State);
            }
            let work = this.verify_candidate(scope, &view)?;
            work.publish(scope.run(&view)?, gate, || {
                !cancel.is_cancelled()
                    && now().is_ok_and(|at| at < gate.expires_at)
                    && this.read(scope).is_ok_and(|view| {
                        phase(scope, &view)
                            .is_ok_and(|phase| phase == ApprovalPhase::Approved(gate))
                    })
            })?;
            this.append_step(
                scope,
                WorkStep::Delivered {
                    candidate: gate.candidate,
                },
            )?;
            Ok(())
        })
        .await
    }

    async fn hold(&self, control: &Control, reason: WorkHold) -> Result<()> {
        for attempt in 1..=12 {
            let scope = control.scope;
            let owner = Arc::clone(&control.owner);
            let result = self
                .blocking(move |this| {
                    let _owner = owner;
                    let view = this.read(scope)?;
                    match phase(scope, &view)? {
                        ApprovalPhase::Paused {
                            reason: WorkHold::Stopping,
                            ..
                        } => {
                            // Only the owner can acknowledge after execute has joined its checks.
                            this.append_step(
                                scope,
                                WorkStep::Hold {
                                    reason: WorkHold::Stopped,
                                },
                            )?;
                        }
                        ApprovalPhase::Running | ApprovalPhase::Approved(_) => {
                            this.append_step(scope, WorkStep::Hold { reason })?;
                        }
                        _ => {}
                    }
                    Ok(())
                })
                .await;
            if matches!(result, Err(TextError::Journal(StoreError::Busy))) && attempt < 12 {
                tokio::time::sleep(Duration::from_millis(25 * attempt)).await;
                continue;
            }
            return result;
        }
        Err(TextError::Journal(StoreError::Busy))
    }

    pub(crate) async fn blocking<T: Send + 'static>(
        &self,
        operation: impl FnOnce(Self) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let service = self.clone();
        tokio::task::spawn_blocking(move || operation(service)).await?
    }
}

pub(crate) fn workflow(scope: Scope, view: &ProjectView) -> Result<&Workflow> {
    scope.run(view)?.workflow.as_ref().ok_or(TextError::State)
}

fn phase(scope: Scope, view: &ProjectView) -> Result<ApprovalPhase> {
    Ok(workflow(scope, view)?.phase)
}

pub(crate) fn check_deadline(cancel: &CancellationToken, deadline: Instant) -> Result<()> {
    if cancel.is_cancelled() {
        return Err(TextError::Stopped);
    }
    if Instant::now() >= deadline {
        return Err(TextError::Timeout);
    }
    Ok(())
}

pub(crate) fn now() -> Result<u64> {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .and_then(|value| u64::try_from(value.as_millis()).ok())
        .ok_or(TextError::State)
}

pub(crate) fn create_private_dir(path: &Path) -> Result<()> {
    match forgecrade_platform::private_directory().create(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let metadata = fs::symlink_metadata(path)?;
            if !metadata.file_type().is_dir() {
                return Err(TextError::Source);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if metadata.permissions().mode() & 0o077 != 0 {
                    return Err(TextError::Source);
                }
            }
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

#[cfg(unix)]
fn same_file(opened: &fs::Metadata, current: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    opened.dev() == current.dev() && opened.ino() == current.ino() && current.nlink() == 1
}

#[cfg(not(unix))]
fn same_file(opened: &fs::Metadata, current: &fs::Metadata) -> bool {
    opened
        .created()
        .ok()
        .zip(current.created().ok())
        .is_some_and(|(a, b)| a == b)
}

fn hold_reason(error: &TextError) -> WorkHold {
    match error {
        TextError::Stopped => WorkHold::Stopped,
        TextError::Timeout => WorkHold::Timeout,
        TextError::Qa(QaPhase::Acceptance) => WorkHold::QaAcceptance,
        TextError::Qa(QaPhase::Generated) => WorkHold::QaGenerated,
        TextError::Git(forgecrade_git::GitError::Collision) | TextError::Source => {
            WorkHold::Conflict
        }
        _ => WorkHold::Ambiguous,
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
