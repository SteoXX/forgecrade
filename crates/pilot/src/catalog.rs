use std::{
    collections::BTreeSet,
    fs,
    path::PathBuf,
    time::{Instant, SystemTime},
};

use forgecrade_application::{
    AppError, ApprovalPhase, AttemptId, Choice, Client, Command, CommandScope, Digest,
    IntakeRequest, OperationId, Priority, Profile, ProjectAction, ProjectEventKind, ProjectId,
    ProjectView, RunId, Sha, TextOperation, TextSelection, WorkFile, WorkGate, WorkMode, WorkTask,
    WorkVerdict, propose_work,
};
use forgecrade_git::{CATALOG_BASE, Edit, IsolatedRepository, Repository};
use forgecrade_persistence::Store;
use forgecrade_runtime::{CatalogReport, catalog_files, catalog_suite_id, score_catalog};
use forgecrade_text::TextWorkflow;
use serde::Serialize;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

use crate::{
    PilotError, Result, create_private_dir, private_output, private_temp, require_supported,
};

/// Results from two equivalent, independent copies of the M14 Catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CatalogComparison {
    pub forge: ForgeCatalogArm,
    pub solo: SoloCatalogArm,
}

/// Common evidence against the same frozen library and independent oracle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogEvidence {
    pub base: Sha,
    pub candidate: Sha,
    pub build: bool,
    pub pass: u16,
    pub total: u16,
    pub regression: bool,
    pub suite_id: String,
}

/// The scheduled ForgeCrade arm, including delivery and a reopened reader.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeCatalogArm {
    pub arm: &'static str,
    #[serde(flatten)]
    pub evidence: CatalogEvidence,
    pub attempts: usize,
    /// Overlap between durable reservations and their outcomes.
    pub reservation_overlap_ms: u64,
    pub gate_ms: u64,
    pub decision_ms: u64,
    pub restart_ms: u64,
    pub dropped: u8,
    pub uncertain: bool,
    pub deliveries: u8,
}

/// The single deterministic author arm, measured through the same oracle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SoloCatalogArm {
    pub arm: &'static str,
    #[serde(flatten)]
    pub evidence: CatalogEvidence,
    pub elapsed_ms: u64,
}

/// Run the M14 deterministic comparison on two new disposable private repositories.
///
/// The Forge arm authorizes one local private ref on the synthetically generated
/// candidate. The single-author arm retains its attempt in a separate object store.
///
/// # Errors
///
/// Fails closed if the isolated Linux runner or evidence cannot be verified.
pub async fn scale_offline() -> Result<CatalogComparison> {
    require_supported()?;
    if !forgecrade_runtime::probe_check_support().await {
        return Err(PilotError::Unavailable);
    }
    let forge = forge_arm().await?;
    let solo = single_arm().await?;
    if forge.evidence.base != solo.evidence.base
        || forge.evidence.suite_id != solo.evidence.suite_id
    {
        return Err(PilotError::Evidence);
    }
    Ok(CatalogComparison { forge, solo })
}

struct CatalogCopy {
    directory: TempDir,
    repo: Repository,
    state: PathBuf,
    database: PathBuf,
    index: Vec<u8>,
}

impl CatalogCopy {
    fn new() -> Result<Self> {
        use std::io::Write as _;
        let directory = private_temp("forge-catalog-offline-")?;
        let root = directory.path().canonicalize()?;
        let projects = root.join("projects");
        let state = root.join("state");
        create_private_dir(&projects)?;
        create_private_dir(&state)?;
        let git = IsolatedRepository::create(&projects.join("Library"))?;
        git.seed_catalog(&catalog_files())?;
        let repo = git.repository().clone();
        let database = state.join("forgecrade.sqlite");
        fs::write(repo.path().join("index.mjs"), b"// local draft\n")?;
        private_output(&repo.path().join("notes.txt"))?.write_all(b"local notes")?;
        let index = crate::read_file(&repo.path().join(".git/index"), 2 * 1024 * 1024)?;
        let copy = Self {
            directory,
            repo,
            state,
            database,
            index,
        };
        copy.verify_original()?;
        Ok(copy)
    }

    fn verify_original(&self) -> Result<()> {
        self.repo.require_local()?;
        self.repo.verify_catalog(CATALOG_BASE)?;
        let branches = self.repo.branches()?;
        if branches.len() != 1 || branches[0].name != "main" || branches[0].sha != CATALOG_BASE {
            return Err(PilotError::Evidence);
        }
        let root = self.repo.path();
        for (path, expected) in [
            ("index.mjs", b"// local draft\n".as_slice()),
            ("index.test.mjs", crate::SUITE),
            ("notes.txt", b"local notes"),
            (".git/index", self.index.as_slice()),
        ] {
            if crate::read_file(&root.join(path), 2 * 1024 * 1024)? != expected {
                return Err(PilotError::Evidence);
            }
        }
        let library = catalog_files();
        if fs::read_dir(root.join("library"))?.count() != library.len() {
            return Err(PilotError::Evidence);
        }
        for (path, expected) in library {
            if crate::read_file(&root.join(path), 8192)? != expected {
                return Err(PilotError::Evidence);
            }
        }
        Ok(())
    }

    fn worker(&self) -> Result<TextWorkflow> {
        Ok(
            TextWorkflow::new(self.database.clone(), self.state.clone())
                .with_catalog(&self.repo)?,
        )
    }

    fn verify_no_delivery(&self) -> Result<()> {
        if self
            .repo
            .path()
            .join(".git/refs/forgecrade/private")
            .exists()
            || self.repo.path().join(".git/packed-refs").exists()
        {
            return Err(PilotError::Evidence);
        }
        Ok(())
    }
}

struct PreparedForge {
    copy: CatalogCopy,
    worker: TextWorkflow,
    root: Digest,
    project: ProjectId,
    run: RunId,
    launch: ProjectAction,
}

fn prepare_forge() -> Result<PreparedForge> {
    let copy = CatalogCopy::new()?;
    let worker = copy.worker()?;
    let root: Digest = copy.repo.scope().parse()?;
    let identity: Digest = copy.repo.identity().parse()?;
    let base: Sha = CATALOG_BASE.parse()?;
    let mut store = Store::open(&copy.database)?;
    let project = store
        .register_project(
            root,
            "Library",
            identity,
            OperationId::new(),
            now()?,
            Some(copy.repo.path()),
        )?
        .id;
    let append = |store: &mut Store, action: ProjectAction| -> Result<ProjectView> {
        Ok(store
            .append_project_event(root, &action, now()?)?
            .into_value())
    };
    let view = append(
        &mut store,
        ProjectAction::Configure {
            scope: scope(project, 1),
            profile: Profile::Test,
        },
    )?;
    let request = scope(project, view.version);
    let run = RunId::from(request.key);
    let view = append(&mut store, ProjectAction::Start {
        scope: request,
        request: IntakeRequest {
            branch: "main".parse()?,
            sha: base,
            profile: Profile::Test,
            request: "Uniforma le etichette del catalogo per API e UI.".to_owned(),
            criteria: "Togli solo gli spazi esterni e converti in maiuscolo, mantenendo gli spazi interni. Aggiungi test di regressione.".to_owned(),
            question: String::new(),
            priority: Priority::Normal,
            seconds: 15,
        },
    })?;
    let initial = view
        .runs
        .iter()
        .find(|r| r.id == run)
        .ok_or(PilotError::Evidence)?;
    let selection = TextSelection {
        operations: vec![TextOperation::Trim, TextOperation::Upper],
        files: vec![WorkFile::Index, WorkFile::IndexTest],
        input: "  Città  Blu  ".to_owned(),
        expected: "CITTÀ  BLU".to_owned(),
    };
    let source = worker.inspect_source(&copy.repo, initial, &selection)?;
    let resolution = propose_work(project, initial, &selection, Some(source));
    let view = append(
        &mut store,
        ProjectAction::Compose {
            scope: scope(project, view.version),
            run,
            sha: base,
            selection,
            resolution: Some(resolution),
        },
    )?;
    let plan = view
        .runs
        .iter()
        .find(|r| r.id == run)
        .and_then(|r| r.proposal.clone())
        .ok_or(PilotError::Evidence)?;
    let launch = ProjectAction::Launch {
        scope: scope(project, view.version),
        run,
        sha: base,
        mode: WorkMode::Local,
        plan,
        confirmation: None,
    };
    Ok(PreparedForge {
        copy,
        worker,
        root,
        project,
        run,
        launch,
    })
}

struct GateProof {
    gate: WorkGate,
    attempts: Vec<AttemptId>,
    overlap: u64,
    parents: [Sha; 2],
}

fn verify_gate(view: &ProjectView, run: RunId) -> Result<GateProof> {
    let flow = view
        .runs
        .iter()
        .find(|r| r.id == run)
        .and_then(|r| r.workflow.as_ref())
        .ok_or(PilotError::Evidence)?;
    let ApprovalPhase::Gate(gate) = flow.phase else {
        return Err(PilotError::Evidence);
    };
    let [trim, examples, upper, qa, review] = flow.attempts.as_slice() else {
        return Err(PilotError::Evidence);
    };
    let mut identities = BTreeSet::new();
    for (record, task, verdict) in [
        (trim, WorkTask::Trim, WorkVerdict::Written),
        (examples, WorkTask::Examples, WorkVerdict::Written),
        (upper, WorkTask::Upper, WorkVerdict::Written),
        (qa, WorkTask::Qa, WorkVerdict::Passed),
        (review, WorkTask::Review, WorkVerdict::Approved),
    ] {
        if record.task != task
            || record.number != 1
            || !identities.insert(record.id)
            || record
                .outcome
                .as_ref()
                .is_none_or(|o| o.verdict != verdict || o.turn.is_some())
        {
            return Err(PilotError::Evidence);
        }
    }
    let base: Sha = CATALOG_BASE.parse()?;
    let trim_output = trim.outcome.as_ref().ok_or(PilotError::Evidence)?.commit;
    let suite_output = examples
        .outcome
        .as_ref()
        .ok_or(PilotError::Evidence)?
        .commit;
    let module_output = upper.outcome.as_ref().ok_or(PilotError::Evidence)?.commit;
    let parents = [module_output, suite_output];
    if trim.input != base
        || examples.input != base
        || upper.input != trim_output
        || qa.parents != parents
        || qa.input != gate.candidate
        || review.input != gate.candidate
    {
        return Err(PilotError::Evidence);
    }
    let end = trim
        .finished_at
        .ok_or(PilotError::Evidence)?
        .min(examples.finished_at.ok_or(PilotError::Evidence)?);
    let overlap = end.saturating_sub(trim.started_at.max(examples.started_at));
    if overlap == 0 {
        return Err(PilotError::Evidence);
    }
    Ok(GateProof {
        gate,
        attempts: flow.attempts.iter().map(|record| record.id).collect(),
        overlap,
        parents,
    })
}

async fn forge_arm() -> Result<ForgeCatalogArm> {
    let PreparedForge {
        copy,
        worker,
        root,
        project,
        run,
        launch,
    } = tokio::task::spawn_blocking(prepare_forge).await??;
    let token = CancellationToken::new();
    let started = Instant::now();
    let view = worker.apply(root, launch, token.clone()).await?;
    let gate_ms = elapsed(started);
    let proof = verify_gate(&view, run)?;
    let candidate = proof.gate.candidate;
    let diff = worker
        .candidate_diff(root, project, run)
        .await?
        .ok_or(PilotError::Evidence)?;
    if !diff.contains("+++ b/index.mjs") || !diff.contains("+++ b/index.test.mjs") {
        return Err(PilotError::Evidence);
    }
    let (copy, snapshot) = tokio::task::spawn_blocking(move || {
        copy.verify_original()?;
        copy.verify_no_delivery()?;
        let path = copy.state.join("workflows").join(run.as_str()).join("repo");
        let repo = Repository::inspect(&path)?;
        if repo.parents(candidate.as_str())? != proof.parents.map(|sha| sha.to_string()) {
            return Err(PilotError::Evidence);
        }
        let snapshot = verified_candidate(&repo, candidate)?;
        Ok((copy, snapshot))
    })
    .await??;
    let evidence = qualify(candidate, &snapshot, token.clone()).await?;

    drop(worker);
    let (sender, mut losses) = tokio::sync::mpsc::channel(1);
    let client =
        Client::open_catalog_at(copy.state.clone(), copy.repo.clone(), Some(sender)).await?;
    let shown = client
        .execute(Command::Select(project))
        .await?
        .selected
        .ok_or(PilotError::Evidence)?;
    if shown != view {
        return Err(PilotError::Evidence);
    }
    let decision_started = Instant::now();
    let result = client
        .execute_for(&shown, Command::Decide(run, proof.gate, Choice::Approve))
        .await;
    let decision_ms = elapsed(decision_started);
    let uncertain = matches!(result, Err(AppError::Uncertain));
    drop(client);
    let dropped = u8::from(losses.try_recv().is_ok());
    if !uncertain || dropped != 1 || losses.try_recv().is_ok() {
        return Err(PilotError::Evidence);
    }
    let restart_started = Instant::now();
    let reopened = Client::open_catalog_at(copy.state.clone(), copy.repo.clone(), None).await?;
    let recovered = reopened
        .execute(Command::Select(project))
        .await?
        .selected
        .ok_or(PilotError::Evidence)?;
    let restart_ms = elapsed(restart_started);
    let attempts = proof.attempts.len();
    let deliveries = tokio::task::spawn_blocking(move || {
        verify_delivery(&copy, &recovered, run, proof.gate, &proof.attempts)
    })
    .await??;
    Ok(ForgeCatalogArm {
        arm: "forge-peer",
        evidence,
        attempts,
        reservation_overlap_ms: proof.overlap,
        gate_ms,
        decision_ms,
        restart_ms,
        dropped,
        uncertain,
        deliveries,
    })
}

fn verify_delivery(
    copy: &CatalogCopy,
    view: &ProjectView,
    run: RunId,
    gate: WorkGate,
    attempts: &[AttemptId],
) -> Result<u8> {
    copy.verify_original()?;
    let flow = view
        .runs
        .iter()
        .find(|r| r.id == run)
        .and_then(|r| r.workflow.as_ref())
        .ok_or(PilotError::Evidence)?;
    if flow.phase != ApprovalPhase::Delivered(gate)
        || !flow
            .attempts
            .iter()
            .map(|r| r.id)
            .eq(attempts.iter().copied())
    {
        return Err(PilotError::Evidence);
    }
    for kind in [ProjectEventKind::Launch, ProjectEventKind::Decide] {
        if view
            .audit
            .iter()
            .filter(|e| e.run == Some(run) && e.kind == kind)
            .count()
            != 1
        {
            return Err(PilotError::Evidence);
        }
    }
    copy.repo.confirm_catalog(
        run.as_str().parse().map_err(|_| PilotError::Evidence)?,
        gate.id.as_str().parse().map_err(|_| PilotError::Evidence)?,
        gate.candidate.as_str(),
    )?;
    let refs = copy.repo.path().join(".git/refs/forgecrade/private/work");
    if fs::read_dir(refs)?.count() != 1 {
        return Err(PilotError::Evidence);
    }
    Ok(1)
}

async fn single_arm() -> Result<SoloCatalogArm> {
    let copy = tokio::task::spawn_blocking(CatalogCopy::new).await??;
    let started = Instant::now();
    let (copy, candidate, snapshot) = tokio::task::spawn_blocking(move || {
        let working = IsolatedRepository::create(&copy.directory.path().canonicalize()?.join("single"))?;
        working.reproduce_catalog(&copy.repo)?;
        let attempt = AttemptId::new().as_str().parse().map_err(|_| PilotError::Evidence)?;
        let checkout = working.checkout(attempt, CATALOG_BASE)?;
        let edits = [
            Edit {
                path: "index.mjs",
                before: "14cf32003d33f3df1e44cdf5f69714cf56ca650b25ba169d5601d99605e129bc",
                text: "export function format(value){return value.trim().toUpperCase()}\n",
            },
            Edit {
                path: "index.test.mjs",
                before: "9980c2ce143c43fe0ffdec465edc22beef7134d6057027d89b425889a2e7d494",
                text: "import test from 'node:test'\nimport assert from 'node:assert/strict'\nimport {format} from './index.mjs'\ntest('labels',()=>assert.equal(format('  città  blu '),'CITTÀ  BLU'))\n",
            },
        ];
        let evidence = working.record(&checkout, "Catalog labels", &edits)?;
        working.verify_evidence(&evidence)?;
        if working.repository().parents(&evidence.sha)? != [CATALOG_BASE] {
            return Err(PilotError::Evidence);
        }
        let candidate: Sha = evidence.sha.parse()?;
        let snapshot = verified_candidate(working.repository(), candidate)?;
        Ok((copy, candidate, snapshot))
    }).await??;
    let evidence = qualify(candidate, &snapshot, CancellationToken::new()).await?;
    let elapsed_ms = elapsed(started);
    tokio::task::spawn_blocking(move || {
        copy.verify_original()?;
        copy.verify_no_delivery()
    })
    .await??;
    Ok(SoloCatalogArm {
        arm: "peer-single",
        evidence,
        elapsed_ms,
    })
}

fn verified_candidate(
    repo: &Repository,
    candidate: Sha,
) -> Result<forgecrade_git::CatalogSnapshot> {
    if repo.changed_paths(CATALOG_BASE, candidate.as_str())? != ["index.mjs", "index.test.mjs"] {
        return Err(PilotError::Evidence);
    }
    Ok(repo.read_catalog(candidate.as_str())?)
}

async fn qualify(
    candidate: Sha,
    snapshot: &forgecrade_git::CatalogSnapshot,
    token: CancellationToken,
) -> Result<CatalogEvidence> {
    let CatalogReport {
        build,
        pass,
        total,
        suite_id,
        regression,
    } = score_catalog(snapshot.module(), snapshot.suite(), token)
        .await
        .map_err(|_| PilotError::Evidence)?;
    if !build || pass != 12 || total != 12 || !regression || suite_id != catalog_suite_id() {
        return Err(PilotError::Evidence);
    }
    Ok(CatalogEvidence {
        base: CATALOG_BASE.parse()?,
        candidate,
        build,
        pass,
        total,
        suite_id,
        regression,
    })
}

fn scope(project: ProjectId, version: u64) -> CommandScope {
    CommandScope {
        key: OperationId::new(),
        project,
        version,
    }
}

fn now() -> Result<u64> {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
        .ok_or(PilotError::Evidence)
}

fn elapsed(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Disposable M14 fixture kept alive across two independent native windows.
pub struct CatalogWindow {
    copy: CatalogCopy,
    observed: Option<(ProjectId, RunId, GateProof)>,
}

impl CatalogWindow {
    /// Prepare only the isolated source. Registration and all intake are performed in the window.
    pub async fn prepare() -> Result<Self> {
        require_supported()?;
        let copy = tokio::task::spawn_blocking(CatalogCopy::new).await??;
        Ok(Self {
            copy,
            observed: None,
        })
    }

    /// Pin the exact displayed proof before the native decision.
    pub fn observe_gate(&mut self) -> Result<()> {
        let mut store = Store::open(&self.copy.database)?;
        let records = store.projects()?;
        let [project] = records.as_slice() else {
            return Err(PilotError::Identity);
        };
        let root = self.copy.repo.scope().parse()?;
        if project.identity != Some(self.copy.repo.identity().parse()?)
            || project.root != Some(root)
            || project.name != "Library"
        {
            return Err(PilotError::Identity);
        }
        let view = store.read_project(root, project.id)?;
        let [run] = view.runs.as_slice() else {
            return Err(PilotError::Evidence);
        };
        for kind in [
            ProjectEventKind::Register,
            ProjectEventKind::Configure,
            ProjectEventKind::Start,
            ProjectEventKind::Compose,
            ProjectEventKind::Launch,
        ] {
            if view.audit.iter().filter(|e| e.kind == kind).count() != 1 {
                return Err(PilotError::Evidence);
            }
        }
        let proof = verify_gate(&view, run.id)?;
        let base = self.copy.state.join("workflows").join(run.id.as_str());
        let repo = Repository::inspect(&base.join("repo"))?;
        if repo.parents(proof.gate.candidate.as_str())? != proof.parents.map(|sha| sha.to_string())
        {
            return Err(PilotError::Evidence);
        }
        verified_candidate(&repo, proof.gate.candidate)?;
        let inventory = fs::read_dir(&base)?
            .filter_map(|item| item.ok())
            .filter(|e| e.path().join(".git").exists())
            .map(|e| e.file_name())
            .collect::<BTreeSet<_>>();
        let mut expected = BTreeSet::from(["repo".into()]);
        for id in &proof.attempts {
            expected.insert(id.as_str().into());
        }
        if inventory != expected {
            return Err(PilotError::Evidence);
        }
        self.copy.verify_original()?;
        self.copy.verify_no_delivery()?;
        self.observed = Some((view.id, run.id, proof));
        Ok(())
    }

    /// Root of this short-lived fixture, never a normal project.
    pub fn directory(&self) -> &std::path::Path {
        self.copy.directory.path()
    }

    /// Open only the isolated, synthetic M14 profile with one selected project.
    pub async fn connect(
        directory: PathBuf,
        loss: Option<tokio::sync::mpsc::Sender<()>>,
    ) -> Result<Client> {
        let repo = tokio::task::spawn_blocking({
            let path = directory.join("projects/Library");
            move || Repository::inspect(&path)
        })
        .await??;
        let client = Client::open_catalog_at(directory.join("state"), repo, loss).await?;
        let snapshot = client.execute(Command::Refresh).await?;
        if snapshot.projects.is_empty() {
            return Ok(client);
        }
        let [project] = snapshot.projects.as_slice() else {
            return Err(PilotError::Identity);
        };
        client.execute(Command::Select(project.id)).await?;
        Ok(client)
    }

    /// Require exactly one recorded authorization, decision and matching ref after reopening.
    pub async fn verify(self) -> Result<()> {
        let client = Self::connect(self.directory().to_owned(), None).await?;
        let snapshot = client.execute(Command::Refresh).await?;
        let view = snapshot.selected.ok_or(PilotError::Evidence)?;
        let (project, run, proof) = self.observed.ok_or(PilotError::Evidence)?;
        if view.id != project || !snapshot.pending.is_empty() {
            return Err(PilotError::Evidence);
        }
        tokio::task::spawn_blocking(move || {
            verify_delivery(&self.copy, &view, run, proof.gate, &proof.attempts).map(|_| ())
        })
        .await?
    }
}
