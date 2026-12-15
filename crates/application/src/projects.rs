use super::*;
use forgecrade_git::Repository;
use forgecrade_persistence::restore_snapshot_with_invoice;
use std::path::Path;
use std::time::{Duration, Instant};

pub(super) enum Prepared {
    Recorded,
    Planning(Box<suggestions::Job>),
    Check(Box<checks::Reservation>),
    Workflow(Digest, Box<ProjectAction>),
}

fn registration_git<T>(
    phase: &'static str,
    started: Instant,
    operation: Result<T, forgecrade_git::GitError>,
) -> Result<T, AppError> {
    operation.map_err(|error| {
        use forgecrade_git::GitError::*;
        let category = match error {
            Unavailable => "unavailable",
            Unverified => "unverified",
            InvalidInput => "invalid_input",
            Missing => "missing",
            Limit => "output_limit",
            Timeout => "timeout",
            Exit(_) => "exit",
            Collision => "collision",
            Busy => "busy",
            StaleApproval => "stale",
            Uncertain => "uncertain",
            Unsupported => "unsupported",
            Io(_) => "io",
            _ => "unknown",
        };
        // CLI and test harnesses do not necessarily install a tracing subscriber.
        eprintln!(
            "registration_git phase={phase} category={category} elapsed_ms={}",
            started.elapsed().as_millis()
        );
        AppError::Git
    })
}

fn inspect(repo: &Path) -> Result<Repository, AppError> {
    Ok(Repository::inspect_before(
        repo,
        Instant::now() + Duration::from_secs(4),
    )?)
}

fn find_run(project: &ProjectView, id: RunId) -> Result<&IntakeRun, AppError> {
    project
        .runs
        .iter()
        .find(|r| r.id == id)
        .ok_or(AppError::Stale)
}

pub(super) fn repeats(command: &Command, action: &ProjectAction) -> bool {
    use ProjectAction as A;
    match (command, action) {
        (Command::Configure(value), A::Configure { profile, .. }) => value == profile,
        (Command::Reset, A::Reset { .. }) => true,
        (Command::Start(value), A::Start { request, .. }) => value == request,
        (Command::Clarify(id, value), A::Clarify { run, answer, .. }) => {
            id == run && value == answer
        }
        (Command::Authorize(id), A::Authorize { run, .. })
        | (
            Command::SuggestOffline(id, _),
            A::Suggest {
                run,
                mode: WorkMode::T3,
                ..
            },
        )
        | (
            Command::Suggest(id),
            A::Suggest {
                run,
                mode: WorkMode::Local,
                ..
            },
        )
        | (
            Command::Launch(id),
            A::Launch {
                run,
                mode: WorkMode::Local,
                confirmation: None,
                ..
            },
        )
        | (Command::Pause(id), A::Pause { run, .. } | A::RequestStop { run, .. }) => id == run,
        (Command::Compose(id, value), A::Compose { run, selection, .. }) => {
            id == run && value == selection
        }
        (Command::CancelPlanner(id, value), A::CancelPlanner { run, attempt, .. }) => {
            id == run && value == attempt
        }
        (
            Command::LaunchOffline(id, value, _),
            A::Launch {
                run,
                mode: WorkMode::Offline,
                confirmation: Some(confirm),
                ..
            },
        ) => id == run && value == confirm,
        (
            Command::ConfirmLaunch(id, value),
            A::Launch {
                run,
                mode: WorkMode::Local,
                confirmation: Some(confirm),
                ..
            },
        ) => id == run && value == confirm,
        (
            Command::Decide(id, target, value),
            A::Decide {
                run, gate, choice, ..
            },
        ) => id == run && target == gate && value == choice,
        _ => false,
    }
}

impl Session {
    fn repo(&self, entry: &ProjectRegistration) -> Result<Repository, AppError> {
        let path = self
            .store
            .project_directory(entry.id)?
            .ok_or(AppError::Git)?;
        let repo = inspect(&path)?;
        if Some(repo.identity().parse()?) != entry.identity
            || Some(repo.scope().parse()?) != entry.root
        {
            return Err(AppError::Git);
        }
        Ok(repo)
    }

    pub(super) fn navigate(
        &mut self,
        command: Command,
        reopen: bool,
    ) -> Result<Snapshot, AppError> {
        let mut selected = self.selected;
        match command {
            Command::Refresh => (),
            Command::Register(path) => {
                let started = Instant::now();
                let repo = registration_git(
                    "inspect",
                    started,
                    Repository::inspect_before(&path, started + Duration::from_secs(4)),
                )?;
                let name = repo
                    .path()
                    .file_name()
                    .and_then(|s| s.to_str())
                    .ok_or(AppError::Git)?;
                if self.owner.root().starts_with(repo.path())
                    || repo.path().starts_with(self.owner.root())
                    || registration_git("branches", started, repo.branches())?.is_empty()
                {
                    return Err(AppError::Git);
                }
                registration_git("revalidate", started, repo.revalidate())?;
                let root = repo.scope().parse()?;
                let identity = repo.identity().parse()?;
                if let Some(record) = self
                    .store
                    .projects()?
                    .into_iter()
                    .find(|p| p.root == Some(root) && p.name == name)
                {
                    if record.identity != Some(identity) {
                        return Err(AppError::Git);
                    }
                    match self.store.project_directory(record.id)? {
                        Some(path) if path == repo.path() => {
                            if !reopen {
                                return Err(AppError::Stale);
                            }
                        }
                        Some(_) => return Err(AppError::Git),
                        None => self.store.attach_project_directory(
                            record.id,
                            root,
                            identity,
                            repo.path(),
                        )?,
                    }
                    selected = Some(record.id);
                } else {
                    let project = self.store.register_project(
                        root,
                        name,
                        identity,
                        OperationId::new(),
                        now()?,
                        Some(repo.path()),
                    )?;
                    selected = Some(project.id);
                }
            }
            Command::Select(id) => selected = Some(id),
            Command::Backup(directory) => {
                if self.invoice != self.database {
                    return Err(AppError::FullArchiveRequired);
                }
                let folder = directory.canonicalize().map_err(|_| AppError::Storage)?;
                if !folder.is_dir() || folder.starts_with(self.owner.root()) {
                    return Err(AppError::Storage);
                }
                for project in self.store.projects()? {
                    if self
                        .store
                        .project_directory(project.id)?
                        .is_some_and(|path| folder.starts_with(path))
                    {
                        return Err(AppError::Git);
                    }
                }
                let backup = self
                    .store
                    .backup_with_invoice::<invoice::PlanEvent>(invoice::validate_history)?;
                let hash = &backup.summary().sha256;
                backup.save(&folder.join(format!("forgecrade-{hash}.sqlite")))?;
                self.backup = Some(hash.clone());
            }
            Command::Restore { source, digest } => {
                let copy = restore_snapshot_with_invoice(
                    &source,
                    &digest,
                    self.owner.root(),
                    invoice::validate_history,
                )?;
                self.restore = Some(RestoreSummary {
                    projects: copy.summary().projects,
                    sha256: copy.summary().sha256.clone(),
                });
            }
            _ => return Err(AppError::Stale),
        }
        let entries = self.store.projects()?;
        let mut branches = Vec::new();
        let mut view = None;
        if let Some(id) = selected {
            let entry = entries.iter().find(|e| e.id == id).ok_or(AppError::Stale)?;
            // Own the journal independently of a missing, moved or replaced checkout.
            // Every mutation performs a fresh repository verification in prepare().
            if let Ok(repo) = self.repo(entry)
                && let Ok(heads) = repo.branches()
                && repo.revalidate().is_ok()
            {
                for item in heads {
                    branches.push(LocalBranch {
                        branch: item.name.try_into()?,
                        sha: item.sha.parse()?,
                        node: item.node,
                    });
                }
            }
            let root = entry.root.ok_or(AppError::Git)?;
            let mut selected_view = self.store.read_project(root, id)?;
            if suggestions::reconcile(&mut self.store, &self.database, root, &selected_view, false)?
            {
                selected_view = self.store.read_project(root, id)?;
            }
            view = Some(selected_view);
        }
        self.selected = selected;
        Ok(Snapshot {
            pending: self.pending_windows()?,
            projects: entries
                .into_iter()
                .map(|p| ProjectSummary {
                    id: p.id,
                    name: p.name,
                })
                .collect(),
            selected: view,
            branches,
            checks_available: self.checks_available,
            last_backup: self.backup.clone(),
            last_restore: self.restore.clone(),
        })
    }

    // The pinned bundle contents are verified on first use. Retain the identity
    // of the operator's selection without persisting an extra plaintext path.
    fn offline_input(
        &self,
        scope: CommandScope,
        command: &Command,
        recorded: bool,
    ) -> Result<(), AppError> {
        use sha2::{Digest as _, Sha256};
        let (Command::SuggestOffline(..) | Command::LaunchOffline(..)) = command else {
            return Ok(());
        };
        let path = self
            .owner
            .root()
            .join(format!("t3-input-{}-{}.json", scope.project, scope.key));
        let input = serde_json::to_vec(&(scope, command, forgecrade_t3::QUALIFIED_T3_VERSION))
            .map_err(|_| AppError::Stale)?;
        let identity = Digest::from_bytes(Sha256::digest(input).into());
        match receipts::read::<Digest>(&path, 256)? {
            Some(original) if original == identity => Ok(()),
            None if !recorded => receipts::write(&path, &identity),
            _ => Err(AppError::Stale),
        }
    }

    pub(super) fn recorded(
        &mut self,
        scope: CommandScope,
        command: &Command,
    ) -> Result<bool, AppError> {
        if self.selected != Some(scope.project) {
            return Err(AppError::Stale);
        }
        let Some(record) = self.store.project_request(scope.project, scope.key)? else {
            return Ok(false);
        };
        if record.scope() != Some(scope) || !repeats(command, &record) {
            return Err(AppError::Stale);
        }
        self.offline_input(scope, command, true)?;
        Ok(true)
    }

    pub(super) fn prepare(
        &mut self,
        scope: CommandScope,
        command: Command,
        workflow: &TextWorkflow,
    ) -> Result<Prepared, AppError> {
        if self.selected != Some(scope.project) {
            return Err(AppError::Stale);
        }
        let entry = self
            .store
            .projects()?
            .into_iter()
            .find(|e| e.id == scope.project)
            .ok_or(AppError::Stale)?;
        let root = entry.root.ok_or(AppError::Git)?;
        if self.recorded(scope, &command)? {
            return Ok(Prepared::Recorded);
        }
        let project = self.store.read_project(root, scope.project)?;
        if project.version != scope.version && !matches!(command, Command::Pause(_)) {
            return Err(AppError::Stale);
        }
        if let Command::CancelPlanner(run, attempt) = command {
            self.store.append_project_event(
                root,
                &ProjectAction::CancelPlanner {
                    scope,
                    run,
                    attempt,
                },
                now()?,
            )?;
            return Ok(Prepared::Recorded);
        }
        if let Command::Pause(id) | Command::Decide(id, ..) = &command
            && find_run(&project, *id)?
                .workflow
                .as_ref()
                .is_some_and(|flow| flow.mode == WorkMode::T3)
        {
            return Err(AppError::Unavailable);
        }
        if let Command::Pause(run) = command {
            return Ok(Prepared::Workflow(
                root,
                Box::new(ProjectAction::RequestStop { scope, run }),
            ));
        }
        let repo = self.repo(&entry)?;
        self.offline_input(scope, &command, false)?;
        let action = match command {
            Command::Configure(profile) => ProjectAction::Configure { scope, profile },
            Command::Reset => ProjectAction::Reset { scope },
            Command::Start(request) => {
                if repo.head(request.branch.as_str())? != request.sha.as_str() {
                    return Err(AppError::Stale);
                }
                ProjectAction::Start { scope, request }
            }
            Command::Clarify(run, answer) => ProjectAction::Clarify { scope, run, answer },
            Command::Authorize(id) => {
                if !self.checks_available {
                    return Err(AppError::Unavailable);
                }
                let run = find_run(&project, id)?;
                let job = checks::reserve(&mut self.store, &repo, root, scope, run)?;
                return Ok(Prepared::Check(Box::new(job)));
            }
            Command::Compose(id, selection) => {
                let run = find_run(&project, id)?;
                let source = if selection_issue(&selection).is_some() {
                    None
                } else {
                    workflow.inspect_source(&repo, run, &selection).ok()
                };
                let resolution = propose_work(scope.project, run, &selection, source);
                ProjectAction::Compose {
                    scope,
                    run: id,
                    sha: run.sha,
                    selection,
                    resolution: Some(resolution),
                }
            }
            Command::Suggest(id) | Command::SuggestOffline(id, _) => {
                let bundle = match command {
                    Command::SuggestOffline(_, path) if T3Diagnostic::SUPPORTED => Some(path),
                    Command::SuggestOffline(..) => return Err(AppError::Unavailable),
                    _ => None,
                };
                let run = find_run(&project, id)?;
                let job = suggestions::reserve(&mut self.store, repo, &entry, scope, run, bundle)?;
                return Ok(Prepared::Planning(Box::new(job)));
            }
            Command::Launch(id)
            | Command::ConfirmLaunch(id, _)
            | Command::LaunchOffline(id, _, _) => {
                let offline = matches!(command, Command::LaunchOffline(..));
                if offline && !T3Diagnostic::SUPPORTED {
                    return Err(AppError::Unavailable);
                }
                let confirmation = if let Command::ConfirmLaunch(_, confirm)
                | Command::LaunchOffline(_, confirm, _) = command
                {
                    Some(confirm)
                } else {
                    None
                };
                if !self.checks_available {
                    return Err(AppError::Unavailable);
                }
                let run = find_run(&project, id)?;
                let plan = run.proposal.clone().ok_or(AppError::Stale)?;
                ProjectAction::Launch {
                    scope,
                    run: id,
                    sha: run.sha,
                    mode: if offline {
                        WorkMode::Offline
                    } else {
                        WorkMode::Local
                    },
                    plan,
                    confirmation,
                }
            }
            Command::Decide(run, gate, choice) => ProjectAction::Decide {
                scope,
                run,
                gate,
                choice,
            },
            _ => return Err(AppError::Stale),
        };
        repo.revalidate()?;
        if matches!(
            action,
            ProjectAction::Launch { .. } | ProjectAction::Decide { .. }
        ) {
            return Ok(Prepared::Workflow(root, Box::new(action)));
        }
        self.store.append_project_event(root, &action, now()?)?;
        Ok(Prepared::Recorded)
    }
}
