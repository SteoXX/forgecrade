use serde::{Deserialize, Serialize};

use crate::{
    AttemptId, Branch, Digest, GateId, OperationId, ProjectId, RunId, Sha,
    suggestion::{Confirmation, Planning, Reservation, SuggestionFiles, SuggestionObservation},
    validation::{nonnegative, note, optional, positive, text, two},
    workflow::{WorkAttempt, WorkHold, WorkOutcome, WorkPlan, Workflow},
};

/// Metadata for the immutable registration at project version 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRegistration {
    /// Registered project identifier.
    pub id: ProjectId,
    /// Name of the project in its approved directory.
    pub name: String,
    /// Registration timestamp in Unix milliseconds.
    pub at: u64,
    /// Hash of the authorized projects directory when available.
    pub root: Option<Digest>,
    /// Hash identifying the registered Git repository when available.
    pub identity: Option<Digest>,
}

/// Local execution profile selected by the operator.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    /// Intake and clarification only.
    #[default]
    Intake,
    /// Run tests or authorize a text workflow.
    Test,
    /// Run a standalone build.
    Build,
}

/// A standalone command enabled for explicit authorization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckProfile {
    /// Check the committed test file for the selected SHA.
    Test,
    /// Build the committed build file for the selected SHA.
    Build,
}

impl From<CheckProfile> for Profile {
    fn from(value: CheckProfile) -> Self {
        match value {
            CheckProfile::Test => Self::Test,
            CheckProfile::Build => Self::Build,
        }
    }
}

/// Priority of the original request. Low priority limits a text workflow to one worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    /// At most one worker for a text workflow.
    Low,
    /// At most two workers.
    Normal,
    /// At most two workers.
    High,
}

/// Branch and exact candidate used by a local check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalBranch {
    /// Branch name recorded under the authorized repository.
    pub branch: Branch,
    /// Expected local object at that branch.
    pub sha: Sha,
    /// A Node source or manifest was observed at the SHA.
    pub node: bool,
}

/// Original intake fields preserved verbatim in the journal and the projection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntakeRequest {
    /// Local branch selected by the operator.
    pub branch: Branch,
    /// Base commit pinned at intake.
    pub sha: Sha,
    /// Profile pinned at intake.
    pub profile: Profile,
    /// Original work request.
    pub request: String,
    /// Acceptance criteria as written by the operator.
    pub criteria: String,
    /// Optional blocking question, represented by an empty string when absent.
    pub question: String,
    /// Requested priority.
    pub priority: Priority,
    /// Per-check time allowance in seconds, 5, 10 or 15.
    pub seconds: u8,
}

impl IntakeRequest {
    pub(crate) fn valid(&self) -> bool {
        text(&self.request)
            && note(&self.criteria)
            && note(&self.question)
            && matches!(self.seconds, 5 | 10 | 15)
    }
}

/// Identity and current project version supplied by a caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandScope {
    /// Unique key for idempotent command submission.
    pub key: OperationId,
    /// Project to which this command belongs.
    pub project: ProjectId,
    /// Project version observed when commanding a transition.
    pub version: u64,
}

/// Result of a standalone check, including reasons without a process exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckResult {
    /// Process exit code or -1 when no process exit could be observed.
    pub exit: i16,
    /// Elapsed time in milliseconds.
    pub duration_ms: u64,
    /// Observed result.
    pub outcome: CheckOutcome,
}

impl CheckResult {
    pub(crate) fn valid_for(self, seconds: u8) -> bool {
        if !nonnegative(self.duration_ms) || !(-1..=255).contains(&self.exit) {
            return false;
        }
        let in_budget = self.duration_ms <= u64::from(seconds) * 1000;
        match self.outcome {
            CheckOutcome::Passed => self.exit == 0 && in_budget,
            CheckOutcome::Failed => self.exit > 0 && in_budget,
            CheckOutcome::Interrupted | CheckOutcome::Unavailable => self.exit == -1,
        }
    }
}

/// Terminal state reported by a standalone check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckOutcome {
    /// Exit zero within the authorized budget.
    Passed,
    /// Nonzero exit within the authorized budget.
    Failed,
    /// A reserved check was interrupted or could no longer be observed.
    Interrupted,
    /// The runner could not start.
    Unavailable,
}

/// Recorded choice for a scoped approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    /// Authorize the exact candidate.
    Approve,
    /// Reject the exact candidate.
    Reject,
}

/// The mode in which a planner or text workflow operates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkMode {
    /// Deterministic local peer.
    Local,
    /// Separate T3 runtime.
    T3,
    /// Explicitly authorized networkless Text workflow (never a planner).
    Offline,
}

impl TextSelection {
    /// Closed input accepted by the networkless three-role Text qualification.
    pub fn supports_offline_roles(&self) -> bool {
        self.operations == [TextOperation::Trim]
            && self.files == [WorkFile::Index, WorkFile::IndexTest]
            && self.input == "  LuNa  BLU "
            && self.expected == "LuNa  BLU"
    }
}

/// Explicit choices and an example illustrating the requested changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextSelection {
    /// Up to two operations, with whitespace before case conversion.
    pub operations: Vec<TextOperation>,
    /// Scoped module and test file pair, in that order.
    pub files: Vec<WorkFile>,
    /// Example input, including original spaces.
    pub input: String,
    /// Expected example result.
    pub expected: String,
}

impl TextSelection {
    pub(crate) fn wire_valid(&self) -> bool {
        self.operations.len() <= 2
            && self.files.len() <= 2
            && crate::validation::example(&self.input)
            && crate::validation::example(&self.expected)
    }
}

/// Allowed text transformations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextOperation {
    /// Remove only outer whitespace.
    Trim,
    /// Remove outer whitespace and collapse internal whitespace.
    Spaces,
    /// Convert letters to uppercase.
    Upper,
    /// Convert letters to lowercase.
    Lower,
}

/// File names admitted by the text profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum WorkFile {
    /// Standard module.
    #[serde(rename = "index.mjs")]
    Index,
    /// Standard module tests.
    #[serde(rename = "index.test.mjs")]
    IndexTest,
    /// Alternate local module.
    #[serde(rename = "label.mjs")]
    Label,
    /// Alternate local module tests.
    #[serde(rename = "label.test.mjs")]
    LabelTest,
}

impl WorkFile {
    /// File name at the workspace root.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Index => "index.mjs",
            Self::IndexTest => "index.test.mjs",
            Self::Label => "label.mjs",
            Self::LabelTest => "label.test.mjs",
        }
    }
}

/// The role of one node in a text plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkTask {
    /// Remove only outer whitespace.
    Trim,
    /// Collapse whitespace.
    Spaces,
    /// Convert letters to uppercase.
    Upper,
    /// Convert letters to lowercase.
    Lower,
    /// Author regression examples.
    Examples,
    /// Run acceptance and authored tests against the candidate.
    Qa,
    /// Independently review the candidate accepted by QA.
    Review,
}

impl From<TextOperation> for WorkTask {
    fn from(value: TextOperation) -> Self {
        match value {
            TextOperation::Trim => Self::Trim,
            TextOperation::Spaces => Self::Spaces,
            TextOperation::Upper => Self::Upper,
            TextOperation::Lower => Self::Lower,
        }
    }
}

/// A graph node carrying explicit dependencies and write scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanNode {
    /// Node role and identifier.
    pub id: WorkTask,
    /// Ordered dependencies used as the commit parents.
    pub needs: Vec<WorkTask>,
    /// At most one file to be written in this node's workspace.
    pub writes: Vec<WorkFile>,
}

/// Verified source profile for the file pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanSource {
    /// Standard fixture with verified names and contents.
    Standard,
    /// Compatible alternate fixture confined to the local peer.
    Local,
}

/// Immutable binding of a plan to a request and its selected example.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanBinding {
    #[serde(with = "two")]
    planner: (),
    #[serde(with = "two")]
    validator: (),
    /// Registered project.
    pub project: ProjectId,
    /// Original request.
    pub run: RunId,
    /// Authorized base commit.
    pub sha: Sha,
    /// Operator selections and observable example.
    pub selection: TextSelection,
    /// Verified file pair profile.
    pub source: PlanSource,
}

impl PlanBinding {
    /// Bind an operator selection and a verified source to an exact request.
    pub fn new(
        project: ProjectId,
        run: RunId,
        sha: Sha,
        selection: TextSelection,
        source: PlanSource,
    ) -> Self {
        Self {
            planner: (),
            validator: (),
            project,
            run,
            sha,
            selection,
            source,
        }
    }
}

/// The manual planner result recorded with the checked graph or next clarification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum WorkResolution {
    /// A required clarification or an unverified source.
    Issue {
        /// Planner contract revision, serialized as 2.
        #[serde(with = "two")]
        planner: (),
        /// Validator contract revision, serialized as 2.
        #[serde(with = "two")]
        validator: (),
        /// Input area that must be resolved.
        issue: SelectionIssue,
    },
    /// A proposal derived from the verified selections and base.
    Proposal {
        /// Planner contract revision, serialized as 2.
        #[serde(with = "two")]
        planner: (),
        /// Validator contract revision, serialized as 2.
        #[serde(with = "two")]
        validator: (),
        /// The bound proposal.
        proposal: WorkPlan,
    },
}

impl WorkResolution {
    pub(crate) fn issue(issue: SelectionIssue) -> Self {
        Self::Issue {
            planner: (),
            validator: (),
            issue,
        }
    }

    pub(crate) fn proposal(proposal: WorkPlan) -> Self {
        Self::Proposal {
            planner: (),
            validator: (),
            proposal,
        }
    }
}

/// A missing or ambiguous part of a manual proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionIssue {
    /// Choose a supported operation sequence.
    Operation,
    /// Choose a supported file pair.
    Files,
    /// Supply an example showing the effect of every operation.
    Example,
    /// Verify the actual file pair at the pinned base.
    Source,
}

impl SelectionIssue {
    /// Operator-facing question from the manual planner.
    pub const fn question(self) -> &'static str {
        match self {
            Self::Operation => "Scegli una trasformazione degli spazi, delle lettere o entrambe.",
            Self::Files => "Indica la coppia di file da modificare nella base registrata.",
            Self::Example => {
                "Inserisci un esempio coerente che mostri ogni operazione selezionata."
            }
            Self::Source => {
                "La coppia non è confermata sulla base. Verifica file, contenuto, branch e assenza di remoti."
            }
        }
    }
}

/// Receipt from an individual T3 turn, bound to its inputs and timing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanTurn {
    /// Runtime project identifier.
    pub project_id: String,
    /// Runtime thread identifier.
    pub thread_id: String,
    /// Runtime turn identifier.
    pub run_id: String,
    /// Worktree name in the isolated runtime.
    pub worktree: String,
    /// Commit the turn received.
    pub input_sha: Sha,
    /// Turn start in Unix milliseconds.
    pub started_at: u64,
    /// Turn completion in Unix milliseconds.
    pub completed_at: u64,
}

impl PlanTurn {
    /// Validate bounded runtime identifiers, worktree name and timestamps.
    pub fn valid(&self) -> bool {
        fn runtime_id(id: &str) -> bool {
            (1..=100).contains(&id.len())
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b':' | b'%' | b'-'))
        }
        const MAX_JS_DATE: u64 = 8_640_000_000_000_000;

        runtime_id(&self.project_id)
            && runtime_id(&self.thread_id)
            && runtime_id(&self.run_id)
            && (1..=160).contains(&self.worktree.len())
            && self
                .worktree
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            && self.started_at <= MAX_JS_DATE
            && self.completed_at <= MAX_JS_DATE
    }
}

/// An expiring approval for a single verified commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkGate {
    /// Exact decision identifier.
    pub id: GateId,
    /// Commit observed by QA and the reviewer.
    pub candidate: Sha,
    /// Exclusive expiry in Unix milliseconds.
    pub expires_at: u64,
}

/// A worker reservation, outcome or delivery observation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkStep {
    /// A durable reservation before dispatch.
    Reserve {
        /// Attempt identity and expected parents.
        attempt: WorkAttempt,
    },
    /// A verified outcome for a reserved attempt.
    Finish {
        /// Attempt outcome and evidence.
        outcome: WorkOutcome,
    },
    /// A safe stop or an ambiguous delivery.
    Hold {
        /// Why the workflow must stop.
        reason: WorkHold,
    },
    /// Present one verified candidate to the operator.
    Gate {
        /// Scoped delivery gate.
        gate: WorkGate,
    },
    /// Confirm the exact approved private ref.
    Delivered {
        /// Candidate read from the validated ref.
        candidate: Sha,
    },
}

/// A requester's clarification preserved in the order it was answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Answer {
    /// Command key creating this answer.
    pub id: OperationId,
    /// Original question displayed to the operator.
    pub question: String,
    /// Verbatim operator answer.
    pub answer: String,
    /// Unix milliseconds when this answer was recorded.
    pub at: u64,
}

/// State of the original request and its check, planner or workflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IntakeStatus {
    /// Awaiting a clarification.
    NeedsInput,
    /// Ready for a check or explicit planning.
    Ready,
    /// Standalone check reserved.
    Checking,
    /// Planner reserved.
    Planning,
    /// Standalone check passed.
    Passed,
    /// Standalone check failed.
    Failed,
    /// Standalone check interrupted.
    Interrupted,
    /// Runner unavailable.
    Unavailable,
    /// Profile change superseded a pending request.
    Superseded,
    /// Text workflow authorized.
    Workflow,
}

impl From<CheckOutcome> for IntakeStatus {
    fn from(value: CheckOutcome) -> Self {
        match value {
            CheckOutcome::Passed => Self::Passed,
            CheckOutcome::Failed => Self::Failed,
            CheckOutcome::Interrupted => Self::Interrupted,
            CheckOutcome::Unavailable => Self::Unavailable,
        }
    }
}

/// One request in the validated project read model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeRun {
    /// Original request fields.
    #[serde(flatten)]
    pub request: IntakeRequest,
    /// Run identifier derived from the intake command key.
    pub id: RunId,
    /// Project version at which its execution profile was configured.
    pub configuration: u64,
    /// When intake was recorded, in Unix milliseconds.
    pub at: u64,
    /// Answers in the order collected.
    pub answers: Vec<Answer>,
    /// Current question or failure label, or an empty string.
    pub pending: String,
    /// Current request state.
    pub status: IntakeStatus,
    /// Current or historical planner reservation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub planning: Option<Planning>,
    /// Explicit selections captured by the planner.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection: Option<TextSelection>,
    /// Validated text plan.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposal: Option<WorkPlan>,
    /// Authorized workflow and observations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<Workflow>,
    /// Recorded check authorization.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authorization: Option<OperationId>,
    /// Terminal outcome of a standalone check.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<CheckResult>,
}

impl IntakeRun {
    /// Base commit pinned when the request was opened.
    pub fn sha(&self) -> Sha {
        self.request.sha
    }
}

impl std::ops::Deref for IntakeRun {
    type Target = IntakeRequest;

    fn deref(&self) -> &Self::Target {
        &self.request
    }
}

/// One event in the append-only project journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectEvent {
    /// Project version after applying this event.
    pub version: u64,
    /// Event time in Unix milliseconds.
    pub at: u64,
    /// Command or observation data.
    pub data: ProjectAction,
}

/// A flattened wire command or observation for the project journal.
///
/// Computed fields on compose and suggest may be omitted on a request.
/// Replay requires those fields to be present in applied events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub enum ProjectAction {
    /// Change the execution profile and supersede pending requests.
    Configure {
        /// Project, version and operation key.
        #[serde(flatten)]
        scope: CommandScope,
        /// New execution profile.
        profile: Profile,
    },
    /// Restore the intake-only profile and preserve history.
    Reset {
        /// Project, version and operation key.
        #[serde(flatten)]
        scope: CommandScope,
    },
    /// Open a new intake request.
    Start {
        /// Project, version and operation key.
        #[serde(flatten)]
        scope: CommandScope,
        /// Original request fields.
        #[serde(flatten)]
        request: IntakeRequest,
    },
    /// Answer the current blocking question.
    Clarify {
        /// Project, version and operation key.
        #[serde(flatten)]
        scope: CommandScope,
        /// Request awaiting a response.
        run: RunId,
        /// Verbatim response.
        answer: String,
    },
    /// Reserve one standalone check against the exact base.
    Authorize {
        /// Project, version and operation key.
        #[serde(flatten)]
        scope: CommandScope,
        /// Request being checked.
        run: RunId,
        /// Exact authorized base commit.
        sha: Sha,
        /// Authorized standalone check.
        profile: CheckProfile,
    },
    /// Record the verified check outcome for the identified reservation.
    Result {
        /// Registered project.
        project: ProjectId,
        /// Request being checked.
        run: RunId,
        /// Operation key that reserved this check.
        authorization: OperationId,
        /// Observed terminal check result.
        result: CheckResult,
    },
    /// Record a manual proposal or its next clarification.
    Compose {
        /// Project, version and operation key.
        #[serde(flatten)]
        scope: CommandScope,
        /// Request being composed.
        run: RunId,
        /// Exact base commit.
        sha: Sha,
        /// Explicit operations, files and example.
        selection: TextSelection,
        /// Computed by the trusted manual planner before append.
        #[serde(
            default,
            deserialize_with = "optional",
            skip_serializing_if = "Option::is_none"
        )]
        resolution: Option<WorkResolution>,
    },
    /// Authorize one planner read of the closed standard file pair.
    Suggest {
        /// Project, version and operation key.
        #[serde(flatten)]
        scope: CommandScope,
        /// Request being planned.
        run: RunId,
        /// Exact base commit.
        sha: Sha,
        /// Fixed standard source and test pair.
        files: SuggestionFiles,
        /// Local peer or separate T3 runtime.
        mode: WorkMode,
        /// Durable reservation computed before dispatch.
        #[serde(
            default,
            deserialize_with = "optional",
            skip_serializing_if = "Option::is_none"
        )]
        reservation: Option<Reservation>,
    },
    /// Close a planner reservation with cancellation evidence and fence late results.
    CancelPlanner {
        /// Project, version and operation key.
        #[serde(flatten)]
        scope: CommandScope,
        /// Request being planned.
        run: RunId,
        /// Exact reservation being cancelled.
        attempt: AttemptId,
    },
    /// Record a planner outcome verified against the reservation.
    Suggested {
        /// Registered project.
        project: ProjectId,
        /// Request being planned.
        run: RunId,
        /// Observation and proposal or problem.
        #[serde(flatten)]
        observation: SuggestionObservation,
    },
    /// Authorize execution of the recorded plan.
    Launch {
        /// Project, version and operation key.
        #[serde(flatten)]
        scope: CommandScope,
        /// Request being launched.
        run: RunId,
        /// Exact base commit.
        sha: Sha,
        /// Local peer or separate T3 runtime.
        mode: WorkMode,
        /// Exact proposal shown to the operator.
        plan: WorkPlan,
        /// Independent confirmation required for suggested plans.
        #[serde(
            default,
            deserialize_with = "optional",
            skip_serializing_if = "Option::is_none"
        )]
        confirmation: Option<Confirmation>,
    },
    /// Fence dispatch pending confirmation from the worker owner.
    RequestStop {
        /// Project, version and operation key.
        #[serde(flatten)]
        scope: CommandScope,
        /// Run whose worker must terminate.
        run: RunId,
    },
    /// Historical synchronous pause retained for replay.
    Pause {
        /// Project, version and operation key.
        #[serde(flatten)]
        scope: CommandScope,
        /// Run which received the stop command.
        run: RunId,
    },
    /// Approve or reject a private ref bound to the reviewed SHA.
    Decide {
        /// Project, version and operation key.
        #[serde(flatten)]
        scope: CommandScope,
        /// Run holding the gate.
        run: RunId,
        /// Exact candidate and expiry shown to the operator.
        gate: WorkGate,
        /// Operator choice.
        choice: Choice,
    },
    /// Record a verified workflow transition.
    Step {
        /// Registered project.
        project: ProjectId,
        /// Request receiving the observation.
        run: RunId,
        /// Worker or delivery observation.
        step: WorkStep,
    },
}

impl ProjectAction {
    /// Project owning the command or receipt.
    pub fn project(&self) -> ProjectId {
        match self {
            Self::Result { project, .. }
            | Self::Suggested { project, .. }
            | Self::Step { project, .. } => *project,
            Self::Configure { scope, .. }
            | Self::Reset { scope }
            | Self::Start { scope, .. }
            | Self::Clarify { scope, .. }
            | Self::Authorize { scope, .. }
            | Self::Compose { scope, .. }
            | Self::Suggest { scope, .. }
            | Self::CancelPlanner { scope, .. }
            | Self::Launch { scope, .. }
            | Self::RequestStop { scope, .. }
            | Self::Pause { scope, .. }
            | Self::Decide { scope, .. } => scope.project,
        }
    }

    /// Operation key present on client commands.
    pub fn key(&self) -> Option<OperationId> {
        self.scope().map(|scope| scope.key)
    }

    /// Expected version supplied by a client command.
    pub fn expected_version(&self) -> Option<u64> {
        self.scope().map(|scope| scope.version)
    }

    /// Whether both actions have the exact same caller-supplied payload.
    ///
    /// The persisted manual plan or planner reservation is outside the replay key.
    pub fn same_request(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Compose {
                    scope,
                    run,
                    sha,
                    selection,
                    ..
                },
                Self::Compose {
                    scope: b_scope,
                    run: b_run,
                    sha: b_sha,
                    selection: b_selection,
                    ..
                },
            ) => (scope, run, sha, selection) == (b_scope, b_run, b_sha, b_selection),
            (
                Self::Suggest {
                    scope,
                    run,
                    sha,
                    files,
                    mode,
                    ..
                },
                Self::Suggest {
                    scope: b_scope,
                    run: b_run,
                    sha: b_sha,
                    files: b_files,
                    mode: b_mode,
                    ..
                },
            ) => (scope, run, sha, files, mode) == (b_scope, b_run, b_sha, b_files, b_mode),
            _ => self == other,
        }
    }

    /// Original operator intent, absent for autonomous observations.
    pub fn scope(&self) -> Option<CommandScope> {
        match self {
            Self::Configure { scope, .. }
            | Self::Reset { scope }
            | Self::Start { scope, .. }
            | Self::Clarify { scope, .. }
            | Self::Authorize { scope, .. }
            | Self::Compose { scope, .. }
            | Self::Suggest { scope, .. }
            | Self::CancelPlanner { scope, .. }
            | Self::Launch { scope, .. }
            | Self::RequestStop { scope, .. }
            | Self::Pause { scope, .. }
            | Self::Decide { scope, .. } => Some(*scope),
            Self::Result { .. } | Self::Suggested { .. } | Self::Step { .. } => None,
        }
    }

    pub(crate) fn run(&self) -> Option<RunId> {
        match self {
            Self::Configure { .. } | Self::Reset { .. } => None,
            Self::Start { scope, .. } => Some(scope.key.into()),
            Self::Clarify { run, .. }
            | Self::Authorize { run, .. }
            | Self::Compose { run, .. }
            | Self::Suggest { run, .. }
            | Self::CancelPlanner { run, .. }
            | Self::Launch { run, .. }
            | Self::RequestStop { run, .. }
            | Self::Pause { run, .. }
            | Self::Decide { run, .. }
            | Self::Result { run, .. }
            | Self::Suggested { run, .. }
            | Self::Step { run, .. } => Some(*run),
        }
    }

    pub(crate) fn kind(&self) -> ProjectEventKind {
        match self {
            Self::Configure { .. } => ProjectEventKind::Configure,
            Self::Reset { .. } => ProjectEventKind::Reset,
            Self::Start { .. } => ProjectEventKind::Start,
            Self::Clarify { .. } => ProjectEventKind::Clarify,
            Self::Authorize { .. } => ProjectEventKind::Authorize,
            Self::Result { .. } => ProjectEventKind::Result,
            Self::Compose { .. } => ProjectEventKind::Compose,
            Self::Suggest { .. } => ProjectEventKind::Suggest,
            Self::CancelPlanner { .. } => ProjectEventKind::CancelPlanner,
            Self::Suggested { .. } => ProjectEventKind::Suggested,
            Self::Launch { .. } => ProjectEventKind::Launch,
            Self::RequestStop { .. } | Self::Pause { .. } => ProjectEventKind::Pause,
            Self::Decide { .. } => ProjectEventKind::Decide,
            Self::Step { .. } => ProjectEventKind::Step,
        }
    }

    pub(crate) fn wire_valid(&self) -> bool {
        self.expected_version().is_none_or(positive)
            && match self {
                Self::Start { request, .. } => request.valid(),
                Self::Clarify { answer, .. } => text(answer),
                Self::Compose { selection, .. } => selection.wire_valid(),
                Self::Decide { gate, .. } => positive(gate.expires_at),
                _ => true,
            }
    }
}

/// Event types available for display in a project audit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ProjectEventKind {
    /// Project registration.
    Register,
    /// Profile change.
    Configure,
    /// Reset to intake.
    Reset,
    /// New intake request.
    Start,
    /// Operator clarification.
    Clarify,
    /// Standalone check authorization.
    Authorize,
    /// Standalone check outcome.
    Result,
    /// Manual proposal.
    Compose,
    /// Planner reservation.
    Suggest,
    /// Planner cancellation.
    CancelPlanner,
    /// Planner outcome.
    Suggested,
    /// Workflow launch.
    Launch,
    /// Operator stop.
    Pause,
    /// Approval or rejection.
    Decide,
    /// Work reservation or observation.
    Step,
}

/// A project audit summary carrying the recorded ordering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectAudit {
    /// Project version represented by the event.
    pub version: u64,
    /// Event time in Unix milliseconds.
    pub at: u64,
    /// Event label.
    pub kind: ProjectEventKind,
    /// Request when applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
}

/// Validated projection of the recorded project state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectView {
    /// Registered project identifier.
    pub id: ProjectId,
    /// Name of the project.
    pub name: String,
    /// Last successfully replayed journal version.
    pub version: u64,
    /// Active execution profile.
    pub profile: Profile,
    /// Requests ordered with the latest created first.
    pub runs: Vec<IntakeRun>,
    /// Audit history from registration to the most recent event.
    pub audit: Vec<ProjectAudit>,
}
