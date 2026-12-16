//! Offline pilot and maintenance trials on synthetic local fixtures.
#![forbid(unsafe_code)]

mod audit;
mod benchmark;
mod catalog;
mod operator;

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use forgecrade_application::{
    AppError, ApprovalPhase, Branch, Choice, Client, Command, IntakeRequest, IntakeStatus,
    Priority, Profile, ProjectId, ProjectView, RunId, Sha, Snapshot, TextOperation, TextSelection,
    WorkFile,
};
use forgecrade_git::{GitError, IsolatedRepository, Repository};
use forgecrade_persistence::{Store, StoreError};
use serde::Serialize;
use tokio::sync::Semaphore;

pub use audit::{AttemptAudit, Audit, Event, Limits, Reason, RunAudit, Status};
pub use benchmark::{BenchmarkCase, BenchmarkReport, ScaleReport, benchmark, scale, seed_catalog};
pub use catalog::{
    CatalogComparison, CatalogEvidence, CatalogWindow, ForgeCatalogArm, SoloCatalogArm,
    scale_offline,
};

/// Fixed seed branch of the isolated Pilot profile.
pub const BRANCH: &str = "pilot-base";
/// SHA-1 of the original synthetic Pilot baseline.
pub const BASE: &str = "c9b654a8df01c7da6187ff3d49b3f9a807c4833f";
/// Maximum number of lifetime requests in one isolated pilot journal.
pub const REQUESTS: usize = 8;
const MODULE: &[u8] = b"export function format(value) { return value }\n";
const SUITE: &[u8] = b"// Add regression tests here.\n";
const CHECK_REQUEST: &str = "Verifica la base di prova.";
const CHECK_CRITERIA: &str = "Il controllo locale termina con successo.";

type Result<T> = std::result::Result<T, PilotError>;

/// Stable failures for an isolated Pilot operation.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PilotError {
    #[error("the Pilot root, binding, repository or baseline no longer matches")]
    Identity,
    #[error("the Pilot policy refused this request")]
    Policy,
    #[error("the shown Pilot state changed before this request")]
    Stale,
    #[error("the Pilot workload did not yield the expected offline evidence")]
    Evidence,
    #[error("this platform cannot start the isolated Pilot")]
    Unavailable,
    #[error("another Pilot worker owns the active operation")]
    Busy,
    #[error(transparent)]
    Application(#[from] AppError),
    #[error(transparent)]
    Git(#[from] GitError),
    #[error(transparent)]
    Storage(#[from] StoreError),
    #[error(transparent)]
    Domain(#[from] forgecrade_application::DomainError),
    #[error(transparent)]
    Invoice(#[from] forgecrade_invoice::InvoiceError),
    #[error(transparent)]
    Task(#[from] forgecrade_task::TaskError),
    #[error(transparent)]
    Text(#[from] forgecrade_text::TextError),
    #[error(transparent)]
    Archive(#[from] forgecrade_archive::ArchiveError),
    #[error("the Pilot filesystem operation failed")]
    Io(#[from] std::io::Error),
    #[error("the SQLite audit could not be copied")]
    Sqlite(#[from] rusqlite::Error),
    #[error("the Pilot report could not be encoded")]
    Codec(#[from] serde_json::Error),
    #[error("the Pilot worker exited before confirming its result")]
    Worker(#[from] tokio::task::JoinError),
}

/// Fixed identity of a newly seeded Pilot, safe to display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Descriptor {
    pub project: &'static str,
    pub branch: &'static str,
    pub base: &'static str,
}

const DESCRIPTOR: Descriptor = Descriptor {
    project: "Pilot",
    branch: BRANCH,
    base: BASE,
};

/// Access to the one-project, offline Pilot through the in-process application API.
pub struct Pilot {
    client: Client,
    root: PathBuf,
    active: Semaphore,
}

struct Binding {
    repo: PathBuf,
    app: PathBuf,
    db: PathBuf,
    scope: forgecrade_application::Digest,
    identity: forgecrade_application::Digest,
}

impl Pilot {
    /// Seed the original Pilot baseline in a dedicated new directory.
    ///
    /// The directory must be absent. Any partial failed initialization remains
    /// separate from other records and is available for inspection.
    ///
    /// # Errors
    ///
    /// Returns an error if the requested directory already exists, or Git or
    /// SQLite cannot initialize and verify the fixture.
    pub fn initialize(root: &Path) -> Result<Descriptor> {
        require_supported()?;
        let root = std::path::absolute(root)?;
        let parent = root.parent().ok_or(PilotError::Identity)?;
        if fs::canonicalize(parent)? != parent {
            return Err(PilotError::Identity);
        }
        create_private_dir(&root)?;
        let app = root.join("state");
        let projects = root.join("projects");
        create_private_dir(&app)?;
        create_private_dir(&projects)?;
        let repo = IsolatedRepository::create_on_branch(&projects.join("Pilot"), BRANCH)?;
        let sha = repo.seed_as(
            &[("index.mjs", MODULE), ("index.test.mjs", SUITE)],
            "Local pilot baseline",
            "Pilot",
            "pilot@example.invalid",
        )?;
        if sha != BASE {
            return Err(PilotError::Evidence);
        }
        let db = app.join("forgecrade.sqlite");
        private_output(&db)?.sync_all()?;
        Store::open(&db)?;
        let repo = repo.repository();
        let marker = format!("{} {}", repo.scope(), repo.identity());
        let mut file = private_output(&root.join("pilot.id"))?;
        file.write_all(marker.as_bytes())?;
        file.sync_all()?;
        #[cfg(unix)]
        File::open(&root)?.sync_all()?;
        binding(&root)?;
        Ok(DESCRIPTOR)
    }

    /// Open an existing Pilot and take exclusive ownership of its state directory.
    ///
    /// # Errors
    ///
    /// Returns an error when the repository or state changed or another instance
    /// owns the application lock.
    pub async fn open(root: PathBuf) -> Result<Self> {
        require_supported()?;
        let root = std::path::absolute(root)?;
        let owned_root = root.clone();
        let paths = tokio::task::spawn_blocking(move || {
            // Validate policy on a copy before opening the writable application session.
            Pilot::audit(&owned_root)?;
            binding(&owned_root)
        })
        .await??;
        if paths.app != root.join("state") {
            return Err(PilotError::Unavailable);
        }
        let owner = Self {
            client: Client::open_at(paths.app).await?,
            root,
            active: Semaphore::new(1),
        };
        let snapshot = owner.execute(Command::Refresh).await?;
        if let [project] = snapshot.projects.as_slice() {
            owner.execute(Command::Select(project.id)).await?;
        }
        Ok(owner)
    }

    /// Navigate the Pilot without exposing an arbitrary registration or execution root.
    ///
    /// # Errors
    ///
    /// Returns an error for an unrelated repository, unauthorized command or invalid state.
    pub async fn execute(&self, command: Command) -> Result<Snapshot> {
        let binding = self.verify().await?;
        match &command {
            Command::Refresh
            | Command::Select(_)
            | Command::Backup(_)
            | Command::Restore { .. } => {}
            Command::Register(path) if path == &binding.repo => {
                let current = self.client.execute(Command::Refresh).await?;
                if !current.projects.is_empty() {
                    return Err(PilotError::Policy);
                }
            }
            _ => return Err(PilotError::Policy),
        }
        let snapshot = self.client.execute(command).await?;
        validate_snapshot(&snapshot)?;
        Ok(snapshot)
    }

    /// Only a stop for the same still-running launch survives intermediate steps.
    pub fn accepts_revision(view: &ProjectView, version: u64, command: &Command) -> bool {
        if view.version == version {
            return true;
        }
        let Command::Pause(id) = command else {
            return false;
        };
        version < view.version
            && view.runs.iter().any(|run| {
                run.id == *id
                    && run.workflow.as_ref().is_some_and(|flow| {
                        flow.launch_version <= version && flow.phase == ApprovalPhase::Running
                    })
            })
    }

    /// Apply a command to an exact rendered revision under the one-project Pilot policy.
    ///
    /// # Errors
    ///
    /// Returns an error for expired UI state, a disallowed operation, outstanding
    /// work or when the lifetime request quota is exhausted.
    pub async fn execute_for(&self, view: &ProjectView, command: Command) -> Result<Snapshot> {
        self.apply_scoped(view, command, None).await
    }

    /// Retain the renderer key without weakening the one-project policy.
    pub async fn execute_window(
        &self,
        view: &ProjectView,
        scope: forgecrade_application::CommandScope,
        command: Command,
    ) -> Result<Snapshot> {
        if scope.project != view.id {
            return Err(PilotError::Stale);
        }
        if let Some(snapshot) = self.client.replay_intent(scope, &command).await? {
            validate_snapshot(&snapshot)?;
            return Ok(snapshot);
        }
        if !Self::accepts_revision(view, scope.version, &command) {
            return Err(PilotError::Stale);
        }
        self.apply_scoped(view, command, Some(scope)).await
    }

    /// Confirm only a previously recorded intent on the verified Pilot.
    pub async fn recover_window(
        &self,
        scope: forgecrade_application::CommandScope,
    ) -> Result<Snapshot> {
        self.verify().await?;
        let snapshot = self.client.recover_window(scope).await?;
        validate_snapshot(&snapshot)?;
        Ok(snapshot)
    }

    /// Confirm that the Pilot window received the scoped result.
    pub async fn acknowledge_window(
        &self,
        scope: forgecrade_application::CommandScope,
    ) -> Result<()> {
        self.client.acknowledge_window(scope).await?;
        Ok(())
    }

    async fn apply_scoped(
        &self,
        view: &ProjectView,
        command: Command,
        scope: Option<forgecrade_application::CommandScope>,
    ) -> Result<Snapshot> {
        self.verify().await?;
        let _slot = if makes_reservation(&command) {
            Some(self.active.try_acquire().map_err(|_| PilotError::Busy)?)
        } else {
            None
        };
        let active = self.client.execute(Command::Refresh).await?;
        validate_snapshot(&active)?;
        let current = active.selected.ok_or(PilotError::Stale)?;
        if current.id != view.id
            || !Self::accepts_revision(
                &current,
                scope.map_or(view.version, |s| s.version),
                &command,
            )
        {
            return Err(PilotError::Stale);
        }
        match &command {
            Command::Configure(Profile::Build) => return Err(PilotError::Policy),
            Command::Start(request) => {
                if current.runs.len() >= REQUESTS
                    || request.profile == Profile::Build
                    || request.branch.as_str() != BRANCH
                    || request.sha.as_str() != BASE
                {
                    return Err(PilotError::Policy);
                }
            }
            Command::Configure(_)
            | Command::Reset
            | Command::Clarify(_, _)
            | Command::Authorize(_)
            | Command::Compose(_, _)
            | Command::Suggest(_)
            | Command::CancelPlanner(_, _)
            | Command::ConfirmLaunch(_, _)
            | Command::Launch(_)
            | Command::Pause(_)
            | Command::Decide(_, _, _) => {}
            _ => return Err(PilotError::Policy),
        }
        let snapshot = match scope {
            Some(original) => self.client.execute_window(original, command).await?,
            None => self.client.execute_for(&current, command).await?,
        };
        validate_snapshot(&snapshot)?;
        Ok(snapshot)
    }

    /// Return the verified diff while the selected Pilot request awaits a decision.
    ///
    /// # Errors
    ///
    /// Rejects an altered Pilot identity, a different project or unverifiable Git evidence.
    pub async fn candidate_diff(&self, project: ProjectId, run: RunId) -> Result<Option<String>> {
        self.verify().await?;
        Ok(self.client.candidate_diff(project, run).await?)
    }

    /// Verify the pilot checkout before exposing separate review and publication capabilities.
    pub async fn candidate_review(
        &self,
        project: ProjectId,
        run: RunId,
    ) -> Result<Option<forgecrade_application::CandidateReview>> {
        self.verify().await?;
        Ok(self.client.candidate_review(project, run).await?)
    }

    /// Run one fixed synthetic request to its decision gate. An existing request
    /// is returned as-is and does not create another plan.
    ///
    /// # Errors
    ///
    /// Returns an error when the isolated workflow or its resulting review could
    /// not be verified.
    pub async fn run_trial(&self) -> Result<Snapshot> {
        let binding = self.verify().await?;
        let mut snapshot = self.execute(Command::Refresh).await?;
        if snapshot.projects.is_empty() {
            snapshot = self.execute(Command::Register(binding.repo)).await?;
        }
        let mut view = snapshot.selected.ok_or(PilotError::Stale)?;
        if view
            .runs
            .iter()
            .any(|run| !operator::is_standalone_trial(run))
        {
            return self.execute(Command::Refresh).await;
        }
        if view.profile != Profile::Test {
            snapshot = self
                .execute_for(&view, Command::Configure(Profile::Test))
                .await?;
            view = snapshot.selected.ok_or(PilotError::Stale)?;
        }
        let started = self
            .execute_for(
                &view,
                Command::Start(IntakeRequest {
                    branch: Branch::try_from(BRANCH.to_owned())?,
                    sha: BASE.parse()?,
                    profile: Profile::Test,
                    request: "Converti il testo in maiuscolo.".to_owned(),
                    criteria: "\"  LuNa  BLU \" → \"  LUNA  BLU \"".to_owned(),
                    question: String::new(),
                    priority: Priority::Normal,
                    seconds: 15,
                }),
            )
            .await?;
        let view = started.selected.ok_or(PilotError::Stale)?;
        let run = view.runs.first().ok_or(PilotError::Evidence)?.id;
        let selection = TextSelection {
            operations: vec![TextOperation::Upper],
            files: vec![WorkFile::Index, WorkFile::IndexTest],
            input: "  LuNa  BLU ".to_owned(),
            expected: "  LUNA  BLU ".to_owned(),
        };
        let suggested = self.execute_for(&view, Command::Suggest(run)).await?;
        let view = suggested.selected.ok_or(PilotError::Stale)?;
        let observed = view
            .runs
            .iter()
            .find(|item| item.id == run)
            .ok_or(PilotError::Evidence)?;
        let plan = observed
            .proposal
            .as_ref()
            .and_then(|proposal| proposal.binding.as_ref())
            .ok_or(PilotError::Evidence)?;
        let pending = observed.planning.as_ref().ok_or(PilotError::Evidence)?;
        if plan.selection != selection {
            return Err(PilotError::Evidence);
        }
        let confirmation = forgecrade_application::Confirmation {
            attempt: pending.id,
            digest: pending.digest.ok_or(PilotError::Evidence)?,
            selection,
        };
        let outcome = self
            .execute_for(&view, Command::ConfirmLaunch(run, confirmation))
            .await?;
        let review = outcome
            .selected
            .as_ref()
            .and_then(|view| view.runs.first())
            .and_then(|run| run.workflow.as_ref())
            .ok_or(PilotError::Evidence)?;
        if !matches!(review.phase, ApprovalPhase::Gate(_)) {
            return Err(PilotError::Evidence);
        }
        Ok(outcome)
    }

    /// Decide on the unique live Pilot gate only if its candidate matches the caller's SHA.
    ///
    /// # Errors
    ///
    /// Returns an error if there is another pending gate, the SHA differs, or
    /// the authorized publication cannot be verified.
    pub async fn decide(&self, candidate: Sha, choice: Choice) -> Result<Snapshot> {
        let snapshot = self.execute(Command::Refresh).await?;
        let view = snapshot.selected.ok_or(PilotError::Stale)?;
        let mut pending = view.runs.iter().filter_map(|run| {
            let flow = run.workflow.as_ref()?;
            if let ApprovalPhase::Gate(gate) = flow.phase {
                Some((run.id, gate))
            } else {
                None
            }
        });
        let (run, gate) = pending.next().ok_or(PilotError::Stale)?;
        if pending.next().is_some() || gate.candidate != candidate {
            return Err(PilotError::Stale);
        }
        self.execute_for(&view, Command::Decide(run, gate, choice))
            .await
    }

    /// Capture the validated Pilot SQLite state and Git evidence as an immutable archive.
    ///
    /// # Errors
    ///
    /// Returns an error if state or Git evidence cannot be authenticated in a scratch restore.
    pub async fn snapshot_history(&self) -> Result<forgecrade_application::SnapshotSummary> {
        let binding = self.verify().await?;
        let _slot = self.active.try_acquire().map_err(|_| PilotError::Busy)?;
        let snapshot = self.client.execute(Command::Refresh).await?;
        validate_snapshot(&snapshot)?;
        if let Some(view) = snapshot.selected {
            tokio::task::spawn_blocking(move || {
                let repo = Repository::inspect(&binding.repo)?;
                for run in view.runs {
                    let Some(flow) = run.workflow else { continue };
                    if let ApprovalPhase::Delivered(gate) = flow.phase {
                        repo.confirm_text(
                            run.id.as_str().parse().map_err(|_| PilotError::Identity)?,
                            gate.id.as_str().parse().map_err(|_| PilotError::Identity)?,
                            gate.candidate.as_str(),
                            &["index.mjs", "index.test.mjs"],
                        )?;
                    }
                }
                Ok::<_, PilotError>(())
            })
            .await??;
        }
        Ok(self.client.archive_capture().await?)
    }

    /// Restore the selected manifest into a new inactive historical directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the manifest or its recorded Pilot scope and evidence disagree.
    pub async fn restore_history(
        &self,
        digest: forgecrade_application::Digest,
    ) -> Result<forgecrade_application::RestoreReport> {
        let binding = self.verify().await?;
        Ok(tokio::task::spawn_blocking(move || {
            forgecrade_archive::restore(&binding.app, digest, Some(binding.scope))
        })
        .await??)
    }

    /// Observe the Pilot journal from an isolated SQLite copy, including the committed WAL.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid identity, busy or corrupt journal, or a
    /// record outside the offline Pilot policy.
    pub fn audit(root: &Path) -> Result<Audit> {
        audit::inspect(root, binding(root)?)
    }

    async fn verify(&self) -> Result<Binding> {
        let root = self.root.clone();
        tokio::task::spawn_blocking(move || binding(&root)).await?
    }
}

fn makes_reservation(command: &Command) -> bool {
    matches!(
        command,
        Command::Authorize(_)
            | Command::Suggest(_)
            | Command::Launch(_)
            | Command::ConfirmLaunch(_, _)
    )
}

fn validate_snapshot(snapshot: &Snapshot) -> Result<()> {
    if snapshot.projects.len() > 1
        || snapshot
            .projects
            .iter()
            .any(|project| project.name != "Pilot")
    {
        return Err(PilotError::Policy);
    }
    if let Some(view) = &snapshot.selected {
        validate_view(view)?;
    }
    Ok(())
}

pub(crate) fn validate_view(view: &ProjectView) -> Result<()> {
    if view.name != "Pilot" || view.profile == Profile::Build || view.runs.len() > REQUESTS {
        return Err(PilotError::Policy);
    }
    if view
        .runs
        .iter()
        .filter(|run| run.status == IntakeStatus::Checking)
        .count()
        > 1
    {
        return Err(PilotError::Policy);
    }
    for run in &view.runs {
        if run.request.profile == Profile::Build
            || run.request.branch.as_str() != BRANCH
            || run.request.sha.as_str() != BASE
            || run.workflow.as_ref().is_some_and(|workflow| {
                workflow.mode != forgecrade_application::WorkMode::Local
                    || workflow
                        .attempts
                        .iter()
                        .any(|attempt| attempt.outcome.as_ref().is_some_and(|r| r.turn.is_some()))
            })
            || run.planning.as_ref().is_some_and(|p| {
                p.mode != forgecrade_application::WorkMode::Local || p.turn().is_some()
            })
        {
            return Err(PilotError::Policy);
        }
    }
    Ok(())
}

fn binding(root: &Path) -> Result<Binding> {
    let root = std::path::absolute(root)?;
    let root_info = fs::symlink_metadata(&root)?;
    if !root_info.is_dir() || fs::canonicalize(&root)? != root {
        return Err(PilotError::Identity);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if root_info.mode() & 0o077 != 0 {
            return Err(PilotError::Identity);
        }
    }
    let repo_path = root.join("projects/Pilot");
    let repo = Repository::inspect(&repo_path)?;
    repo.require_local()?;
    let branches = repo.branches()?;
    if branches.len() != 1
        || branches[0].name != BRANCH
        || branches[0].sha != BASE
        || read_file(&repo_path.join(".git/HEAD"), 64)? != b"ref: refs/heads/pilot-base\n"
        || repo.read_flat(BASE, &["index.mjs", "index.test.mjs"])? != [MODULE, SUITE]
    {
        return Err(PilotError::Identity);
    }
    let marker = root.join("pilot.id");
    let marker_info = fs::symlink_metadata(&marker)?;
    let app = root.join("state");
    let (app, db) = if fs::symlink_metadata(&app).is_ok_and(|info| info.is_dir()) {
        (app.clone(), app.join("forgecrade.sqlite"))
    } else {
        (root.clone(), root.join("state.sqlite"))
    };
    let db_info = fs::symlink_metadata(&db)?;
    if !marker_info.is_file()
        || marker_info.len() != 129
        || !db_info.is_file()
        || db_info.len() == 0
    {
        return Err(PilotError::Identity);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if marker_info.nlink() != 1
            || db_info.nlink() != 1
            || marker_info.uid() != root_info.uid()
            || db_info.uid() != root_info.uid()
            || marker_info.mode() & 0o077 != 0
            || db_info.mode() & 0o077 != 0
        {
            return Err(PilotError::Identity);
        }
    }
    if read_file(&marker, 129)? != format!("{} {}", repo.scope(), repo.identity()).as_bytes() {
        return Err(PilotError::Identity);
    }
    Ok(Binding {
        repo: repo_path,
        app,
        db,
        scope: repo.scope().parse()?,
        identity: repo.identity().parse()?,
    })
}

pub(crate) fn require_supported() -> Result<()> {
    if cfg!(target_os = "linux") {
        Ok(())
    } else {
        Err(PilotError::Unavailable)
    }
}

pub(crate) fn create_private_dir(path: &Path) -> Result<()> {
    forgecrade_platform::private_directory().create(path)?;
    Ok(())
}

pub(crate) fn private_temp(prefix: &str) -> Result<tempfile::TempDir> {
    let mut temporary = tempfile::Builder::new();
    temporary.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temporary.permissions(fs::Permissions::from_mode(0o700));
    }
    Ok(temporary.tempdir()?)
}

fn private_output(path: &Path) -> Result<File> {
    let mut file = OpenOptions::new();
    file.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        file.mode(0o600);
    }
    Ok(file.open(path)?)
}

fn read_file(path: &Path, max: usize) -> Result<Vec<u8>> {
    let info = fs::symlink_metadata(path)?;
    if !info.is_file() || info.len() > max as u64 {
        return Err(PilotError::Identity);
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 != info.len() {
        return Err(PilotError::Identity);
    }
    Ok(bytes)
}
