//! Single-turn deterministic suggestion peer for the supported Text fixture grammar.
use super::*;
use forgecrade_git::Repository;

// The peer observes the normalized request only. Acceptance criteria stay in the validator.
fn peer(text: &str) -> Result<Suggestion, PlanningIssue> {
    let uses = |choices: &[&str]| {
        text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|word| choices.contains(&word))
    };
    let mut ops = Vec::new();
    if uses(&["compatta", "normalizza", "riduci", "comprimi"]) {
        ops.push(TextOperation::Spaces);
    } else if uses(&["togli", "taglia", "elimina", "rimuovi"]) {
        ops.push(TextOperation::Trim);
    }
    if uses(&["minuscolo", "minuscole"]) {
        ops.push(TextOperation::Lower);
    }
    if uses(&["maiuscolo", "maiuscole"]) {
        ops.push(TextOperation::Upper);
    }
    Suggestion::new(ops).map_err(|_| PlanningIssue::Unclear)
}

fn propose(
    repo: &Repository,
    project: ProjectId,
    run: &IntakeRun,
    planning: &Planning,
    response: Option<Result<forgecrade_t3::TurnReceipt, PlanningIssue>>,
) -> Result<SuggestionProposal, PlanningIssue> {
    let PlannerInput { text, selection } = planner_input(run)?;
    let source = || match forgecrade_text::inspect_source(repo, run, &selection) {
        Ok(PlanSource::Standard) => Ok(()),
        _ => Err(PlanningIssue::Source),
    };
    source()?;
    let (suggestion, turn) = match (planning.mode, response) {
        (WorkMode::Local, None) => (peer(&text)?, None),
        (WorkMode::T3, Some(reply)) => {
            let receipt = reply?;
            let SuggestionOutput::Suggestion(suggestion) =
                parse_suggestion(receipt.output()).map_err(|_| PlanningIssue::Mismatch)?
            else {
                return Err(PlanningIssue::Unclear);
            };
            let binding = receipt.turn();
            if binding.input_sha() != run.sha.as_str() {
                return Err(PlanningIssue::Mismatch);
            }
            (
                suggestion,
                Some(PlanTurn {
                    project_id: binding.project_id().into(),
                    thread_id: binding.thread_id().into(),
                    run_id: binding.run_id().into(),
                    worktree: binding.worktree().into(),
                    input_sha: run.sha,
                    started_at: binding.started_at(),
                    completed_at: binding.completed_at(),
                }),
            )
        }
        _ => return Err(PlanningIssue::Unconfirmed),
    };
    if suggestion.ops != selection.operations {
        return Err(PlanningIssue::Mismatch);
    }
    let WorkResolution::Proposal { proposal: plan, .. } =
        propose_work(project, run, &selection, Some(PlanSource::Standard))
    else {
        return Err(PlanningIssue::Mismatch);
    };
    let digest = suggestion_digest(planning, &plan).map_err(|_| PlanningIssue::Unconfirmed)?;
    source()?;
    Ok(SuggestionProposal {
        suggestion,
        selection,
        plan,
        digest,
        turn,
    })
}

pub(super) struct Job {
    root: Digest,
    repo: Repository,
    project: ProjectId,
    run: IntakeRun,
    bundle: Option<PathBuf>,
}

pub(super) fn reserve(
    store: &mut Store,
    repo: Repository,
    entry: &ProjectRegistration,
    scope: CommandScope,
    run: &IntakeRun,
    bundle: Option<PathBuf>,
) -> Result<Job, AppError> {
    let root = entry.root.ok_or(AppError::Stale)?;
    if bundle.is_some() {
        let input = planner_input(run).map_err(|_| AppError::Stale)?;
        if !matches!(
            forgecrade_text::inspect_source(&repo, run, &input.selection),
            Ok(PlanSource::Standard)
        ) {
            return Err(AppError::Git);
        }
    }
    let mut action = ProjectAction::Suggest {
        scope,
        run: run.id,
        sha: run.sha,
        files: SuggestionFiles,
        mode: if bundle.is_some() {
            WorkMode::T3
        } else {
            WorkMode::Local
        },
        reservation: None,
    };
    let version = PlanningVersion::Two;
    let context = planner_context(entry, run, &action, version)?;
    let id = AttemptId::new();
    let token = u64::from_str_radix(&id.as_str()[..8], 16).map_err(|_| AppError::Stale)?
        % 2_147_483_646
        + 1;
    if let ProjectAction::Suggest { reservation, .. } = &mut action {
        *reservation = Some(Reservation::new(id, token, context, version));
    }
    repo.revalidate()?;
    let persisted = store.append_project_event(root, &action, now()?)?;
    if !persisted.added() {
        return Err(AppError::Uncertain);
    }
    let view = persisted.into_value();
    let active = view
        .runs
        .into_iter()
        .find(|r| r.id == run.id && r.planning.as_ref().is_some_and(|p| p.id == id))
        .ok_or(AppError::Stale)?;
    Ok(Job {
        bundle,
        root,
        repo,
        project: scope.project,
        run: active,
    })
}

impl Client {
    pub(super) async fn finish_plan(&self, mut job: Job) -> Result<(), AppError> {
        let response = match job.bundle.take() {
            Some(bundle) => Some(self.offline_proposal(&job, bundle).await),
            None => None,
        };
        let Job {
            bundle: _,
            root,
            repo,
            project,
            run,
        } = job;
        let (run_id, observation) = tokio::task::spawn_blocking(move || {
            let planning = run.planning.as_ref().ok_or(AppError::Stale)?;
            let repo = if planning.mode == WorkMode::T3 {
                // Receipt verification is a new bounded Git operation after the runtime wait.
                repo.with_deadline(std::time::Instant::now() + std::time::Duration::from_secs(4))
            } else {
                repo
            };
            let proposal = propose(&repo, project, &run, planning, response);
            let at = now()?;
            let result = match proposal {
                _ if at >= planning.expires_at => SuggestionResult::Issue {
                    issue: PlanningIssue::Unconfirmed,
                },
                Ok(proposal) => SuggestionResult::Proposal(Box::new(proposal)),
                Err(issue) => SuggestionResult::Issue { issue },
            };
            Ok::<_, AppError>((run.id, observed(planning, result, at)))
        })
        .await
        .map_err(|_| AppError::Uncertain)??;
        self.blocking(move |state| {
            let view = state.store.read_project(root, project)?;
            // Cancellation wins. Never turn a late response into an operator proposal.
            if !view.runs.iter().any(|r| {
                r.id == run_id
                    && r.status == IntakeStatus::Planning
                    && r.planning.as_ref().is_some_and(|p| p.id == observation.id)
            }) {
                return Ok(());
            }
            let path = receipt_path(&state.database, observation.id);
            let event = ProjectAction::Suggested {
                project,
                run: run_id,
                observation,
            };
            if let ProjectAction::Suggested { observation, .. } = &event
                && let SuggestionResult::Proposal(proposal) = &observation.result
                && proposal.turn.is_some()
            {
                let proof = forgecrade_text::planner_proof(state.owner.root(), observation.id);
                receipts::write(&proof, &event)?;
            }
            receipts::write(&path, &event)?;
            receipts::acknowledge(&mut state.store, root, &path, &event)
        })
        .await
    }
}

fn observed(p: &Planning, result: SuggestionResult, at: u64) -> SuggestionObservation {
    SuggestionObservation {
        id: p.id,
        token: p.token,
        context: p.context,
        verified_at: (p.version == PlanningVersion::Two).then_some(at),
        result,
    }
}

fn receipt_path(database: &std::path::Path, id: AttemptId) -> PathBuf {
    database.with_added_extension(format!("suggest-{id}.json"))
}

/// Observe confirmed responses even after an interrupted journal acknowledgement.
/// A local attempt without evidence has no surviving owner at process startup.
pub(super) fn recover(store: &mut Store, database: &std::path::Path) -> Result<(), AppError> {
    for entry in store.projects()? {
        let root = entry.root.ok_or(AppError::Storage)?;
        let view = store.read_project(root, entry.id)?;
        reconcile(store, database, root, &view, true)?;
    }
    Ok(())
}

pub(super) fn reconcile(
    store: &mut Store,
    database: &std::path::Path,
    root: Digest,
    view: &ProjectView,
    startup: bool,
) -> Result<bool, AppError> {
    let mut changed = false;
    for run in &view.runs {
        let Some(p) = run.planning.as_ref() else {
            continue;
        };
        let expired = run.status == IntakeStatus::Planning
            && p.mode == WorkMode::T3
            && now()? >= p.expires_at;
        if !startup && !expired {
            continue;
        }
        changed = true;
        let path = receipt_path(database, p.id);
        let receipt = receipts::read::<ProjectAction>(&path, 16384)?;
        match receipt {
            Some(
                ref event @ ProjectAction::Suggested {
                    project,
                    run: id,
                    ref observation,
                },
            ) if project == view.id
                && id == run.id
                && p.id == observation.id
                && p.token == observation.token
                && p.context == observation.context =>
            {
                // A contended acknowledgement can leave a receipt behind before the
                // operator cancels. The stored issue survives a later profile reset.
                if p.issue == Some(PlanningIssue::Cancelled) {
                    let current = now()?;
                    if (p.version == PlanningVersion::Two) != observation.verified_at.is_some()
                        || observation
                            .verified_at
                            .is_some_and(|at| at < p.started_at || at > current)
                    {
                        return Err(AppError::Uncertain);
                    }
                    std::fs::remove_file(&path).map_err(|_| AppError::Storage)?;
                } else {
                    receipts::acknowledge(store, root, &path, event)?;
                }
            }
            Some(_) => return Err(AppError::Uncertain),
            None if expired
                || (run.status == IntakeStatus::Planning && p.mode == WorkMode::Local) =>
            {
                let at = now()?;
                let result = SuggestionResult::Issue {
                    issue: PlanningIssue::Unconfirmed,
                };
                let event = ProjectAction::Suggested {
                    project: view.id,
                    run: run.id,
                    observation: observed(p, result, at),
                };
                store.append_project_event(root, &event, at)?;
            }
            None => (),
        }
    }
    Ok(changed)
}

impl Client {
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    async fn offline_proposal(
        &self,
        _job: &Job,
        _bundle: PathBuf,
    ) -> Result<forgecrade_t3::TurnReceipt, PlanningIssue> {
        Err(PlanningIssue::Provider)
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    async fn offline_proposal(
        &self,
        job: &Job,
        bundle: PathBuf,
    ) -> Result<forgecrade_t3::TurnReceipt, PlanningIssue> {
        use forgecrade_t3::{
            DispatchLease, DispatchVersion, OfflineCheck, ProviderError, StopCode, TurnIntent,
        };
        let run = &job.run;
        let p = run.planning.as_ref().ok_or(PlanningIssue::Unconfirmed)?;
        let input = planner_input(run)?;
        let sha = run.sha;
        let intent = TurnIntent::new(
            &format!("{}-suggest", p.id),
            sha.as_str(),
            DispatchVersion::Scoped,
        )
        .map_err(|_| PlanningIssue::Scope)?;
        let lease = DispatchLease::new(p.token, p.expires_at).map_err(|_| PlanningIssue::Scope)?;
        let cancel = self.cancellation.child_token();
        let _guard = cancel.clone().drop_guard();
        let check = OfflineCheck::prepare(bundle, &cancel)
            .await
            .map_err(|_| PlanningIssue::Provider)?;
        let branch = run.request.branch.clone();
        let path = job.repo.path().to_owned();
        let identity = job.repo.identity().to_owned();
        let state = tokio::task::spawn_blocking(move || {
            let repo = Repository::inspect(&path).map_err(|_| PlanningIssue::Source)?;
            if repo.identity() != identity
                || repo
                    .head(branch.as_str())
                    .map_err(|_| PlanningIssue::Source)?
                    != sha.as_str()
            {
                return Err(PlanningIssue::Source);
            }
            let state = tempfile::Builder::new()
                .prefix("forgecrade-plan-")
                .tempdir_in("/tmp")
                .map_err(|_| PlanningIssue::Provider)?;
            let target = forgecrade_git::IsolatedRepository::create(&state.path().join("repo"))
                .map_err(|_| PlanningIssue::Source)?;
            target
                .reproduce_flat(&repo, sha.as_str(), &["index.mjs", "index.test.mjs"])
                .map_err(|_| PlanningIssue::Source)?;
            Ok(state)
        })
        .await
        .map_err(|_| PlanningIssue::Unconfirmed)??;
        let (root, project, id, attempt) = (job.root, job.project, run.id, p.id);
        let mut updates = self.subscribe();
        let active = || {
            self.blocking(move |s| {
                let view = s.store.read_project(root, project)?;
                Ok(view.runs.iter().any(|r| {
                    r.id == id
                        && r.status == IntakeStatus::Planning
                        && r.planning.as_ref().is_some_and(|p| p.id == attempt)
                }))
            })
        };
        if !active().await.unwrap_or(false) {
            return Err(PlanningIssue::Cancelled);
        }
        // The same Session mutex serializes this durable one-shot claim with
        // CancelPlanner. No Git or provider call runs inside this critical section.
        let session = self.session.clone();
        let reservation = p.reservation;
        let claim = move || {
            let mut session = session.lock().map_err(|_| ProviderError::Storage)?;
            claim_dispatch(&mut session, root, project, id, reservation)
        };
        let operation = check.suggest(state, intent, lease, input.text, cancel.clone(), claim);
        tokio::pin!(operation);
        loop {
            tokio::select! {
                result=&mut operation=>return result.map_err(|error|match error{
                    ProviderError::Stopped(StopCode::Quota)=>PlanningIssue::Quota,
                    ProviderError::Stopped(StopCode::RateLimit)=>PlanningIssue::RateLimit,
                    ProviderError::Stopped(StopCode::Auth)=>PlanningIssue::Auth,
                    ProviderError::Expired|ProviderError::Stopped(StopCode::Timeout)=>PlanningIssue::Timeout,
                    ProviderError::Unavailable|ProviderError::Stopped(StopCode::Provider)=>PlanningIssue::Provider,
                    _=>PlanningIssue::Unconfirmed,
                }),
                changed=updates.changed(), if !cancel.is_cancelled()=> {
                    if changed.is_err() || !active().await.unwrap_or(false){cancel.cancel();}
                }
            }
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn claim_dispatch(
    session: &mut Session,
    root: Digest,
    project: ProjectId,
    id: RunId,
    reservation: Reservation,
) -> Result<(), forgecrade_t3::ProviderError> {
    use forgecrade_t3::ProviderError;
    let view = session
        .store
        .read_project(root, project)
        .map_err(|_| ProviderError::Storage)?;
    let planning = view
        .runs
        .iter()
        .find(|r| r.id == id && r.status == IntakeStatus::Planning)
        .and_then(|r| r.planning.as_ref())
        .filter(|p| p.mode == WorkMode::T3 && p.reservation == reservation)
        .ok_or(ProviderError::Cancelled)?;
    if now().map_err(|_| ProviderError::Storage)? >= planning.expires_at {
        return Err(ProviderError::Expired);
    }
    let path = session
        .owner
        .root()
        .join(format!("t3-claim-{}.json", reservation.id));
    receipts::write(&path, &DispatchClaim(root, project, id, reservation))
        .map_err(|_| ProviderError::Conflict)
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod tests {
    use super::*;
    use std::sync::Barrier;

    fn ready(
        session: &mut Session,
    ) -> Result<(Digest, ProjectId, RunId, Sha), Box<dyn std::error::Error>> {
        let root = Digest::from_bytes([7; 32]);
        let entry = session.store.register_project(
            root,
            "Testo",
            Digest::from_bytes([9; 32]),
            OperationId::new(),
            1,
            None,
        )?;
        let project = entry.id;
        let scope = |version| CommandScope {
            project,
            key: OperationId::new(),
            version,
        };
        let sha = "a".repeat(40).parse()?;
        let configure = ProjectAction::Configure {
            scope: scope(1),
            profile: Profile::Test,
        };
        let start = ProjectAction::Start {
            scope: scope(2),
            request: IntakeRequest {
                branch: "main".to_owned().try_into()?,
                sha,
                profile: Profile::Test,
                request: "Per le etichette della biblioteca togli gli spazi esterni.".into(),
                criteria: r#"" Luna " → "Luna""#.into(),
                question: String::new(),
                priority: Priority::Normal,
                seconds: 10,
            },
        };
        let store = &mut session.store;
        store.append_project_event(root, &configure, 2)?;
        let view = store.append_project_event(root, &start, 3)?.into_value();
        let run = &view.runs[0];
        Ok((root, project, run.id, sha))
    }

    #[tokio::test]
    async fn saturated_checks_accept_only_exact_replay() -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let client = Client::open_at(temp.path().join("state")).await?;
        let (scope, run) = {
            let mut session = client.session.lock().map_err(|_| "lock")?;
            let (root, project, run, sha) = ready(&mut session)?;
            let scope = CommandScope {
                project,
                key: OperationId::new(),
                version: 3,
            };
            session.store.append_project_event(
                root,
                &ProjectAction::Authorize {
                    scope,
                    run,
                    sha,
                    profile: CheckProfile::Test,
                },
                4,
            )?;
            session.selected = Some(project);
            (scope, run)
        };
        let _busy = client
            .checks
            .try_acquire_many(u32::try_from(STANDALONE_CHECKS)?)?;
        let next = CommandScope {
            key: OperationId::new(),
            version: 4,
            ..scope
        };
        let (replay, other) = tokio::join!(
            client.execute_intent(scope, Command::Authorize(run)),
            client.execute_intent(next, Command::Authorize(run))
        );
        assert!(matches!(other, Err(AppError::Busy)));
        assert_eq!(replay?.selected.ok_or("selection")?.version, 4);
        assert!(matches!(
            client
                .execute_intent(scope, Command::Authorize(RunId::new()))
                .await,
            Err(AppError::Stale)
        ));
        Ok(())
    }

    fn pending(
        session: &mut Session,
        at: u64,
    ) -> Result<(Digest, ProjectId, RunId, Reservation), Box<dyn std::error::Error>> {
        let (root, project, run_id, sha) = ready(session)?;
        let store = &mut session.store;
        let entry = store.projects()?.remove(0);
        let view = store.read_project(root, project)?;
        let run = &view.runs[0];
        assert_eq!(run.id, run_id);
        let scope = |version| CommandScope {
            project,
            key: OperationId::new(),
            version,
        };
        let version = PlanningVersion::Two;
        let mut action = ProjectAction::Suggest {
            scope: scope(3),
            run: run.id,
            sha,
            files: SuggestionFiles,
            mode: WorkMode::T3,
            reservation: None,
        };
        let context = planner_context(&entry, run, &action, version)?;
        let lease = Reservation::new(AttemptId::new(), 123, context, version);
        if let ProjectAction::Suggest { reservation, .. } = &mut action {
            *reservation = Some(lease);
        }
        store.append_project_event(root, &action, at)?;
        Ok((root, project, run.id, lease))
    }

    #[tokio::test]
    async fn cancellation_and_claim_are_durably_ordered_before_peer_send()
    -> Result<(), Box<dyn std::error::Error>> {
        for cancel_first in [true, false] {
            let temp = tempfile::tempdir()?;
            let client = Client::open_at(temp.path().join("state")).await?;
            let (root, project, run, lease) = pending(
                &mut client.session.lock().unwrap_or_else(|e| panic!("{e}")),
                now()?,
            )?;
            let session = client.session.clone();
            let barrier = Arc::new(Barrier::new(2));
            let peer = barrier.clone();
            let send = std::thread::spawn(move || {
                if cancel_first {
                    peer.wait();
                }
                let sent = claim_dispatch(
                    &mut session.lock().unwrap_or_else(|e| panic!("{e}")),
                    root,
                    project,
                    run,
                    lease,
                )
                .is_ok();
                if !cancel_first {
                    peer.wait();
                }
                sent
            });
            if !cancel_first {
                barrier.wait();
            }
            let cancel = ProjectAction::CancelPlanner {
                scope: CommandScope {
                    project,
                    key: OperationId::new(),
                    version: 4,
                },
                run,
                attempt: lease.id,
            };
            client
                .session
                .lock()
                .unwrap_or_else(|e| panic!("{e}"))
                .store
                .append_project_event(root, &cancel, now()?)?;
            if cancel_first {
                barrier.wait();
            }
            assert_eq!(send.join().map_err(|_| "peer panicked")?, !cancel_first);
            assert!(
                claim_dispatch(
                    &mut client.session.lock().unwrap_or_else(|e| panic!("{e}")),
                    root,
                    project,
                    run,
                    lease
                )
                .is_err()
            );
            assert_eq!(
                temp.path()
                    .join("state")
                    .join(format!("t3-claim-{}.json", lease.id))
                    .exists(),
                !cancel_first
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn open_session_expires_missing_receipt_once() -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("state");
        let client = Client::open_at(path.clone()).await?;
        let (_, project, _, lease) = pending(
            &mut client.session.lock().unwrap_or_else(|e| panic!("{e}")),
            now()? - PLANNER_MS,
        )?;
        for action in [Command::Select(project), Command::Refresh] {
            let view = client.execute(action).await?.selected.ok_or("selection")?;
            assert_eq!(view.version, 5);
            assert_eq!(
                view.runs[0].planning.as_ref().ok_or("planning")?.issue,
                Some(PlanningIssue::Unconfirmed)
            );
        }
        drop(client);
        let reopened = Client::open_at(path.clone()).await?;
        assert_eq!(
            reopened
                .execute(Command::Select(project))
                .await?
                .selected
                .ok_or("selection")?
                .version,
            5
        );
        assert!(!path.join(format!("t3-claim-{}.json", lease.id)).exists());
        Ok(())
    }
}
