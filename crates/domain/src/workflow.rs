use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error, ser::SerializeStruct};

use crate::{
    APPROVAL_LIFETIME_MS, ATTEMPTS, AttemptId, Choice, DomainError, IntakeRun, IntakeStatus,
    PlanBinding, PlanNode, PlanSource, PlanTurn, Profile, ProjectId, REPAIRS, Result, RunId,
    SelectionIssue, Sha, TextOperation, TextSelection, WorkFile, WorkGate, WorkMode,
    WorkResolution, WorkStep, WorkTask,
    validation::{add_time, js_whitespace, nonnegative, optional, require, require_option, trim},
};

const STANDARD: [WorkFile; 2] = [WorkFile::Index, WorkFile::IndexTest];
const LABEL: [WorkFile; 2] = [WorkFile::Label, WorkFile::LabelTest];

/// A text plan with a bounded graph and optionally a historical unbound launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkPlan {
    /// Required for new plans, absent only on legacy historical launches.
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub binding: Option<Box<PlanBinding>>,
    /// Maximum number of simultaneous attempts for this request.
    pub parallel: u8,
    /// Shared QA budget in seconds.
    pub seconds: u8,
    /// Ordered graph tying writers, QA and reviewer to the exact candidate.
    pub nodes: Vec<PlanNode>,
}

/// A ready, unreserved job with the commit parents required by replay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkJob {
    /// The graph node ready for work.
    pub task: WorkTask,
    /// One-based attempt number for this graph node.
    pub number: u8,
    /// Ordered input parents. The runner must verify any composite commit separately.
    pub parents: Vec<Sha>,
}

/// A durable attempt recorded before a runner starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkAttempt {
    /// Attempt identifier used to fence outcome receipts.
    pub id: AttemptId,
    /// Rule-bound role for this attempt.
    pub task: WorkTask,
    /// One-based attempt number for this graph node.
    pub number: u8,
    /// Exact input object for the attempt.
    pub input: Sha,
    /// Ordered parents used to construct the input.
    pub parents: Vec<Sha>,
}

/// Domain interpretation of the independently observed QA stages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QaChecks {
    /// Independent acceptance failed. Authored tests were never reached.
    Logic,
    /// Independent acceptance and authored tests both passed.
    Passed,
    /// Authored tests failed against a candidate accepted by independent checks, with a verified test-only dispute.
    TestFault,
}

impl Serialize for QaChecks {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut state = serializer
            .serialize_struct("QaChecks", if *self == Self::TestFault { 3 } else { 2 })?;
        match self {
            Self::Logic => {
                state.serialize_field("independent", &1u8)?;
                state.serialize_field("generated", &Option::<u8>::None)?;
            }
            Self::Passed => {
                state.serialize_field("independent", &0u8)?;
                state.serialize_field("generated", &0u8)?;
            }
            Self::TestFault => {
                state.serialize_field("independent", &0u8)?;
                state.serialize_field("generated", &1u8)?;
                state.serialize_field("disputed", &0u8)?;
            }
        }
        state.end()
    }
}

impl<'de> Deserialize<'de> for QaChecks {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        // The generated stage must be present, with null only before authored tests run.
        fn nullable<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> std::result::Result<Option<u8>, D::Error> {
            Option::<u8>::deserialize(deserializer)
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            independent: u8,
            #[serde(deserialize_with = "nullable")]
            generated: Option<u8>,
            #[serde(default, deserialize_with = "optional")]
            disputed: Option<u8>,
        }
        let Wire {
            independent,
            generated,
            disputed,
        } = Wire::deserialize(deserializer)?;
        match (independent, generated, disputed) {
            (1, None, None) => Ok(Self::Logic),
            (0, Some(0), None) => Ok(Self::Passed),
            (0, Some(1), Some(0)) => Ok(Self::TestFault),
            _ => Err(D::Error::custom("inconsistent QA stages")),
        }
    }
}

impl QaChecks {
    fn verdict(self) -> WorkVerdict {
        match self {
            Self::Logic => WorkVerdict::Logic,
            Self::Passed => WorkVerdict::Passed,
            Self::TestFault => WorkVerdict::TestFault,
        }
    }
}

/// Terminal attempt verdict from a writer, QA or independent reviewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkVerdict {
    /// A writer produced a new candidate commit.
    Written,
    /// The QA checks passed on the exact input.
    Passed,
    /// Independent acceptance found a logic defect.
    Logic,
    /// A verified authored test defect requires a test-only fix.
    TestFault,
    /// Independent reviewer approved the exact QA commit.
    Approved,
    /// Independent reviewer vetoed the candidate.
    Rejected,
}

impl WorkVerdict {
    fn is_finding(self) -> bool {
        matches!(self, Self::Logic | Self::TestFault)
    }
}

/// Bounded categorical reason for a reviewer veto.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum RepairReason {
    /// Logic failure.
    Logic,
    /// Test failure.
    Tests,
    /// Change exceeded its authorized scope.
    Scope,
    /// Evidence could not be read.
    Unreadable,
    /// Another observed reason, or a historical veto.
    Other,
}

/// A runner outcome tied to exactly one recorded attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkOutcome {
    /// Reserved attempt identifier.
    pub id: AttemptId,
    /// New writer commit or exact observed QA or review input.
    pub commit: Sha,
    /// QA stage evidence, absent on historical runs.
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub checks: Option<QaChecks>,
    /// Observed disposition.
    pub verdict: WorkVerdict,
    /// Observed T3 receipt for a writer or reviewer in T3 mode.
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub turn: Option<PlanTurn>,
    /// Process exit for QA.
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub exit: Option<u8>,
    /// QA duration in milliseconds.
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub duration_ms: Option<u64>,
    /// Categorical reason required on a reviewer veto.
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub reason: Option<RepairReason>,
}

/// Recorded reason a text workflow stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkHold {
    /// Evidence or effect could not be determined.
    Ambiguous,
    /// Provider rate limit.
    RateLimit,
    /// Provider quota reached.
    Quota,
    /// Execution timed out.
    Timeout,
    /// Provider authentication failure.
    Auth,
    /// Provider unavailable.
    Provider,
    /// Git inputs conflicted.
    Conflict,
    /// Dispatch is fenced while the worker is terminating.
    Stopping,
    /// Explicit operator stop.
    Stopped,
    /// Corrections exhausted.
    Exhausted,
    /// Approval expired.
    Expired,
    /// Reviewer veto.
    Rejected,
    /// QA failed without a more specific observation.
    Qa,
    /// A required acceptance check could not be verified.
    QaAcceptance,
    /// An authored test could not be verified.
    QaGenerated,
}

/// A retained reservation and its terminal outcome when present.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttemptRecord {
    /// Original durable reservation.
    #[serde(flatten)]
    pub attempt: WorkAttempt,
    /// Reservation time in Unix milliseconds.
    pub started_at: u64,
    /// Completion time in Unix milliseconds for an observed outcome.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<u64>,
    /// Terminal outcome when verified.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<WorkOutcome>,
}

impl std::ops::Deref for AttemptRecord {
    type Target = WorkAttempt;

    fn deref(&self) -> &Self::Target {
        &self.attempt
    }
}

/// Exact transition state of a workflow and its candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalPhase {
    /// Executing authorized work.
    Running,
    /// Awaiting an explicit decision.
    Gate(WorkGate),
    /// Matching decision recorded, delivery still to be verified.
    Approved(WorkGate),
    /// Gate rejected by the operator.
    Rejected(WorkGate),
    /// Gate accepted, with an uncertain Git effect requiring reconciliation.
    DeliveryUncertain(WorkGate),
    /// Workflow held. A prior gate is retained for audit when present.
    Paused {
        /// Stop reason.
        reason: WorkHold,
        /// Preserved gate if one was previously issued.
        gate: Option<WorkGate>,
    },
    /// Approved destination observed at the exact candidate.
    Delivered(WorkGate),
}

/// Public status of the replayed workflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowStatus {
    /// Executing work.
    Running,
    /// Held for inspection.
    Paused,
    /// Awaiting a decision.
    Gate,
    /// Authorized private ref still to be confirmed.
    Approved,
    /// Operator rejected the candidate.
    Rejected,
    /// Verified private ref matches the approved candidate.
    Delivered,
}

/// Validated workflow state built by replaying the recorded graph and events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workflow {
    /// Local or T3 execution mode.
    pub mode: WorkMode,
    /// Exact plan authorized at launch.
    pub plan: WorkPlan,
    /// Version at which the run started.
    pub launch_version: u64,
    /// Start timestamp in Unix milliseconds.
    pub started_at: u64,
    /// Reservations in dispatch order.
    pub attempts: Vec<AttemptRecord>,
    /// Current typed phase.
    pub phase: ApprovalPhase,
}

impl Workflow {
    /// Public workflow status from the validated phase.
    pub fn status(&self) -> WorkflowStatus {
        match self.phase {
            ApprovalPhase::Running => WorkflowStatus::Running,
            ApprovalPhase::Gate(_) => WorkflowStatus::Gate,
            ApprovalPhase::Approved(_) => WorkflowStatus::Approved,
            ApprovalPhase::Rejected(_) => WorkflowStatus::Rejected,
            ApprovalPhase::DeliveryUncertain(_) | ApprovalPhase::Paused { .. } => {
                WorkflowStatus::Paused
            }
            ApprovalPhase::Delivered(_) => WorkflowStatus::Delivered,
        }
    }

    /// Preserved candidate gate, if one was issued and recorded.
    pub fn gate(&self) -> Option<WorkGate> {
        match self.phase {
            ApprovalPhase::Running => None,
            ApprovalPhase::Paused { gate, .. } => gate,
            ApprovalPhase::Gate(gate)
            | ApprovalPhase::Approved(gate)
            | ApprovalPhase::Rejected(gate)
            | ApprovalPhase::DeliveryUncertain(gate)
            | ApprovalPhase::Delivered(gate) => Some(gate),
        }
    }

    /// Why work stopped, if its phase is a hold.
    pub fn reason(&self) -> Option<WorkHold> {
        match self.phase {
            ApprovalPhase::Paused { reason, .. } => Some(reason),
            ApprovalPhase::DeliveryUncertain(_) => Some(WorkHold::Ambiguous),
            _ => None,
        }
    }

    /// Whether a previous approval has an uncertain Git effect.
    pub fn pending_delivery(&self) -> bool {
        matches!(self.phase, ApprovalPhase::DeliveryUncertain(_))
    }

    pub(crate) fn decide(&mut self, gate: WorkGate, choice: Choice, at: u64) -> Result<()> {
        require(
            self.phase == ApprovalPhase::Gate(gate) && at < gate.expires_at,
            DomainError::StaleIntake,
        )?;
        self.phase = match choice {
            Choice::Approve => ApprovalPhase::Approved(gate),
            Choice::Reject => ApprovalPhase::Rejected(gate),
        };
        Ok(())
    }
}

impl Serialize for Workflow {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let gate = self.gate();
        let reason = self.reason();
        let pending = self.pending_delivery();
        let fields =
            6 + usize::from(gate.is_some()) + usize::from(reason.is_some()) + usize::from(pending);
        let mut state = serializer.serialize_struct("Workflow", fields)?;
        state.serialize_field("mode", &self.mode)?;
        state.serialize_field("plan", &self.plan)?;
        state.serialize_field("launchVersion", &self.launch_version)?;
        state.serialize_field("startedAt", &self.started_at)?;
        state.serialize_field("status", &self.status())?;
        state.serialize_field("attempts", &self.attempts)?;
        if pending {
            state.serialize_field("pendingDelivery", &true)?;
        }
        if let Some(gate) = gate {
            state.serialize_field("gate", &gate)?;
        }
        if let Some(reason) = reason {
            state.serialize_field("reason", &reason)?;
        }
        state.end()
    }
}

/// Apply the selected transformations to a single example.
pub fn format_example(ops: &[TextOperation], value: &str) -> String {
    ops.iter().fold(value.to_owned(), |text, op| match op {
        TextOperation::Trim => trim(&text).to_owned(),
        TextOperation::Spaces => text
            .split(js_whitespace)
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        TextOperation::Upper => text.to_uppercase(),
        TextOperation::Lower => text.to_lowercase(),
    })
}

fn files(selection: &TextSelection) -> Option<[WorkFile; 2]> {
    [STANDARD, LABEL]
        .into_iter()
        .find(|pair| selection.files == *pair)
}

/// Explain the first unresolved part of a manual selection.
pub fn selection_issue(selection: &TextSelection) -> Option<SelectionIssue> {
    use TextOperation::{Lower, Spaces, Trim, Upper};

    let ops = &selection.operations;
    if !matches!(ops.as_slice(), [_] | [Trim | Spaces, Lower | Upper]) {
        return Some(SelectionIssue::Operation);
    }
    if files(selection).is_none() {
        return Some(SelectionIssue::Files);
    }
    if !selection.wire_valid()
        || selection.input.is_empty()
        || format_example(ops, &selection.input) != selection.expected
        || ops.iter().enumerate().any(|(i, _)| {
            let other = if i == 0 { &ops[1..] } else { &ops[..i] };
            format_example(other, &selection.input) == selection.expected
        })
    {
        return Some(SelectionIssue::Example);
    }
    None
}

fn historical_ops(run: &IntakeRun) -> Result<&'static [TextOperation]> {
    use TextOperation::{Spaces, Upper};
    let criterion = if trim(&run.criteria).is_empty() {
        run.answers
            .first()
            .map_or("", |answer| trim(&answer.answer))
    } else {
        trim(&run.criteria)
    };
    require(
        trim(&run.question).is_empty() && run.selection.is_none(),
        DomainError::Workflow,
    )?;
    match (trim(&run.request.request), criterion) {
        (
            "Normalizza gli spazi.",
            "Rimuovi gli spazi esterni e riduci ogni sequenza di spazi bianchi a uno spazio.",
        ) => Ok(&[Spaces]),
        (
            "Converti in maiuscolo.",
            "Converti le lettere in maiuscolo senza cambiare gli spazi.",
        ) => Ok(&[Upper]),
        (
            "Normalizza gli spazi e converti in maiuscolo.",
            "Normalizza gli spazi bianchi, elimina quelli esterni e restituisci il testo in maiuscolo.",
        ) => Ok(&[Spaces, Upper]),
        _ => Err(DomainError::Workflow),
    }
}

fn graph(operations: &[TextOperation], [module, tests]: [WorkFile; 2]) -> Result<Vec<PlanNode>> {
    let mut previous = None;
    let mut nodes = Vec::with_capacity(operations.len() + 3);
    for id in operations.iter().copied().map(WorkTask::from) {
        nodes.push(PlanNode {
            id,
            needs: previous.into_iter().collect(),
            writes: vec![module],
        });
        previous = Some(id);
    }
    let final_writer = require_option(previous, DomainError::Workflow)?;
    nodes.extend([
        PlanNode {
            id: WorkTask::Examples,
            needs: vec![],
            writes: vec![tests],
        },
        PlanNode {
            id: WorkTask::Qa,
            needs: vec![final_writer, WorkTask::Examples],
            writes: vec![],
        },
        PlanNode {
            id: WorkTask::Review,
            needs: vec![WorkTask::Qa],
            writes: vec![],
        },
    ]);
    Ok(nodes)
}

fn parallel(run: &IntakeRun) -> u8 {
    if run.priority == crate::Priority::Low {
        1
    } else {
        2
    }
}

/// Compose a proposal from explicit selections and a separately verified file pair.
pub fn propose_work(
    project: ProjectId,
    run: &IntakeRun,
    selection: &TextSelection,
    source: Option<PlanSource>,
) -> WorkResolution {
    if let Some(issue) = selection_issue(selection) {
        return WorkResolution::issue(issue);
    }
    let Some((source, pair)) = source.zip(files(selection)) else {
        return WorkResolution::issue(SelectionIssue::Source);
    };
    let Ok(nodes) = graph(&selection.operations, pair) else {
        return WorkResolution::issue(SelectionIssue::Operation);
    };
    WorkResolution::proposal(WorkPlan {
        binding: Some(Box::new(PlanBinding::new(
            project,
            run.id,
            run.sha,
            selection.clone(),
            source,
        ))),
        parallel: parallel(run),
        seconds: run.seconds,
        nodes,
    })
}

/// Check the exact graph, scope, budget and pinned inputs without consulting any repository.
///
/// # Errors
///
/// Returns a workflow error on incompatible plans or mismatched request data.
pub fn validate_work(run: &IntakeRun, plan: &WorkPlan, project: ProjectId) -> Result<()> {
    require(
        run.profile == Profile::Test
            && run.pending.is_empty()
            && matches!(plan.seconds, 1..=15)
            && plan.seconds == run.seconds
            && plan.parallel == parallel(run),
        DomainError::Workflow,
    )?;
    let (ops, files) = if let Some(binding) = &plan.binding {
        require(
            binding.project == project
                && binding.run == run.id
                && binding.sha == run.sha
                && Some(&binding.selection) == run.selection.as_ref()
                && selection_issue(&binding.selection).is_none()
                && (binding.source != PlanSource::Standard || binding.selection.files == STANDARD),
            DomainError::Workflow,
        )?;
        (
            binding.selection.operations.as_slice(),
            require_option(files(&binding.selection), DomainError::Workflow)?,
        )
    } else {
        (historical_ops(run)?, STANDARD)
    };
    // Only this graph shape is authorized. Exact equality covers order, dependencies,
    // transitive writer ordering, and the absence of unknown nodes and extra permissions.
    require(plan.nodes == graph(ops, files)?, DomainError::Workflow)
}

pub(crate) fn running_work(run: &IntakeRun) -> bool {
    run.status == IntakeStatus::Planning
        || run.workflow.as_ref().is_some_and(|flow| {
            matches!(
                flow.phase,
                ApprovalPhase::Running
                    | ApprovalPhase::Gate(_)
                    | ApprovalPhase::Approved(_)
                    | ApprovalPhase::Paused {
                        reason: WorkHold::Stopping,
                        ..
                    }
            )
        })
}

/// Read slots whose dependencies or verified correction inputs have arrived.
///
/// # Errors
///
/// Returns a workflow error when the supplied run has no plan or contains
/// inconsistent QA correction evidence.
pub fn ready_tasks(run: &IntakeRun) -> Result<Vec<WorkJob>> {
    let flow = require_option(run.workflow.as_ref(), DomainError::Workflow)?;
    let attempts = &flow.attempts;
    let latest = |id| attempts.iter().rposition(|a| a.task == id);
    if let Some(qa_index) = latest(WorkTask::Qa)
        && let qa = &attempts[qa_index]
        && let Some(finding) = qa
            .outcome
            .as_ref()
            .map(|o| o.verdict)
            .filter(|v| v.is_finding())
    {
        if qa.number > REPAIRS {
            return Ok(vec![]);
        }
        let target = match finding {
            WorkVerdict::TestFault => WorkTask::Examples,
            _ => *require_option(
                flow.plan
                    .nodes
                    .iter()
                    .find(|n| n.id == WorkTask::Qa)
                    .and_then(|n| n.needs.first()),
                DomainError::Workflow,
            )?,
        };
        let writer_index = require_option(latest(target), DomainError::Workflow)?;
        let writer = &attempts[writer_index];
        if qa_index + 1 == attempts.len() {
            return Ok(vec![WorkJob {
                task: target,
                number: writer.number + 1,
                parents: vec![qa.input],
            }]);
        }
        let Some(outcome) = &writer.outcome else {
            return Ok(vec![]);
        };
        require(writer_index + 1 == attempts.len(), DomainError::Workflow)?;
        return Ok(vec![WorkJob {
            task: WorkTask::Qa,
            number: qa.number + 1,
            parents: vec![outcome.commit],
        }]);
    }
    Ok(flow
        .plan
        .nodes
        .iter()
        .filter_map(|node| {
            if latest(node.id).is_some() {
                return None;
            }
            let parents = node
                .needs
                .iter()
                .map(|id| {
                    let index = latest(*id)?;
                    Some(attempts[index].outcome.as_ref()?.commit)
                })
                .collect::<Option<Vec<_>>>()?;
            Some(WorkJob {
                task: node.id,
                number: 1,
                parents: if parents.is_empty() {
                    vec![run.sha]
                } else {
                    parents
                },
            })
        })
        .collect())
}

pub(crate) fn advance_work(run: &mut IntakeRun, step: &WorkStep, at: u64) -> Result<()> {
    let ready = if matches!(step, WorkStep::Reserve { .. }) {
        ready_tasks(run)?
    } else {
        Vec::new()
    };
    let flow = require_option(run.workflow.as_mut(), DomainError::Workflow)?;
    match step {
        WorkStep::Hold { reason } => {
            flow.phase = match flow.phase {
                ApprovalPhase::Paused {
                    reason: WorkHold::Stopping,
                    gate: None,
                } if *reason == WorkHold::Stopped => ApprovalPhase::Paused {
                    reason: WorkHold::Stopped,
                    gate: None,
                },
                ApprovalPhase::Approved(gate) if *reason == WorkHold::Ambiguous => {
                    ApprovalPhase::DeliveryUncertain(gate)
                }
                ApprovalPhase::Running | ApprovalPhase::Gate(_) | ApprovalPhase::Approved(_) => {
                    ApprovalPhase::Paused {
                        reason: *reason,
                        gate: flow.gate(),
                    }
                }
                _ => return Err(DomainError::Workflow),
            };
            return Ok(());
        }
        WorkStep::Delivered { candidate } => {
            flow.phase = match flow.phase {
                ApprovalPhase::Approved(gate) | ApprovalPhase::DeliveryUncertain(gate)
                    if gate.candidate == *candidate =>
                {
                    ApprovalPhase::Delivered(gate)
                }
                _ => return Err(DomainError::Workflow),
            };
            return Ok(());
        }
        _ => {}
    }
    require(
        flow.phase == ApprovalPhase::Running && at >= flow.started_at,
        DomainError::Workflow,
    )?;
    match step {
        WorkStep::Reserve { attempt } => {
            require(
                flow.attempts.len() < ATTEMPTS
                    && flow.attempts.iter().filter(|a| a.outcome.is_none()).count()
                        < usize::from(flow.plan.parallel)
                    && flow.attempts.iter().all(|a| a.id != attempt.id)
                    && ready.iter().any(|job| {
                        (job.task, job.number, &job.parents)
                            == (attempt.task, attempt.number, &attempt.parents)
                    })
                    && !matches!(attempt.parents.as_slice(), [parent] if *parent != attempt.input),
                DomainError::Workflow,
            )?;
            flow.attempts.push(AttemptRecord {
                attempt: attempt.clone(),
                started_at: at,
                finished_at: None,
                outcome: None,
            });
        }
        WorkStep::Finish { outcome } => {
            finish(
                flow,
                outcome,
                run.planning.as_ref().and_then(|p| p.turn.as_ref()),
                at,
            )?;
        }
        WorkStep::Gate { gate } => {
            require(
                flow.attempts.last().is_some_and(|a| {
                    a.task == WorkTask::Review
                        && a.input == gate.candidate
                        && a.outcome
                            .as_ref()
                            .is_some_and(|o| o.verdict == WorkVerdict::Approved)
                }) && flow.attempts.iter().all(|a| a.outcome.is_some())
                    && add_time(at, APPROVAL_LIFETIME_MS) == Some(gate.expires_at),
                DomainError::Workflow,
            )?;
            flow.phase = ApprovalPhase::Gate(*gate);
        }
        WorkStep::Hold { .. } | WorkStep::Delivered { .. } => return Err(DomainError::Workflow),
    }
    Ok(())
}

fn finish(
    flow: &mut Workflow,
    outcome: &WorkOutcome,
    planner: Option<&PlanTurn>,
    at: u64,
) -> Result<()> {
    let index = require_option(
        flow.attempts.iter().position(|a| a.id == outcome.id),
        DomainError::Workflow,
    )?;
    let a = &flow.attempts[index];
    let qa = a.task == WorkTask::Qa;
    require(
        a.outcome.is_none()
            && at >= a.started_at
            && outcome.turn.is_some() == (flow.mode != WorkMode::Local && !qa),
        DomainError::Workflow,
    )?;
    if let Some(turn) = &outcome.turn {
        let same_binding =
            |prior: &PlanTurn| prior.thread_id == turn.thread_id || prior.run_id == turn.run_id;
        require(
            turn.valid()
                && turn.input_sha == a.input
                && turn.started_at >= a.started_at
                && turn.completed_at >= turn.started_at
                && turn.completed_at <= at
                && !planner.is_some_and(same_binding)
                && flow.attempts.iter().all(|r| {
                    !r.outcome
                        .as_ref()
                        .and_then(|o| o.turn.as_ref())
                        .is_some_and(same_binding)
                }),
            DomainError::Workflow,
        )?;
    }
    require(
        outcome
            .checks
            .is_none_or(|checks| qa && checks.verdict() == outcome.verdict)
            && (outcome.verdict == WorkVerdict::Rejected) == outcome.reason.is_some(),
        DomainError::Workflow,
    )?;
    let valid = match a.task {
        WorkTask::Qa => {
            outcome.commit == a.input
                && outcome.duration_ms.is_some_and(|duration| {
                    nonnegative(duration) && duration <= u64::from(flow.plan.seconds) * 1000
                })
                && match outcome.verdict {
                    WorkVerdict::Passed => outcome.exit == Some(0),
                    WorkVerdict::Logic => outcome.exit == Some(1),
                    WorkVerdict::TestFault => {
                        outcome.exit == Some(1)
                            && flow.plan.binding.is_some()
                            && outcome.checks.is_some()
                    }
                    _ => false,
                }
        }
        WorkTask::Review => {
            outcome.commit == a.input
                && outcome.exit.is_none()
                && outcome.duration_ms.is_none()
                && matches!(
                    outcome.verdict,
                    WorkVerdict::Approved | WorkVerdict::Rejected
                )
        }
        _ => {
            outcome.commit != a.input
                && outcome.exit.is_none()
                && outcome.duration_ms.is_none()
                && outcome.verdict == WorkVerdict::Written
        }
    };
    require(valid, DomainError::Workflow)?;
    let record = &mut flow.attempts[index];
    record.finished_at = Some(at);
    record.outcome = Some(outcome.clone());
    let hold = if outcome.verdict == WorkVerdict::Rejected {
        Some(WorkHold::Rejected)
    } else if outcome.verdict.is_finding() && record.number == 1 + REPAIRS {
        Some(WorkHold::Exhausted)
    } else {
        None
    };
    if let Some(reason) = hold {
        flow.phase = ApprovalPhase::Paused { reason, gate: None };
    }
    Ok(())
}

/// Derive the scoped private delivery ref for a run.
pub fn work_ref(run: RunId) -> String {
    format!("refs/forgecrade/private/work/{run}")
}

/// Decode only a verdict for the exact reviewed candidate. A v1 veto can
/// omit its reason, which is distinct from an explicitly stated OTHER.
pub fn review_verdict(text: &str, sha: Sha) -> Option<(bool, Option<RepairReason>)> {
    let mut fields = text.split(' ');
    let action = fields.next()?;
    if fields.next()? != sha.as_str() {
        return None;
    }
    let reason = match (action, fields.next()) {
        ("APPROVE" | "REJECT", None) => None,
        ("REJECT", Some("LOGIC")) => Some(RepairReason::Logic),
        ("REJECT", Some("TESTS")) => Some(RepairReason::Tests),
        ("REJECT", Some("SCOPE")) => Some(RepairReason::Scope),
        ("REJECT", Some("UNREADABLE")) => Some(RepairReason::Unreadable),
        ("REJECT", Some("OTHER")) => Some(RepairReason::Other),
        _ => return None,
    };
    fields
        .next()
        .is_none()
        .then_some((action == "APPROVE", reason))
}

#[test]
fn reviewer_reasons_require_exact_candidate_and_code() {
    let candidate: Sha = "a".repeat(40).parse().unwrap();
    for (code, reason) in [
        ("LOGIC", RepairReason::Logic),
        ("TESTS", RepairReason::Tests),
        ("SCOPE", RepairReason::Scope),
        ("UNREADABLE", RepairReason::Unreadable),
        ("OTHER", RepairReason::Other),
    ] {
        let reply = format!("REJECT {candidate} {code}");
        assert_eq!(
            review_verdict(&reply, candidate),
            Some((false, Some(reason)))
        );
        assert_eq!(
            review_verdict(&reply, "b".repeat(40).parse().unwrap()),
            None
        );
        assert_eq!(review_verdict(&format!("{reply} extra"), candidate), None);
    }
    assert_eq!(
        review_verdict(&format!("REJECT {candidate}"), candidate),
        Some((false, None))
    );
    assert_eq!(
        review_verdict(&format!("APPROVE {candidate} LOGIC"), candidate),
        None
    );
}

#[test]
fn label_module_is_a_valid_local_selection_only() {
    let mut selection = TextSelection {
        operations: vec![TextOperation::Trim],
        files: vec![WorkFile::Label, WorkFile::LabelTest],
        input: "  Caffè  ".into(),
        expected: "Caffè".into(),
    };
    assert!(selection_issue(&selection).is_none());
    assert!(!selection.supports_offline_roles());
    selection.files = vec![WorkFile::Index, WorkFile::IndexTest];
    assert!(selection.supports_offline_roles());
}
