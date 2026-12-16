//! Validated v1 wire types for the offline preview.

use std::{collections::BTreeSet, fmt};

use serde::{Deserialize, Serialize};

use crate::{Refusal, Result};

pub(crate) const MAX_SAFE: u64 = 9_007_199_254_740_991;

macro_rules! token {
    ($(#[$doc:meta])* $name:ident, $validate:expr) => {
        $(#[$doc])*
        #[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
        #[serde(try_from = "String")]
        pub struct $name(String);

        impl $name {
            /// Returns the validated wire representation.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = Refusal;
            fn try_from(value: String) -> Result<Self> {
                if ($validate)(&value) {
                    Ok(Self(value))
                } else {
                    Err(Refusal::InvalidInput)
                }
            }
        }

        impl TryFrom<&str> for $name {
            type Error = Refusal;
            fn try_from(value: &str) -> Result<Self> {
                Self::try_from(value.to_owned())
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(out)
            }
        }
    };
}

fn is_id(value: &str) -> bool {
    value.len() <= 80
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn is_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_branch(value: &str) -> bool {
    !value.is_empty()
        && value.encode_utf16().count() <= 240
        && !value
            .chars()
            .any(|c| ecma_whitespace(c) || "~^:?*[\\".contains(c) || c == '\0')
}

fn is_file(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 240
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b))
        && value
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.eq_ignore_ascii_case(".git"))
}

fn ecma_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n'
            | '\u{000b}'
            | '\u{000c}'
            | '\r'
            | '\u{0020}'
            | '\u{00a0}'
            | '\u{1680}'
            | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

fn valid_text(value: &str, max: usize) -> bool {
    value.encode_utf16().count() <= max && value.chars().any(|c| !ecma_whitespace(c))
}

token!(
    /// Case, run, task, check or criterion identifier.
    PreviewId,
    is_id
);
token!(
    /// Lowercase SHA-256 digest.
    Digest,
    |value| is_hex(value, 64)
);
token!(
    /// Complete lowercase Git SHA-1 object identifier.
    GitSha,
    |value| is_hex(value, 40)
);
token!(
    /// Scoped Git path in a manifest.
    FilePath,
    is_file
);
token!(
    /// Local branch name from preview inputs.
    Branch,
    is_branch
);
token!(
    /// Operator question bounded to a single line.
    Question,
    |value: &str| valid_text(value, 500) && !value.contains(['\n', '\r'])
);

impl Digest {
    /// Computes SHA-256 over the given bytes.
    pub fn from_bytes(bytes: impl AsRef<[u8]>) -> Self {
        use sha2::{Digest as _, Sha256};

        let bytes = Sha256::digest(bytes.as_ref());
        let letters = b"0123456789abcdef";
        let mut digest = String::with_capacity(64);
        for byte in bytes {
            digest.push(char::from(letters[usize::from(byte >> 4)]));
            digest.push(char::from(letters[usize::from(byte & 0x0f)]));
        }
        Self(digest)
    }
}

pub(crate) fn unique<'a, T: 'a + Ord>(values: impl IntoIterator<Item = &'a T>) -> bool {
    let mut seen = BTreeSet::new();
    values.into_iter().all(|value| seen.insert(value))
}

pub(crate) const fn between(value: usize, min: usize, max: usize) -> bool {
    min <= value && value <= max
}

pub(crate) fn ensure(condition: bool, refusal: Refusal) -> Result<()> {
    if condition { Ok(()) } else { Err(refusal) }
}

/// Run identifier and revision used to locate preview records.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreviewKey {
    pub run_id: PreviewId,
    pub revision: u64,
}

impl PreviewKey {
    pub(crate) fn valid(&self) -> bool {
        (1..=MAX_SAFE).contains(&self.revision)
    }
}

/// Fixture case identity bound to a specific source and test environment.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Case {
    pub(crate) version: Version,
    pub case_id: PreviewId,
    pub base_sha: GitSha,
    pub brief_digest: Digest,
    pub suite_digest: Digest,
    pub environment_digest: Digest,
}

/// Profile and plan resource ceilings.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Limits {
    pub max_nodes: usize,
    pub max_authors: usize,
    pub max_attempts: usize,
    pub max_corrections: usize,
    pub planning_ms: u64,
    pub execution_ms: u64,
}

impl Limits {
    pub(crate) fn valid(self) -> bool {
        (1..=3).contains(&self.max_nodes)
            && (1..=2).contains(&self.max_authors)
            && (3..=9).contains(&self.max_attempts)
            && self.max_corrections <= 2
            && (1..=180_000).contains(&self.planning_ms)
            && (1..=720_000).contains(&self.execution_ms)
    }

    pub(crate) fn within(self, maximum: Self) -> bool {
        self.max_nodes <= maximum.max_nodes
            && self.max_authors <= maximum.max_authors
            && self.max_attempts <= maximum.max_attempts
            && self.max_corrections <= maximum.max_corrections
            && self.planning_ms <= maximum.planning_ms
            && self.execution_ms <= maximum.execution_ms
    }
}

/// Observable success criterion supplied by the operator.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Criterion {
    pub id: PreviewId,
    pub text: String,
}

fn narrative_valid(objective: &str, constraints: &[String], criteria: &[Criterion]) -> bool {
    valid_text(objective, 4_000)
        && constraints.len() <= 32
        && unique(constraints)
        && constraints.iter().all(|value| valid_text(value, 1_000))
        && between(criteria.len(), 1, 64)
        && unique(criteria.iter().map(|criterion| &criterion.id))
        && criteria
            .iter()
            .all(|criterion| valid_text(&criterion.text, 1_000))
}

/// Operator brief anchored to a local project branch.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Brief {
    pub run_id: PreviewId,
    pub revision: u64,
    pub(crate) version: Version,
    pub case_id: PreviewId,
    pub project: PreviewId,
    pub branch: Branch,
    pub base_sha: GitSha,
    pub objective: String,
    pub constraints: Vec<String>,
    pub criteria: Vec<Criterion>,
}

impl Brief {
    pub(crate) fn valid(&self) -> bool {
        (1..=MAX_SAFE).contains(&self.revision)
            && narrative_valid(&self.objective, &self.constraints, &self.criteria)
    }
}

/// Manifest file access rule.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestFile {
    pub path: FilePath,
    pub writable: bool,
}

/// Manifest check declaration. Arguments stay local and are omitted from planner context.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManifestCheck {
    pub id: PreviewId,
    pub argv: Vec<String>,
    pub timeout_ms: u64,
}

/// Visible and sealed test-suite digests.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SuiteDigests {
    pub visible_digest: Digest,
    pub sealed_digest: Digest,
}

/// Optional upstream digest binding in a trusted manifest.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceDigests {
    pub brief_digest: Digest,
    pub suite_digest: Digest,
}

/// Trusted, versioned manifest describing one offline fixture profile.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub(crate) version: Version,
    pub case_id: PreviewId,
    pub(crate) profile: Profile,
    pub environment_digest: Digest,
    pub suites: SuiteDigests,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub source: Option<SourceDigests>,
    pub files: Vec<ManifestFile>,
    pub checks: Vec<ManifestCheck>,
    pub limits: Limits,
}

fn present<'de, D, T>(deserializer: D) -> std::result::Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

impl Manifest {
    pub(crate) fn valid(&self) -> bool {
        self.limits.valid()
            && between(self.files.len(), 1, 64)
            && unique(self.files.iter().map(|file| &file.path))
            && between(self.checks.len(), 1, 64)
            && unique(self.checks.iter().map(|check| &check.id))
            && self.checks.iter().all(|check| {
                (1..=720_000).contains(&check.timeout_ms)
                    && between(check.argv.len(), 1, 16)
                    && check.argv.iter().all(|arg| {
                        !arg.is_empty()
                            && arg.encode_utf16().count() <= 240
                            && !arg.contains(['\0', '\n', '\r'])
                    })
            })
    }
}

/// A node in a proposed plan.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanNode {
    pub id: PreviewId,
    pub needs: Vec<PreviewId>,
    pub reads: Vec<FilePath>,
    pub writes: Vec<FilePath>,
    pub criteria: Vec<PreviewId>,
    pub check_ids: Vec<PreviewId>,
}

impl PlanNode {
    fn valid(&self) -> bool {
        fn set<T: Ord>(values: &[T], minimum: usize) -> bool {
            between(values.len(), minimum, 64) && unique(values)
        }

        set(&self.needs, 0)
            && set(&self.reads, 0)
            && set(&self.writes, 1)
            && set(&self.criteria, 1)
            && set(&self.check_ids, 1)
    }
}

/// Candidate plan tied to the exact context and policy.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Plan {
    pub run_id: PreviewId,
    pub revision: u64,
    pub(crate) version: Version,
    pub case: Case,
    pub policy_digest: Digest,
    pub limits: Limits,
    pub nodes: Vec<PlanNode>,
}

impl Plan {
    /// Builds a proposal with the current context's bindings and the given plan.
    pub fn propose(context: &Context, limits: Limits, nodes: Vec<PlanNode>) -> Self {
        Self {
            run_id: context.run_id.clone(),
            revision: context.revision,
            version: Version,
            case: context.case.clone(),
            policy_digest: context.policy_digest.clone(),
            limits,
            nodes,
        }
    }

    pub(crate) fn valid(&self) -> bool {
        (1..=MAX_SAFE).contains(&self.revision)
            && self.limits.valid()
            && between(self.nodes.len(), 1, 3)
            && unique(self.nodes.iter().map(|node| &node.id))
            && self.nodes.iter().all(PlanNode::valid)
    }
}

/// Git object digest and access rule visible to the offline planner.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextFile {
    pub path: FilePath,
    pub writable: bool,
    pub digest: Digest,
}

/// Check metadata which the planner may reference by ID.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContextCheck {
    pub id: PreviewId,
    pub timeout_ms: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Provenance {
    agent: Agent,
    template: Template,
    runtime: Runtime,
    document: Profile,
    prompt: NotApplicable,
    model_requested: NotApplicable,
    model_observed: NotApplicable,
    reasoning_requested: NotApplicable,
    reasoning_observed: NotApplicable,
    skill: NotApplicable,
}

/// Redacted planner context constructed from the authorized Git commit.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Context {
    pub run_id: PreviewId,
    pub revision: u64,
    pub(crate) version: Version,
    pub(crate) role: Role,
    pub(crate) profile: Profile,
    pub(crate) provenance: Provenance,
    pub case: Case,
    pub policy_digest: Digest,
    pub limits: Limits,
    pub objective: String,
    pub constraints: Vec<String>,
    pub criteria: Vec<Criterion>,
    pub files: Vec<ContextFile>,
    pub checks: Vec<ContextCheck>,
}

impl Context {
    /// Returns the key under which this context is recorded.
    pub fn key(&self) -> PreviewKey {
        PreviewKey {
            run_id: self.run_id.clone(),
            revision: self.revision,
        }
    }

    pub(crate) fn valid(&self) -> bool {
        (1..=MAX_SAFE).contains(&self.revision)
            && self.limits.valid()
            && narrative_valid(&self.objective, &self.constraints, &self.criteria)
            && between(self.files.len(), 1, 64)
            && unique(self.files.iter().map(|file| &file.path))
            && between(self.checks.len(), 1, 64)
            && unique(self.checks.iter().map(|check| &check.id))
            && self
                .checks
                .iter()
                .all(|check| (1..=720_000).contains(&check.timeout_ms))
    }
}

/// Context packet shown to the file peer.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContextPacket {
    pub context: Context,
    pub context_digest: Digest,
}

/// Parsed offline peer response. It must still be matched against the context.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum PeerReply {
    Proposal {
        version: Version,
        context_digest: Digest,
        plan: Box<Plan>,
    },
    Question {
        version: Version,
        context_digest: Digest,
        question: Question,
    },
    Refusal {
        version: Version,
        context_digest: Digest,
        reason: OutsideScope,
    },
}

impl PeerReply {
    /// Creates a proposal peer response bound to a context.
    pub fn propose(context_digest: Digest, plan: Plan) -> Self {
        Self::Proposal {
            version: Version,
            context_digest,
            plan: Box::new(plan),
        }
    }

    /// Creates a peer response requesting clarification.
    pub fn ask(context_digest: Digest, question: Question) -> Self {
        Self::Question {
            version: Version,
            context_digest,
            question,
        }
    }

    /// Creates a peer response declining an out-of-scope request.
    pub fn decline(context_digest: Digest) -> Self {
        Self::Refusal {
            version: Version,
            context_digest,
            reason: OutsideScope::Value,
        }
    }

    pub(crate) fn valid(&self) -> bool {
        match self {
            Self::Proposal { plan, .. } => plan.valid(),
            _ => true,
        }
    }
}

/// Stable outcome of a planning attempt, persisted in the journal.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Outcome {
    Proposal {
        plan: Box<Plan>,
        plan_digest: Digest,
        order: Vec<PreviewId>,
    },
    Question {
        question: Question,
    },
    Refusal {
        reason: Refusal,
    },
}

impl Outcome {
    /// Digest that an operator must supply to confirm a proposal.
    pub fn plan_digest(&self) -> Option<&Digest> {
        match self {
            Self::Proposal { plan_digest, .. } => Some(plan_digest),
            _ => None,
        }
    }
}

/// Private intent stored before the peer is called.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Intent {
    pub(crate) version: Version,
    pub(crate) context: Context,
    pub(crate) context_digest: Digest,
    pub(crate) manifest: Manifest,
    pub(crate) project: PreviewId,
    pub(crate) branch: Branch,
    pub(crate) root_scope: Digest,
    pub(crate) repository_identity: Digest,
}

impl Intent {
    /// Returns the redacted context packet.
    pub fn into_packet(self) -> ContextPacket {
        ContextPacket {
            context: self.context,
            context_digest: self.context_digest,
        }
    }

    /// Returns the authorized project directory name.
    pub fn project(&self) -> &PreviewId {
        &self.project
    }

    /// Returns the authorized local branch.
    pub fn branch(&self) -> &Branch {
        &self.branch
    }

    /// Returns the private, trusted manifest.
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// Reopens the project and checks its identity and recorded base.
    ///
    /// # Errors
    ///
    /// Returns a refusal on repository drift, unavailable state or deadline.
    pub fn verify_current(
        &self,
        root: &std::path::Path,
        deadline: std::time::Instant,
    ) -> Result<forgecrade_git::Repository> {
        crate::planning::verify_current(root, self, deadline)
    }

    /// Returns the redacted context.
    pub fn context(&self) -> &Context {
        &self.context
    }
}

/// Phase of a single preview journal event.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Intent,
    Outcome,
    Confirmation,
}

impl Phase {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Intent => "intent",
            Self::Outcome => "outcome",
            Self::Confirmation => "confirmation",
        }
    }
}

/// Public identifier for a durable event, without the event body.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    pub run_id: PreviewId,
    pub revision: u64,
    pub(crate) version: Version,
    pub context_digest: Digest,
    pub sequence: u64,
    pub phase: Phase,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Confirmation {
    pub version: Version,
    pub plan_digest: Digest,
    pub at: u64,
}

/// A journal response with its receipt and any operator-facing status.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Response {
    Proposal {
        plan: Box<Plan>,
        plan_digest: Digest,
        order: Vec<PreviewId>,
        receipt: Receipt,
    },
    Question {
        question: Question,
        status: NeedsInput,
        receipt: Receipt,
    },
    Refusal {
        reason: Refusal,
        receipt: Option<Receipt>,
    },
    Result(ResultResponse),
}

/// Successful confirmation or a page of receipt history.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(
    tag = "status",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum ResultResponse {
    PreviewConfirmed {
        plan_digest: Digest,
        confirmed_at: u64,
        receipt: Receipt,
    },
    PreviewEvents {
        receipts: Vec<Receipt>,
    },
}

#[doc(hidden)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Version;

impl Serialize for Version {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_u8(1)
    }
}

impl<'de> Deserialize<'de> for Version {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        if u8::deserialize(deserializer)? == 1 {
            Ok(Self)
        } else {
            Err(serde::de::Error::custom("expected protocol version 1"))
        }
    }
}

macro_rules! literal {
    ($vis:vis $name:ident = $text:literal) => {
        #[doc(hidden)]
        #[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
        $vis enum $name {
            #[default]
            #[serde(rename = $text)]
            Value,
        }
    };
}

literal!(pub(crate) Profile = "m17-preview-v1");
literal!(pub(crate) Agent = "file-peer-v1");
literal!(pub(crate) Template = "preview-context-v1");
literal!(pub(crate) Runtime = "local-json-v1");
literal!(pub(crate) Role = "planner");
literal!(pub(crate) NotApplicable = "n/a");
literal!(pub OutsideScope = "outside_scope");
literal!(pub NeedsInput = "needs_input");
