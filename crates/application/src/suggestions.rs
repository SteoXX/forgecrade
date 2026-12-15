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
) -> Result<SuggestionProposal, PlanningIssue> {
    let PlannerInput { text, selection } = planner_input(run)?;
    let source = || match forgecrade_text::inspect_source(repo, run, &selection) {
        Ok(PlanSource::Standard) => Ok(()),
        _ => Err(PlanningIssue::Source),
    };
    source()?;
    let suggestion = peer(&text)?;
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
        turn: None,
    })
}

pub(super) struct Job {
    root: Digest,
    repo: Repository,
    project: ProjectId,
    run: IntakeRun,
}

pub(super) fn reserve(
    store: &mut Store,
    repo: Repository,
    entry: &ProjectRegistration,
    scope: CommandScope,
    run: &IntakeRun,
) -> Result<Job, AppError> {
    let root = entry.root.ok_or(AppError::Stale)?;
    let mut action = ProjectAction::Suggest {
        scope,
        run: run.id,
        sha: run.sha,
        files: SuggestionFiles,
        mode: WorkMode::Local,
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
        root,
        repo,
        project: scope.project,
        run: active,
    })
}

impl Client {
    pub(super) async fn finish_plan(&self, job: Job) -> Result<(), AppError> {
        let Job {
            root,
            repo,
            project,
            run,
        } = job;
        let (run_id, observation) = tokio::task::spawn_blocking(move || {
            let planning = run.planning.as_ref().ok_or(AppError::Stale)?;
            let proposal = propose(&repo, project, &run, planning);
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
        for run in store.read_project(root, entry.id)?.runs {
            let Some(p) = run.planning.as_ref() else {
                continue;
            };
            let path = receipt_path(database, p.id);
            let receipt = receipts::read::<ProjectAction>(&path, 16384)?;
            match receipt {
                Some(
                    ref event @ ProjectAction::Suggested {
                        project,
                        run: id,
                        ref observation,
                    },
                ) if project == entry.id
                    && id == run.id
                    && p.id == observation.id
                    && p.token == observation.token
                    && p.context == observation.context =>
                {
                    // A contended acknowledgement can leave a receipt behind before the
                    // operator cancels. The stored issue survives a later profile reset.
                    if p.mode == WorkMode::Local && p.issue == Some(PlanningIssue::Cancelled) {
                        std::fs::remove_file(&path).map_err(|_| AppError::Storage)?;
                    } else {
                        receipts::acknowledge(store, root, &path, event)?;
                    }
                }
                Some(_) => return Err(AppError::Uncertain),
                None if run.status == IntakeStatus::Planning && p.mode == WorkMode::Local => {
                    let at = now()?;
                    let result = SuggestionResult::Issue {
                        issue: PlanningIssue::Unconfirmed,
                    };
                    let event = ProjectAction::Suggested {
                        project: entry.id,
                        run: run.id,
                        observation: observed(p, result, at),
                    };
                    store.append_project_event(root, &event, at)?;
                }
                None => (),
            }
        }
    }
    Ok(())
}
