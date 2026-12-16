use std::path::Path;
use std::time::Duration;

use forgecrade_application::{
    CheckResult, Choice, IntakeRun, IntakeStatus, PlanningIssue, ProjectAction, ProjectEvent,
    RunId, Sha, WorkHold, WorkStep, WorkTask, WorkVerdict, WorkflowStatus, work_ref,
};
use forgecrade_persistence::Store;
use rusqlite::{Connection, OpenFlags, backup::Backup};
use serde::Serialize;

use crate::{BASE, Binding, PilotError, REQUESTS, Result, validate_view};

/// Policy limits emitted with each redacted Pilot audit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    pub requests: usize,
    pub active_plans: u8,
    pub standalone_checks: u8,
    pub approval_lifetime_ms: u64,
    pub workers: u8,
    pub repairs: u8,
    pub attempts: u8,
    pub planner_ms: u64,
    pub plan_ms: u64,
    pub provider_enabled: bool,
}

impl Limits {
    const PILOT: Self = Self {
        requests: REQUESTS,
        active_plans: 1,
        standalone_checks: 1,
        approval_lifetime_ms: 900_000,
        workers: 2,
        repairs: 2,
        attempts: 9,
        planner_ms: 180_000,
        plan_ms: 720_000,
        provider_enabled: false,
    };
}

/// Redacted audit of the single local Pilot journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Audit {
    pub schema: u8,
    pub profile: &'static str,
    pub base: &'static str,
    pub remaining: usize,
    pub limits: Limits,
    pub runs: Vec<RunAudit>,
}

/// Public request or workflow status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Status {
    Intake(IntakeStatus),
    Workflow(WorkflowStatus),
}

/// Categorical planner or workflow reason, without user-supplied strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Reason {
    Workflow(WorkHold),
    Planning(PlanningIssue),
}

/// One journal transition observed by version and time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Event {
    pub version: u64,
    pub at: u64,
    pub event: &'static str,
}

/// One redacted role observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttemptAudit {
    pub role: WorkTask,
    pub number: u8,
    pub input: Sha,
    pub commit: Option<Sha>,
    pub verdict: Option<WorkVerdict>,
    pub duration_ms: Option<u64>,
}

/// Counts and observable evidence for one durable request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunAudit {
    pub run: RunId,
    pub status: Status,
    pub reason: Option<Reason>,
    pub pending_delivery: bool,
    pub decision: Option<Choice>,
    pub candidate: Option<Sha>,
    pub recorded_ref: Option<String>,
    pub seconds: u8,
    pub planner_reservations: u8,
    pub standalone: Option<CheckResult>,
    pub parallel: Option<u8>,
    pub peak_reservations: usize,
    pub unconfirmed: usize,
    pub repairs: usize,
    pub attempts: Vec<AttemptAudit>,
    pub audit: Vec<Event>,
}

pub(crate) fn inspect(root: &Path, before: Binding) -> Result<Audit> {
    let scratch = crate::private_temp("forge-pilot-audit-")?;
    let private = scratch.path().join("audit.sqlite");
    let source = Connection::open_with_flags(&before.db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    source.busy_timeout(Duration::from_secs(3))?;
    source.pragma_update(None, "trusted_schema", false)?;
    {
        let mut target = Connection::open(&private)?;
        let backup = Backup::new(&source, &mut target)?;
        if !matches!(backup.step(-1)?, rusqlite::backup::StepResult::Done) {
            return Err(PilotError::Busy);
        }
    }
    drop(source);
    let after = crate::binding(root)?;
    if before.db != after.db || before.scope != after.scope || before.identity != after.identity {
        return Err(PilotError::Identity);
    }
    let mut store = Store::open(&private)?;
    let checked = store.backup()?;
    if checked.summary().fixture_runs != 0
        || checked.summary().task_events != 0
        || checked.summary().invoice_events != 0
    {
        return Err(PilotError::Policy);
    }
    let projects = store.projects()?;
    if projects.len() > 1 {
        return Err(PilotError::Policy);
    }
    let mut runs = Vec::new();
    if let Some(project) = projects.first() {
        if project.name != "Pilot"
            || project.root != Some(before.scope)
            || project.identity != Some(before.identity)
        {
            return Err(PilotError::Identity);
        }
        let view = store.read_project(before.scope, project.id)?;
        validate_view(&view)?;
        let history = store.project_events(before.scope, project.id)?;
        for run in &view.runs {
            runs.push(project_run(run, &history)?);
        }
    }
    Ok(Audit {
        schema: 1,
        profile: "pilot",
        base: BASE,
        remaining: REQUESTS - runs.len(),
        limits: Limits::PILOT,
        runs,
    })
}

fn project_run(run: &IntakeRun, history: &[ProjectEvent]) -> Result<RunAudit> {
    let flow = run.workflow.as_ref();
    let mut audit = Vec::new();
    let mut decision = None;
    let mut open = 0_usize;
    let mut peak = 0_usize;
    for event in history {
        let Some((id, kind)) = action(&event.data) else {
            continue;
        };
        if id != run.id {
            continue;
        }
        match &event.data {
            ProjectAction::Decide { choice, .. } => decision = Some(*choice),
            ProjectAction::Step {
                step: WorkStep::Reserve { .. },
                ..
            } => {
                open += 1;
                peak = peak.max(open);
            }
            ProjectAction::Step {
                step: WorkStep::Finish { .. },
                ..
            } => {
                open = open.checked_sub(1).ok_or(PilotError::Evidence)?;
            }
            _ => {}
        }
        audit.push(Event {
            version: event.version,
            at: event.at,
            event: kind,
        });
    }
    let parallel = flow.map(|flow| flow.plan.parallel);
    if peak > usize::from(parallel.unwrap_or(0)) {
        return Err(PilotError::Evidence);
    }
    let attempts: Vec<_> = flow
        .into_iter()
        .flat_map(|flow| &flow.attempts)
        .map(|a| AttemptAudit {
            role: a.task,
            number: a.number,
            input: a.input,
            commit: a.outcome.as_ref().map(|value| value.commit),
            verdict: a.outcome.as_ref().map(|value| value.verdict),
            duration_ms: a.outcome.as_ref().and_then(|value| value.duration_ms),
        })
        .collect();
    Ok(RunAudit {
        run: run.id,
        status: flow.map_or(Status::Intake(run.status), |flow| {
            Status::Workflow(flow.status())
        }),
        reason: flow
            .and_then(|flow| flow.reason())
            .map(Reason::Workflow)
            .or_else(|| {
                run.planning
                    .as_ref()
                    .and_then(|p| p.issue.map(Reason::Planning))
            }),
        decision,
        pending_delivery: flow.is_some_and(|flow| flow.pending_delivery()),
        candidate: flow.and_then(|flow| flow.gate()).map(|gate| gate.candidate),
        recorded_ref: flow
            .is_some_and(|flow| matches!(flow.status(), WorkflowStatus::Delivered))
            .then(|| work_ref(run.id)),
        seconds: run.request.seconds,
        planner_reservations: u8::from(run.planning.is_some()),
        standalone: run.result,
        parallel,
        peak_reservations: peak,
        unconfirmed: open,
        repairs: attempts
            .iter()
            .filter(|attempt| attempt.role != WorkTask::Qa && attempt.number > 1)
            .count(),
        attempts,
        audit,
    })
}

fn action(action: &ProjectAction) -> Option<(RunId, &'static str)> {
    Some(match action {
        ProjectAction::Start { scope, .. } => (RunId::from(scope.key), "start"),
        ProjectAction::Clarify { run, .. } => (*run, "clarify"),
        ProjectAction::Authorize { run, .. } => (*run, "authorize"),
        ProjectAction::Result { run, .. } => (*run, "result"),
        ProjectAction::Compose { run, .. } => (*run, "compose"),
        ProjectAction::Suggest { run, .. } => (*run, "suggest"),
        ProjectAction::CancelPlanner { run, .. } => (*run, "cancelPlanner"),
        ProjectAction::Suggested { run, .. } => (*run, "suggested"),
        ProjectAction::Launch { run, .. } => (*run, "launch"),
        ProjectAction::RequestStop { run, .. } | ProjectAction::Pause { run, .. } => {
            (*run, "pause")
        }
        ProjectAction::Decide { run, .. } => (*run, "decide"),
        ProjectAction::Step { run, step, .. } => (
            *run,
            match step {
                WorkStep::Reserve { .. } => "reserve",
                WorkStep::Finish { .. } => "finish",
                WorkStep::Hold { .. } => "hold",
                WorkStep::Gate { .. } => "gate",
                WorkStep::Delivered { .. } => "delivered",
            },
        ),
        ProjectAction::Configure { .. } | ProjectAction::Reset { .. } => return None,
    })
}
