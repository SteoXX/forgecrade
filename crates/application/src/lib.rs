//! Typed, in-process interface shared by the desktop and headless integration tests.
//!
//! The desktop session owns an exclusive process lock. Short mutations serialize on
//! the SQLite owner. No database or project lock is held during an external check.
#![forbid(unsafe_code)]

mod archive;
mod atlas;
mod checks;
mod fixtures;
mod intents;
pub use fixtures::{InvoiceActivity, InvoiceCommand, ReservationObserver};
mod minutes;
mod projects;
mod receipts;
mod suggestions;
mod t3_check;
mod task;

pub use t3_check::{OfflineFailure, OfflineStage, OfflineSummary, StockDiagnostic, T3Diagnostic};

pub use forgecrade_archive::{RestoreReport, SnapshotSummary};
pub use forgecrade_domain::*;
pub use forgecrade_invoice as invoice;
pub use forgecrade_minutes as minutes_profile;
pub use forgecrade_minutes::{
    MinutesEvidence, MinutesGate, MinutesProject, MinutesStatus, MinutesView,
};
pub use forgecrade_persistence::{
    AuditActor, AuditEvent, AuditKind, BackupSummary, FixtureAction, FixtureChoice,
    FixtureDecision, FixtureProject, FixtureProjection, FixtureRun, FixtureStatus, FixtureTask,
    TaskEvent, TaskFailure, TaskGate, TaskRuntime, TaskState, TaskTransition,
};
use forgecrade_persistence::{Store, StoreError};
use forgecrade_platform::Instance;
pub use forgecrade_text::CandidateReview;
use forgecrade_text::TextWorkflow;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::{Semaphore, watch};
use tokio_util::sync::CancellationToken;

use projects::Prepared;

/// Only these operator actions can enter the application from the desktop.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Command {
    /// Read the registry and the currently selected project.
    Refresh,
    /// Bind an explicitly selected local repository.
    Register(PathBuf),
    /// Change the visible project.
    Select(ProjectId),
    /// Change the verification policy, superseding pending requests.
    Configure(Profile),
    /// Reset to intake only.
    Reset,
    /// Record a request against an exact local branch head.
    Start(IntakeRequest),
    /// Answer the current question.
    Clarify(RunId, String),
    /// Authorize one check of the committed files.
    Authorize(RunId),
    /// Ask the manual planner for a bound graph or clarification.
    Compose(RunId, TextSelection),
    /// Ask the deterministic peer for a single proposal based on the request text.
    Suggest(RunId),
    /// Authorize one pinned networkless T3 suggestion against the standard pair.
    SuggestOffline(RunId, PathBuf),
    /// Stop a still-open planner reservation without redispatch.
    CancelPlanner(RunId, AttemptId),
    /// Confirm the displayed proposal and authorize a local workflow.
    ConfirmLaunch(RunId, Confirmation),
    /// Confirm the exact T3 proposal and separately authorize three networkless roles.
    LaunchOffline(RunId, Confirmation, PathBuf),
    /// Start the exact manual plan from the displayed revision.
    Launch(RunId),
    /// Stop dispatching work on this revision.
    Pause(RunId),
    /// Decide whether to deliver the candidate shown at the gate.
    Decide(RunId, WorkGate, Choice),
    /// Export a validated, immutable SQLite copy in this directory.
    Backup(PathBuf),
    /// Validate a historical copy in an isolated scratch folder.
    Restore {
        /// Database copy to inspect.
        source: PathBuf,
        /// Independently retained SHA-256 of that copy.
        digest: String,
    },
}

/// A registered project in the navigation rail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectSummary {
    /// Persistent identifier independent of display name.
    pub id: ProjectId,
    /// Name of the selected Git folder.
    pub name: String,
}

/// Confirmation that a copy passed a scratch restore without activating it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoreSummary {
    /// Project count in the copy.
    pub projects: usize,
    /// Validated file digest.
    pub sha256: String,
}

/// A self-contained, validated desktop view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// All explicitly registered projects.
    pub projects: Vec<ProjectSummary>,
    /// Window requests still awaiting receipt confirmation, scoped to this selection.
    pub pending: Vec<CommandScope>,
    /// Current selection and history.
    pub selected: Option<ProjectView>,
    /// Actual current local heads of the selected repository.
    pub branches: Vec<LocalBranch>,
    /// Availability of the isolated target project check runner.
    pub checks_available: bool,
    /// Last completed backup in this session.
    pub last_backup: Option<String>,
    /// Last completed restore verification.
    pub last_restore: Option<RestoreSummary>,
}

/// Stable user-facing messages. Paths, command output and payloads stay private.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum AppError {
    /// Historical or partially materialized state is never an operational profile.
    #[error("Copia storica in sola lettura. Usa il profilo originale per le operazioni.")]
    HistoricalState,
    /// Exclusive ownership or the private data directory is unavailable.
    #[error("Archivio privato non disponibile. Verifica i permessi o chiudi l’altra istanza.")]
    Locked,
    /// A separate Invoice journal cannot fit in a single primary SQLite copy.
    #[error(
        "Backup SQLite incompleto. Usa l’archivio completo per includere il registro Invoice separato."
    )]
    FullArchiveRequired,
    /// Historical evidence does not match the journal or archive manifest.
    #[error(
        "Le prove dell’archivio non corrispondono al registro. Conserva gli originali per la verifica."
    )]
    InvalidArchiveEvidence,
    /// Invalid data or a local disk error.
    #[error("Impossibile verificare il registro locale. Conserva lo stato e riprova.")]
    Storage,
    /// Wrong project, changed input or expired authorization.
    #[error("Richiesta non valida o stato cambiato. Rileggi il progetto e verifica i dati.")]
    Stale,
    /// The selected folder did not pass Git identity checks.
    #[error("Verifica la cartella Git, il branch e la revisione selezionata.")]
    Git,
    /// All workers or a writer are busy.
    #[error("Operazione già in corso. Rileggi lo stato prima di riprovare.")]
    Busy,
    /// Required isolation or evidence unavailable.
    #[error("Verifica isolata non disponibile in questo ambiente.")]
    Unavailable,
    /// A remote or local effect has no confirmed receipt.
    #[error("Esito da riconciliare. Rileggi il registro prima di un nuovo invio.")]
    Uncertain,
}

impl From<StoreError> for AppError {
    fn from(value: StoreError) -> Self {
        match value {
            StoreError::Busy => Self::Busy,
            StoreError::Conflict(_) => Self::Stale,
            _ => Self::Storage,
        }
    }
}

impl From<forgecrade_git::GitError> for AppError {
    fn from(_: forgecrade_git::GitError) -> Self {
        Self::Git
    }
}

impl From<DomainError> for AppError {
    fn from(_: DomainError) -> Self {
        Self::Stale
    }
}

fn now() -> Result<u64, AppError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| d.as_millis().try_into().ok())
        .ok_or(AppError::Storage)
}

async fn prepare_root(
    operation: impl FnOnce() -> std::io::Result<PathBuf> + Send + 'static,
) -> Result<PathBuf, AppError> {
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|_| AppError::Storage)?
        .map_err(state_error)
}

#[tokio::test(flavor = "current_thread")]
async fn slow_root_keeps_session_timer_runnable() {
    let (ready, entered) = tokio::sync::oneshot::channel();
    let (release, latch) = std::sync::mpsc::channel();
    let worker = tokio::spawn(prepare_root(move || {
        ready.send(()).unwrap();
        latch
            .recv_timeout(std::time::Duration::from_secs(3))
            .map_err(std::io::Error::other)?;
        Ok(PathBuf::from("fixture"))
    }));
    entered.await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    release.send(()).unwrap();
    assert_eq!(worker.await.unwrap().unwrap(), PathBuf::from("fixture"));
}

fn state_error(error: std::io::Error) -> AppError {
    if error
        .get_ref()
        .is_some_and(|e| e.is::<forgecrade_platform::HistoricalState>())
    {
        AppError::HistoricalState
    } else {
        AppError::Locked
    }
}

struct Session {
    owner: Instance,
    database: PathBuf,
    invoice: PathBuf,
    rebound_minutes: Option<forgecrade_minutes::Minutes>,
    store: Store,
    selected: Option<ProjectId>,
    checks_available: bool,
    backup: Option<String>,
    restore: Option<RestoreSummary>,
}

/// Cloneable session handle. All blocking I/O runs on the blocking pool.
#[derive(Clone)]
pub struct Client {
    session: Arc<Mutex<Session>>,
    invoice_supported: bool,
    invoice_activity: watch::Sender<(Option<invoice::Control>, InvoiceActivity)>,
    invoice_resume_gate: Arc<Mutex<()>>,
    invoice_reserved: Option<fixtures::ReservationObserver>,
    changes: watch::Sender<u64>,
    checks: Arc<Semaphore>,
    text: Arc<TextWorkflow>,
    cancellation: CancellationToken,
    _lifetime: Arc<tokio_util::sync::DropGuard>,
}

impl Client {
    /// Open an isolated benchmark with the exact verified synthetic Catalog graph.
    /// The optional notification channel injects reply loss on successful delivery.
    pub async fn open_catalog_at(
        root: PathBuf,
        source: forgecrade_git::Repository,
        lost_reply: Option<tokio::sync::mpsc::Sender<()>>,
    ) -> Result<Self, AppError> {
        let mut client = Self::open_at(root).await?;
        let text = Arc::unwrap_or_clone(client.text);
        client.text = Arc::new(
            tokio::task::spawn_blocking(move || {
                let text = text.with_catalog(&source)?;
                match lost_reply {
                    Some(channel) => text.lose_catalog_reply(channel),
                    None => Ok(text),
                }
            })
            .await
            .map_err(|_| AppError::Storage)?
            .map_err(|_| AppError::Unavailable)?,
        );
        Ok(client)
    }

    /// Open native private storage without searching the user's project directories.
    pub async fn open() -> Result<Self, AppError> {
        let root = prepare_root(forgecrade_platform::data_root).await?;
        Self::open_at(root).await
    }

    /// Open one specific application root, also used for isolated end-to-end testing.
    pub async fn open_at(root: PathBuf) -> Result<Self, AppError> {
        Self::open_observed(root, None).await
    }

    /// Observe committed local reservations outside SQLite and before their Git effects.
    pub async fn open_observed(
        root: PathBuf,
        invoice_reserved: Option<fixtures::ReservationObserver>,
    ) -> Result<Self, AppError> {
        let (mut session, text, invoice_supported, resume) =
            tokio::task::spawn_blocking(move || {
                let owner = Instance::acquire(&root).map_err(state_error)?;
                let root = owner.root().to_path_buf();
                let database = receipts::database(&root)?;
                let mut store = Store::open(&database)?;
                let invoice = fixtures::journal(&root, &database, &store)?;
                checks::recover(&mut store, &database)?;
                suggestions::recover(&mut store, &database)?;
                let supported = invoice::Invoice::execution_supported();
                let resume = if supported {
                    invoice::Invoice::open(&invoice, &root.join("invoice"))
                        .and_then(|engine| {
                            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
                            {
                                engine.recover_authorization()?;
                                if invoice::OfflineInvoice::consolidate(
                                    &engine,
                                    &tokio::runtime::Handle::current(),
                                )
                                .is_err()
                                {
                                    tracing::warn!("invoice receipt reconciliation incomplete");
                                }
                            }
                            engine.pending_resume_command()
                        })
                        .map_err(|_| AppError::Uncertain)?
                } else {
                    None
                };
                let text = TextWorkflow::new(database.clone(), root);
                Ok::<_, AppError>((
                    Session {
                        owner,
                        database,
                        invoice,
                        rebound_minutes: None,
                        store,
                        selected: None,
                        checks_available: false,
                        backup: None,
                        restore: None,
                    },
                    text,
                    supported,
                    resume,
                ))
            })
            .await
            .map_err(|_| AppError::Storage)??;
        session.checks_available = forgecrade_runtime::probe_check_support().await;
        tracing::info!(name:"desktop.session.opened", checks_available = session.checks_available);
        let cancellation = CancellationToken::new();
        let client = Self {
            session: Arc::new(Mutex::new(session)),
            invoice_supported,
            invoice_reserved,
            invoice_activity: watch::channel((None, InvoiceActivity::Idle)).0,
            invoice_resume_gate: Arc::new(Mutex::new(())),
            text: Arc::new(text),
            checks: Arc::new(Semaphore::new(STANDALONE_CHECKS)),
            changes: watch::channel(0).0,
            _lifetime: Arc::new(cancellation.clone().drop_guard()),
            cancellation,
        };
        if let Some(expected) = resume {
            client.resume_invoice(expected);
        }
        Ok(client)
    }

    /// Listen for invalidations. Slow readers coalesce updates and refresh from durable state.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    /// Request termination of outstanding isolated commands on window shutdown.
    pub fn cancel(&self) {
        self.cancellation.cancel();
    }

    fn changed(&self) {
        self.changes.send_modify(|seq| *seq = seq.wrapping_add(1));
    }

    async fn blocking<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Session) -> Result<T, AppError> + Send + 'static,
    ) -> Result<T, AppError> {
        let session = Arc::clone(&self.session);
        tokio::task::spawn_blocking(move || {
            let mut locked = session.lock().map_err(|_| AppError::Storage)?;
            job(&mut locked)
        })
        .await
        .map_err(|_| AppError::Uncertain)?
    }

    /// Read, register, select, or inspect a backup. Mutations need a visible revision.
    pub async fn execute(&self, command: Command) -> Result<Snapshot, AppError> {
        self.navigate(command, false).await
    }

    /// Reopen an identical desktop registration after a lost response. The repository
    /// identity, canonical directory and project scope must still match.
    pub async fn register_or_select(&self, directory: PathBuf) -> Result<Snapshot, AppError> {
        self.navigate(Command::Register(directory), true).await
    }

    async fn navigate(&self, command: Command, reopen: bool) -> Result<Snapshot, AppError> {
        let changed = !matches!(command, Command::Refresh);
        let mut snapshot = self
            .blocking(move |state| state.navigate(command, reopen))
            .await?;
        if let Some(selected) = snapshot.selected.as_ref() {
            let project = selected.id;
            let pending: Vec<_> = selected
                .runs
                .iter()
                .filter(|r| {
                    r.workflow.as_ref().is_some_and(|flow| {
                        if flow.mode == WorkMode::Offline
                            && matches!(flow.phase, ApprovalPhase::Paused { .. })
                            && flow.attempts.iter().any(|a| a.outcome.is_none())
                        {
                            return true;
                        }
                        flow.mode != WorkMode::T3
                            && (!snapshot.branches.is_empty()
                                || matches!(
                                    flow.phase,
                                    ApprovalPhase::Paused {
                                        reason: WorkHold::Stopping,
                                        ..
                                    }
                                ))
                            && matches!(
                                flow.phase,
                                ApprovalPhase::Running
                                    | ApprovalPhase::Paused {
                                        reason: WorkHold::Stopping,
                                        ..
                                    }
                                    | ApprovalPhase::Gate(_)
                                    | ApprovalPhase::Approved(_)
                                    | ApprovalPhase::DeliveryUncertain(_)
                            )
                    })
                })
                .map(|r| r.id)
                .collect();
            if !pending.is_empty() {
                let root = self.selected_root(project).await?;
                for run in pending {
                    let view = self
                        .text
                        .reconcile(root, project, run)
                        .await
                        .map_err(|_| AppError::Uncertain)?;
                    snapshot.selected = Some(view);
                }
            }
        }
        if !changed {
            let observed = snapshot.selected.as_ref().map(|view| view.id);
            self.blocking(move |state| {
                if state.selected != observed {
                    return Err(AppError::Stale);
                }
                Ok(())
            })
            .await?;
        }
        if changed {
            self.changed();
        }
        Ok(snapshot)
    }

    async fn selected_root(&self, project: ProjectId) -> Result<Digest, AppError> {
        self.blocking(move |state| {
            if state.selected != Some(project) {
                return Err(AppError::Stale);
            }
            state
                .store
                .projects()?
                .iter()
                .find(|p| p.id == project)
                .and_then(|p| p.root)
                .ok_or(AppError::Stale)
        })
        .await
    }

    /// Read the verified diff and the publication capability of its exact checkout.
    pub async fn candidate_review(
        &self,
        project: ProjectId,
        run: RunId,
    ) -> Result<Option<CandidateReview>, AppError> {
        let root = self.selected_root(project).await?;
        self.text
            .candidate_review(root, project, run)
            .await
            .map_err(|_| AppError::Uncertain)
    }

    /// Recheck the candidate and gate before displaying the diff.
    pub async fn candidate_diff(
        &self,
        project: ProjectId,
        run: RunId,
    ) -> Result<Option<String>, AppError> {
        let root = self.selected_root(project).await?;
        self.text
            .candidate_diff(root, project, run)
            .await
            .map_err(|_| AppError::Uncertain)
    }

    /// Apply a decision only to the project and revision the operator actually saw.
    pub async fn execute_for(
        &self,
        view: &ProjectView,
        command: Command,
    ) -> Result<Snapshot, AppError> {
        self.execute_scoped(view.id, view.version, command).await
    }

    /// Apply a command with only the rendered identity and version as its precondition.
    pub async fn execute_scoped(
        &self,
        project: ProjectId,
        version: u64,
        command: Command,
    ) -> Result<Snapshot, AppError> {
        if self.cancellation.is_cancelled() {
            return Err(AppError::Unavailable);
        }
        self.execute_intent(
            CommandScope {
                key: OperationId::new(),
                project,
                version,
            },
            command,
        )
        .await
    }

    /// Return the current view only for an exact, durable command. No slot is acquired.
    pub async fn replay_intent(
        &self,
        scope: CommandScope,
        command: &Command,
    ) -> Result<Option<Snapshot>, AppError> {
        let command = command.clone();
        self.blocking(move |state| {
            if state.recorded(scope, &command)? {
                state.navigate(Command::Refresh, false).map(Some)
            } else {
                Ok(None)
            }
        })
        .await
    }

    /// Submit or retry one intent. Retain the original key, version and payload across retries.
    pub async fn execute_intent(
        &self,
        scope: CommandScope,
        command: Command,
    ) -> Result<Snapshot, AppError> {
        if self.cancellation.is_cancelled() {
            return Err(AppError::Unavailable);
        }
        let bundle = match &command {
            Command::LaunchOffline(_, _, path) => Some(path.clone()),
            _ => None,
        };
        let checks = self.checks.clone();
        let workflow = Arc::clone(&self.text);
        let (next, _slot) = self
            .blocking(move |state| {
                let slot = if matches!(command, Command::Authorize(_)) {
                    if state.recorded(scope, &command)? {
                        return Ok((Prepared::Recorded, None));
                    }
                    Some(checks.try_acquire_owned().map_err(|_| AppError::Busy)?)
                } else {
                    None
                };
                Ok((state.prepare(scope, command, &workflow)?, slot))
            })
            .await?;
        match next {
            Prepared::Recorded => (),
            Prepared::Planning(job) => {
                self.changed();
                self.finish_plan(*job).await?;
            }
            Prepared::Check(check) => {
                self.changed();
                self.check(check).await?;
            }
            Prepared::Workflow(root, action) => {
                // The workflow owns two worker futures plus optional T3 transport
                // state. Keep them out of every enclosing desktop and Pilot future.
                let mut operation = Box::pin(self.text.apply_with_bundle(
                    root,
                    *action,
                    bundle,
                    self.cancellation.child_token(),
                ));
                let mut refresh = tokio::time::interval(std::time::Duration::from_millis(350));
                refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tokio::select! {
                        result = &mut operation => {
                            self.changed();
                            result.map_err(|_| AppError::Uncertain)?;
                            break;
                        }
                        _ = refresh.tick() => self.changed(),
                    }
                }
            }
        }
        self.changed();
        self.execute(Command::Refresh).await
    }
}
