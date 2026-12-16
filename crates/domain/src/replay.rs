use std::collections::HashMap;

use crate::{
    Answer, ApprovalPhase, DomainError, IntakeRun, IntakeStatus, PlanningIssue, PlanningVersion,
    Profile, ProjectAction, ProjectAudit, ProjectEvent, ProjectEventKind, ProjectRegistration,
    ProjectView, Result, RunId, SelectionIssue, SuggestionObservation, SuggestionResult, WorkHold,
    WorkMode, WorkResolution, WorkStep, Workflow, WorkflowStatus,
    suggestion::{finish_planning, open_planning, verify_confirmation},
    validation::{name, nonnegative, positive, require, require_option, trim},
    workflow::{advance_work, running_work, selection_issue, validate_work},
};

const CRITERIA_QUESTION: &str = "Quale risultato osservabile conferma il completamento?";

fn pending(run: &IntakeRun) -> &str {
    [
        trim(&run.criteria).is_empty().then_some(CRITERIA_QUESTION),
        (!trim(&run.question).is_empty()).then_some(run.question.as_str()),
    ]
    .into_iter()
    .flatten()
    .nth(run.answers.len())
    .unwrap_or_default()
}

/// Rebuild a project projection from its registration and immutable journal.
///
/// Accepts legacy v1 planner outcomes, old unbound launches and v2 proposals.
/// Replays exact approvals without running tools, consulting a repository or
/// redispatching recorded work.
///
/// # Errors
///
/// Returns an error when the registration, scope, version, records or approval
/// evidence are invalid or cannot be replayed.
pub fn project_state(entry: &ProjectRegistration, events: &[ProjectEvent]) -> Result<ProjectView> {
    require(
        name(&entry.name) && nonnegative(entry.at),
        DomainError::Invalid("registration"),
    )?;
    let mut replay = Replay {
        state: ProjectView {
            id: entry.id,
            name: entry.name.clone(),
            version: 1,
            profile: Profile::Intake,
            runs: Vec::new(),
            audit: vec![ProjectAudit {
                version: 1,
                at: entry.at,
                kind: ProjectEventKind::Register,
                run: None,
            }],
        },
        entries: HashMap::new(),
        configuration: 1,
    };
    for event in events {
        replay.apply(entry, event)?;
    }
    replay.state.runs.reverse();
    Ok(replay.state)
}

struct Replay {
    state: ProjectView,
    entries: HashMap<RunId, usize>,
    configuration: u64,
}

impl Replay {
    fn apply(&mut self, entry: &ProjectRegistration, event: &ProjectEvent) -> Result<()> {
        let ProjectEvent { version, at, data } = event;
        let version = *version;
        let at = *at;
        require(
            positive(version) && nonnegative(at) && data.wire_valid(),
            DomainError::Invalid("project event"),
        )?;
        let current = self.state.version;
        require(
            data.project() == entry.id
                && current.checked_add(1) == Some(version)
                && data.expected_version().is_none_or(|expected| {
                    expected == current
                        || (matches!(
                            data,
                            ProjectAction::Pause { .. } | ProjectAction::RequestStop { .. }
                        ) && expected < current)
                }),
            DomainError::StaleIntake,
        )?;
        self.transition(entry, event)?;
        self.state.version = version;
        self.state.audit.push(ProjectAudit {
            version,
            at,
            kind: data.kind(),
            run: data.run(),
        });
        Ok(())
    }

    fn set_profile(&mut self, profile: Profile, version: u64) -> Result<()> {
        self.require_idle()?;
        for run in &mut self.state.runs {
            if matches!(run.status, IntakeStatus::Ready | IntakeStatus::NeedsInput) {
                run.status = IntakeStatus::Superseded;
            }
        }
        self.configuration = version;
        self.state.profile = profile;
        Ok(())
    }

    fn require_idle(&self) -> Result<()> {
        require(
            !self
                .state
                .runs
                .iter()
                .any(|r| r.status == IntakeStatus::Checking || running_work(r)),
            DomainError::StaleIntake,
        )
    }

    fn run_mut(&mut self, id: RunId) -> Result<&mut IntakeRun> {
        require_option(
            self.entries
                .get(&id)
                .and_then(|index| self.state.runs.get_mut(*index)),
            DomainError::StaleIntake,
        )
    }

    fn configured_run(&mut self, id: RunId) -> Result<&mut IntakeRun> {
        let configuration = self.configuration;
        let run = self.run_mut(id)?;
        require(run.configuration == configuration, DomainError::StaleIntake)?;
        Ok(run)
    }

    fn transition(&mut self, entry: &ProjectRegistration, event: &ProjectEvent) -> Result<()> {
        let ProjectEvent { version, at, data } = event;
        let (version, at) = (*version, *at);
        match data {
            ProjectAction::Configure { profile, .. } => {
                require(*profile != self.state.profile, DomainError::StaleIntake)?;
                self.set_profile(*profile, version)
            }
            ProjectAction::Reset { .. } => self.set_profile(Profile::Intake, version),
            ProjectAction::Start { scope, request } => {
                let id = scope.key.into();
                require(
                    request.profile == self.state.profile && !self.entries.contains_key(&id),
                    DomainError::StaleIntake,
                )?;
                let mut run = IntakeRun {
                    request: request.clone(),
                    id,
                    configuration: self.configuration,
                    at,
                    answers: Vec::new(),
                    pending: String::new(),
                    status: IntakeStatus::Ready,
                    planning: None,
                    selection: None,
                    proposal: None,
                    workflow: None,
                    authorization: None,
                    result: None,
                };
                run.pending = pending(&run).to_owned();
                if !run.pending.is_empty() {
                    run.status = IntakeStatus::NeedsInput;
                }
                self.entries.insert(id, self.state.runs.len());
                self.state.runs.push(run);
                Ok(())
            }
            ProjectAction::Clarify { scope, run, answer } => {
                let run = self.configured_run(*run)?;
                require(
                    run.status == IntakeStatus::NeedsInput
                        && run.planning.is_none()
                        && run.selection.is_none(),
                    DomainError::StaleIntake,
                )?;
                run.answers.push(Answer {
                    id: scope.key,
                    question: std::mem::take(&mut run.pending),
                    answer: answer.clone(),
                    at,
                });
                run.pending = pending(run).to_owned();
                if run.pending.is_empty() {
                    run.status = IntakeStatus::Ready;
                }
                Ok(())
            }
            ProjectAction::Suggest {
                run,
                reservation,
                mode,
                ..
            } => {
                self.require_idle()?;
                let run = self.configured_run(*run)?;
                let reservation = require_option(*reservation, DomainError::StaleIntake)?;
                open_planning(entry, run, data, reservation, *mode, at)
            }
            ProjectAction::CancelPlanner { run, attempt, .. } => {
                let run = self.configured_run(*run)?;
                let planning = require_option(run.planning.as_ref(), DomainError::StaleIntake)?;
                require(planning.id == *attempt, DomainError::StaleIntake)?;
                let cancelled = SuggestionObservation {
                    id: *attempt,
                    context: planning.context,
                    token: planning.token,
                    verified_at: (planning.version == PlanningVersion::Two).then_some(at),
                    result: SuggestionResult::Issue {
                        issue: PlanningIssue::Cancelled,
                    },
                };
                finish_planning(run, &cancelled, entry.id, at)
            }
            ProjectAction::Suggested {
                run, observation, ..
            } => finish_planning(self.configured_run(*run)?, observation, entry.id, at),
            ProjectAction::Compose {
                run,
                sha,
                selection,
                resolution,
                ..
            } => {
                let run = self.configured_run(*run)?;
                require(
                    run.profile == Profile::Test
                        && *sha == run.sha
                        && run.planning.is_none()
                        && run.proposal.is_none()
                        && (run.status == IntakeStatus::Ready
                            || (run.status == IntakeStatus::NeedsInput && run.selection.is_some()))
                        && pending(run).is_empty(),
                    DomainError::StaleIntake,
                )?;
                run.selection = Some(selection.clone());
                match require_option(resolution.as_ref(), DomainError::StaleIntake)? {
                    WorkResolution::Issue { issue, .. } => {
                        let needed = selection_issue(selection);
                        let historical_whitespace = *issue == SelectionIssue::Example
                            && needed.is_none()
                            && trim(&selection.input).is_empty();
                        require(
                            historical_whitespace
                                || *issue == needed.unwrap_or(SelectionIssue::Source),
                            DomainError::StaleIntake,
                        )?;
                        run.pending = issue.question().to_owned();
                        run.status = IntakeStatus::NeedsInput;
                    }
                    WorkResolution::Proposal { proposal, .. } => {
                        require(proposal.binding.is_some(), DomainError::StaleIntake)?;
                        run.pending.clear();
                        run.status = IntakeStatus::Ready;
                        validate_work(run, proposal, entry.id)?;
                        run.proposal = Some(proposal.clone());
                    }
                }
                Ok(())
            }
            ProjectAction::Launch {
                run,
                sha,
                mode,
                plan,
                confirmation,
                ..
            } => {
                self.require_idle()?;
                let profile = self.state.profile;
                let run = self.configured_run(*run)?;
                require(
                    run.status == IntakeStatus::Ready
                        && *sha == run.sha
                        && run.profile == Profile::Test
                        && profile == run.profile,
                    DomainError::StaleIntake,
                )?;
                verify_confirmation(run, plan, confirmation.as_ref())?;
                validate_work(run, plan, entry.id)?;
                if plan.binding.is_none() && run.proposal.is_none() {
                    run.proposal = Some(plan.clone());
                }
                require(
                    Some(plan) == run.proposal.as_ref()
                        && (*mode != WorkMode::Offline
                            || (run
                                .planning
                                .as_ref()
                                .is_some_and(|p| p.mode == WorkMode::T3 && p.turn.is_some())
                                && confirmation
                                    .as_ref()
                                    .is_some_and(|c| c.selection.supports_offline_roles())))
                        && (*mode == WorkMode::Local
                            || plan
                                .binding
                                .as_ref()
                                .is_none_or(|b| b.source == crate::PlanSource::Standard)),
                    DomainError::StaleIntake,
                )?;
                run.workflow = Some(Workflow {
                    mode: *mode,
                    plan: plan.clone(),
                    attempts: Vec::new(),
                    launch_version: version,
                    started_at: at,
                    phase: ApprovalPhase::Running,
                });
                run.status = IntakeStatus::Workflow;
                Ok(())
            }
            ProjectAction::Pause { scope, run } | ProjectAction::RequestStop { scope, run } => {
                let run = self.configured_run(*run)?;
                let flow = require_option(run.workflow.as_ref(), DomainError::StaleIntake)?;
                require(
                    flow.status() == WorkflowStatus::Running
                        && scope.version >= flow.launch_version,
                    DomainError::StaleIntake,
                )?;
                advance_work(
                    run,
                    &WorkStep::Hold {
                        reason: if matches!(event.data, ProjectAction::RequestStop { .. }) {
                            WorkHold::Stopping
                        } else {
                            WorkHold::Stopped
                        },
                    },
                    at,
                )
            }
            ProjectAction::Decide {
                run, gate, choice, ..
            } => require_option(
                self.configured_run(*run)?.workflow.as_mut(),
                DomainError::StaleIntake,
            )?
            .decide(*gate, *choice, at),
            ProjectAction::Step { run, step, .. } => {
                let configuration = self.configuration;
                let run = self.run_mut(*run)?;
                let flow = require_option(run.workflow.as_ref(), DomainError::StaleIntake)?;
                require(
                    run.configuration == configuration
                        || (matches!(step, WorkStep::Delivered { .. }) && flow.pending_delivery()),
                    DomainError::StaleIntake,
                )?;
                advance_work(run, step, at)
            }
            ProjectAction::Authorize {
                scope,
                run,
                sha,
                profile,
            } => {
                self.require_idle()?;
                let active_profile = self.state.profile;
                let profile = Profile::from(*profile);
                let run = self.configured_run(*run)?;
                require(
                    run.status == IntakeStatus::Ready
                        && *sha == run.sha
                        && run.planning.is_none()
                        && run.selection.is_none()
                        && run.profile == profile
                        && active_profile == profile,
                    DomainError::StaleIntake,
                )?;
                run.status = IntakeStatus::Checking;
                run.authorization = Some(scope.key);
                Ok(())
            }
            ProjectAction::Result {
                run,
                authorization,
                result,
                ..
            } => {
                let run = self.run_mut(*run)?;
                require(
                    run.status == IntakeStatus::Checking
                        && run.authorization == Some(*authorization)
                        && result.valid_for(run.seconds),
                    DomainError::StaleIntake,
                )?;
                run.status = result.outcome.into();
                run.result = Some(*result);
                Ok(())
            }
        }
    }
}
