//! Validated identifiers and wire records shared with the legacy turn journal.

use std::{
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

const CATALOG_BASE: &str = "067043b33c85fa9af8893f79bed14a6899802221";
const MAX_TIME: u64 = 8_640_000_000_000_000;

/// The runtime release this adapter understands.
pub const QUALIFIED_T3_VERSION: &str = "t3 v0.1.16";

/// Safe-to-display adapter failures. Process output and local paths are excluded.
#[derive(Debug, Error)]
pub enum ProviderError {
    /// Input did not match the authorized command or persisted intent.
    #[error("Invalid provider scope")]
    Scope,
    /// The runtime or platform has no qualified implementation for this operation.
    #[error("Provider capability unavailable")]
    Unavailable,
    /// Input or output failed wire validation.
    #[error("Incompatible provider protocol")]
    Protocol,
    /// The command's effects are unknown.
    #[error("Provider transport interrupted")]
    Transport,
    /// The operation cannot start or remain active after explicit cancellation.
    #[error("Provider operation cancelled")]
    Cancelled,
    /// The deadline or authorization lease has expired.
    #[error("Provider deadline exceeded")]
    Expired,
    /// The pinned bundle copy is owned by a different staging operation.
    #[error("Runtime staging busy")]
    StagingBusy,
    /// The intent or receipt has changed or is ambiguous.
    #[error("Provider journal conflict")]
    Conflict,
    /// The adapter cannot guarantee durability of its journal data.
    #[error("Provider journal unavailable")]
    Storage,
    /// The provider supplied a recognized stop code.
    #[error("Provider paused ({0})")]
    Stopped(StopCode),
}

/// Redacted provider errors that imply a pause without automatic resubmission.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum StopCode {
    /// The provider explicitly reported a rate limit.
    #[error("rate limit")]
    RateLimit,
    /// The provider explicitly reported a quota limit.
    #[error("quota")]
    Quota,
    /// The provider explicitly reported that authentication is required.
    #[error("authentication")]
    Auth,
    /// The provider explicitly reported a timeout.
    #[error("timeout")]
    Timeout,
    /// The provider or named model cannot serve the request.
    #[error("provider unavailable")]
    Provider,
}

/// Immutable branch naming recorded before dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchVersion {
    /// Historical flat `factory/<key>` branch.
    Legacy,
    /// Current `factory/<run>/<task>` branch.
    Scoped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum ProtocolVersion {
    #[serde(rename = "gpt-6-luna")]
    Luna,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct IntentWire {
    version: u8,
    key: String,
    sha: String,
    model: ProtocolVersion,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dispatch_version: Option<u8>,
}

/// A versioned logical turn, bound to one Git revision and branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "IntentWire", into = "IntentWire")]
pub struct TurnIntent {
    key: String,
    run: Uuid,
    sha: String,
    dispatch: DispatchVersion,
}

impl TurnIntent {
    /// Validates the run and role encoded in the key and an exact lowercase SHA-1.
    ///
    /// # Errors
    ///
    /// Returns [ProviderError::Scope] for malformed keys or a benchmark base mismatch.
    pub fn new(key: &str, sha: &str, dispatch: DispatchVersion) -> Result<Self, ProviderError> {
        let (run, suffix) = key
            .split_at_checked(36)
            .and_then(|(run, suffix)| Some((run, suffix.strip_prefix('-')?)))
            .ok_or(ProviderError::Scope)?;
        let parsed = Uuid::parse_str(run).map_err(|_| ProviderError::Scope)?;
        if parsed.hyphenated().to_string() != run
            || !sha_valid(sha)
            || !matches!(
                suffix,
                "net-1"
                    | "net-2"
                    | "tax-1"
                    | "tax-2"
                    | "total-1"
                    | "total-2"
                    | "review"
                    | "minutes"
                    | "inspect"
                    | "module"
                    | "examples"
                    | "audit"
                    | "suggest"
                    | "solo"
            )
            || (suffix == "solo" && (dispatch != DispatchVersion::Scoped || sha != CATALOG_BASE))
        {
            return Err(ProviderError::Scope);
        }
        Ok(Self {
            key: key.to_owned(),
            run: parsed,
            sha: sha.to_owned(),
            dispatch,
        })
    }

    /// The stable journal key.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// ForgeCrade run identity, distinct from the T3 run ID.
    pub fn run(&self) -> Uuid {
        self.run
    }

    /// Exact input revision.
    pub fn sha(&self) -> &str {
        &self.sha
    }

    /// Role or role and attempt drawn from the closed fixture profile.
    pub fn role(&self) -> &str {
        // Construction validated the ASCII UUID prefix and hyphen separator.
        &self.key[37..]
    }

    /// The expected T3 title. A title alone never authorizes or confirms a turn.
    pub fn title(&self) -> String {
        format!("forgecrade {} {}", self.key, self.sha)
    }

    /// Branch that must still point at the exact authorized input.
    pub fn branch(&self) -> String {
        match self.dispatch {
            DispatchVersion::Legacy => format!("factory/{}", self.key),
            DispatchVersion::Scoped => format!("factory/{}/{}", self.run, self.role()),
        }
    }

    /// The pinned model used in this transcript.
    pub fn model(&self) -> &'static str {
        "gpt-6-luna"
    }
}

impl TryFrom<IntentWire> for TurnIntent {
    type Error = ProviderError;

    fn try_from(value: IntentWire) -> Result<Self, Self::Error> {
        let dispatch = match (value.version, value.dispatch_version) {
            (1, None) => DispatchVersion::Legacy,
            (1, Some(2)) => DispatchVersion::Scoped,
            _ => return Err(ProviderError::Protocol),
        };
        Self::new(&value.key, &value.sha, dispatch)
    }
}

impl From<TurnIntent> for IntentWire {
    fn from(intent: TurnIntent) -> Self {
        Self {
            version: 1,
            key: intent.key,
            sha: intent.sha,
            model: ProtocolVersion::Luna,
            dispatch_version: (intent.dispatch == DispatchVersion::Scoped).then_some(2),
        }
    }
}

/// A caller-supplied fence with an absolute UTC deadline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DispatchLease {
    token: u64,
    expires_at: u64,
}

impl DispatchLease {
    /// Builds a fence. The adapter rechecks its expiry before each effect.
    ///
    /// # Errors
    ///
    /// Returns [ProviderError::Scope] for a zero or out-of-range timestamp or token.
    pub fn new(token: u64, expires_at_ms: u64) -> Result<Self, ProviderError> {
        if token == 0 || token > 9_007_199_254_740_991 || !time_valid(expires_at_ms) {
            return Err(ProviderError::Scope);
        }
        Ok(Self {
            token,
            expires_at: expires_at_ms,
        })
    }

    /// The fencing token.
    pub fn token(self) -> u64 {
        self.token
    }

    /// Timestamp at which the lease loses its authority.
    pub fn expires_at(self) -> u64 {
        self.expires_at
    }

    pub(crate) fn check(self) -> Result<(), ProviderError> {
        Self::new(self.token, self.expires_at)?;
        if now_ms()? >= self.expires_at {
            return Err(ProviderError::Expired);
        }
        Ok(())
    }
}

/// Opaque T3 identifiers bound to the exact Git checkout and provider interval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnBinding {
    project_id: String,
    thread_id: String,
    run_id: String,
    worktree: String,
    input_sha: String,
    started_at: u64,
    completed_at: u64,
}

impl TurnBinding {
    pub(crate) fn new(
        project_id: String,
        thread_id: String,
        run_id: String,
        worktree: String,
        input_sha: String,
        interval: TurnInterval,
    ) -> Result<Self, ProviderError> {
        let result = Self {
            project_id,
            thread_id,
            run_id,
            worktree,
            input_sha,
            started_at: interval.started_at,
            completed_at: interval.completed_at,
        };
        result.validate()?;
        Ok(result)
    }

    /// The project in T3's isolated runtime.
    pub fn project_id(&self) -> &str {
        &self.project_id
    }
    /// The public T3 thread ID.
    pub fn thread_id(&self) -> &str {
        &self.thread_id
    }
    /// The public T3 run ID.
    pub fn run_id(&self) -> &str {
        &self.run_id
    }
    /// The worktree basename relative to the configured per-project directory.
    pub fn worktree(&self) -> &str {
        &self.worktree
    }
    /// The Git revision initially checked out by this turn.
    pub fn input_sha(&self) -> &str {
        &self.input_sha
    }
    /// Time of the provider's correlated start notification.
    pub fn started_at(&self) -> u64 {
        self.started_at
    }
    /// Time of the provider's correlated completion notification.
    pub fn completed_at(&self) -> u64 {
        self.completed_at
    }

    pub(crate) fn validate(&self) -> Result<(), ProviderError> {
        if [self.project_id(), self.thread_id(), self.run_id()]
            .into_iter()
            .all(runtime_id_valid)
            && worktree_valid(self.worktree())
            && sha_valid(self.input_sha())
            && time_valid(self.started_at)
            && time_valid(self.completed_at)
            && self.started_at <= self.completed_at
        {
            Ok(())
        } else {
            Err(ProviderError::Protocol)
        }
    }
}

/// Correlated provider start and completion times in milliseconds since the UTC epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnInterval {
    /// Timestamp of the provider's start notification.
    pub started_at: u64,
    /// Timestamp of its terminal notification.
    pub completed_at: u64,
}

/// Durable terminal evidence. Output is restricted to the role's grammar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnReceipt {
    output: String,
    turn: TurnBinding,
}

impl TurnReceipt {
    pub(crate) fn new(
        output: String,
        turn: TurnBinding,
        intent: &TurnIntent,
    ) -> Result<Self, ProviderError> {
        let receipt = Self { output, turn };
        receipt.validate(intent)?;
        Ok(receipt)
    }

    /// Redacted, role-specific output. Arbitrary assistant prose is rejected.
    pub fn output(&self) -> &str {
        &self.output
    }

    /// Exact identities and times backing the result.
    pub fn turn(&self) -> &TurnBinding {
        &self.turn
    }

    pub(crate) fn validate(&self, intent: &TurnIntent) -> Result<(), ProviderError> {
        self.turn.validate()?;
        if self.turn.input_sha() != intent.sha()
            || self.output.encode_utf16().count() > 64
            || !output_allowed(intent, &self.output)
        {
            return Err(ProviderError::Protocol);
        }
        Ok(())
    }
}

/// Durable, versioned intent paired with the exact terminal evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleProof {
    /// Explicit scope and change/verdict evidence on new reservations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation: Option<Box<crate::RoleAttestation>>,
    /// Original authorized attempt and input revision.
    pub intent: TurnIntent,
    /// Correlated provider result.
    pub receipt: TurnReceipt,
}

impl RoleProof {
    /// Check an independently reconstructed reservation and its time window.
    ///
    /// # Errors
    /// Refuses mismatched identity, input, interval or output grammar.
    pub fn verify(
        &self,
        id: Uuid,
        role: &str,
        sha: &str,
        start: u64,
        end: u64,
    ) -> Result<(), ProviderError> {
        let expected = TurnIntent::new(&format!("{id}-{role}"), sha, DispatchVersion::Scoped)?;
        if id.is_nil()
            || self.intent != expected
            || self.receipt.turn.started_at < start
            || self.receipt.turn.completed_at > end
        {
            return Err(ProviderError::Conflict);
        }
        if let Some(record) = &self.attestation {
            record.verify(&expected, &self.receipt)?;
        }
        self.receipt.validate(&expected)
    }
}

/// Evidence for the two reserved turns of the confined Minutes fixture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MinutesProof {
    /// Author on the registered base.
    pub author: RoleProof,
    /// Independent review of the tested commit.
    pub review: RoleProof,
}

impl MinutesProof {
    /// Validate the two authorized identities in order and return the review verdict.
    ///
    /// # Errors
    /// Rejects inconsistent, reused or expired evidence.
    pub fn approved(
        &self,
        author: Uuid,
        reviewer: Uuid,
        base: &str,
        candidate: &str,
        at: u64,
        evaluated: u64,
    ) -> Result<bool, ProviderError> {
        let first = self.author.receipt.turn();
        let second = self.review.receipt.turn();
        if author == reviewer
            || first.thread_id() == second.thread_id()
            || first.run_id() == second.run_id()
            || first.worktree() == second.worktree()
            || evaluated >= at.saturating_add(300_000)
        {
            return Err(ProviderError::Conflict);
        }
        self.author
            .verify(author, "minutes", base, at, second.started_at())?;
        self.review.verify(
            reviewer,
            "inspect",
            candidate,
            first.completed_at(),
            evaluated,
        )?;
        match (&self.author.attestation, &self.review.attestation) {
            (None, None) => {}
            (Some(author), Some(review))
                if author
                    .request()
                    .paired_minutes(review.request(), at, author.changes()) => {}
            _ => return Err(ProviderError::Conflict),
        }
        Ok(self.review.receipt.output() == format!("APPROVE {candidate}"))
    }
}

/// An observation does not authorize dispatch or a Git mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Observation {
    /// The provider is queued or running the original turn.
    Pending,
    /// The provider confirmed completion and Git identity was revalidated.
    Completed(TurnReceipt),
    /// The provider confirmed the bound turn failed, was cancelled or was interrupted.
    Stopped,
    /// The adapter cannot establish a unique, confirmed outcome.
    Uncertain,
}

/// Expected Git identity supplied independently of the provider response.
#[derive(Debug)]
pub struct WorktreeProof<'a> {
    /// Authorized path in the per-project worktree directory.
    pub path: &'a std::path::Path,
    /// Exact branch associated with the durable dispatch intent.
    pub branch: &'a str,
    /// The authorized input revision.
    pub sha: &'a str,
}

/// Arguments for the bounded provider command set.
#[derive(Debug)]
pub enum ProviderCommand<'a> {
    /// Probe the pinned CLI release.
    Version,
    /// Probe a documented command's declared flags.
    Help(ThreadCommand),
    /// Help is the only supported Labs invocation.
    LabsHelp(crate::labs::LabsCli),
    /// Observe the runtime's project-scoped thread listing.
    List,
    /// Read one thread already found in the listing.
    Show(&'a str),
    /// Start a turn only after the caller records and verifies intent and lease.
    Start {
        /// Stable operation binding.
        intent: &'a TurnIntent,
        /// Authorized task message.
        message: &'a str,
        /// Fence checked immediately before the transport sends the request.
        lease: DispatchLease,
    },
    /// Start the single synthetic M2 task in its dedicated namespace.
    StartM2 {
        /// Exact base commit authorized for the fixed fixture.
        input: &'a crate::M2Input,
        /// Fence checked before the transport sends the request.
        lease: DispatchLease,
    },
    /// Interrupt the exact active thread and run when the transport supports it.
    Interrupt {
        /// The observed thread ID.
        thread_id: &'a str,
        /// Its observed latest run ID.
        run_id: &'a str,
    },
}

/// Public T3 commands used during capability discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadCommand {
    /// `thread list`.
    List,
    /// `thread show`.
    Show,
    /// `thread start`.
    Start,
}

impl ThreadCommand {
    /// The literal subcommand spelling.
    pub fn name(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Show => "show",
            Self::Start => "start",
        }
    }
}

pub(crate) fn runtime_id_valid(value: &str) -> bool {
    (1..=100).contains(&value.len())
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b':' | b'%' | b'-'))
}

pub(crate) fn worktree_valid(value: &str) -> bool {
    (1..=160).contains(&value.len())
        && value
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

pub(crate) fn sha_valid(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn time_valid(value: u64) -> bool {
    (1..=MAX_TIME).contains(&value)
}

pub(crate) fn now_ms() -> Result<u64, ProviderError> {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| ProviderError::Expired)?
        .as_millis();
    u64::try_from(ms).map_err(|_| ProviderError::Expired)
}

pub(crate) fn worktree_name(
    path: PathBuf,
    root: &std::path::Path,
) -> Result<String, ProviderError> {
    let name = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .ok_or(ProviderError::Protocol)?;
    if !worktree_valid(name) || path.as_os_str() != root.join(name).as_os_str() {
        return Err(ProviderError::Scope);
    }
    Ok(name.to_owned())
}

fn output_allowed(intent: &TurnIntent, output: &str) -> bool {
    match intent.role() {
        "module" | "examples" | "solo" | "minutes" => output == "DONE",
        "review" | "inspect" | "audit" => {
            let mut fields = output.split(' ');
            let (verdict, sha, reason, extra) =
                (fields.next(), fields.next(), fields.next(), fields.next());
            extra.is_none()
                && sha == Some(intent.sha())
                && match (verdict, reason) {
                    (Some("APPROVE" | "REJECT"), None) => true,
                    (
                        Some("REJECT"),
                        Some("LOGIC" | "TESTS" | "SCOPE" | "UNREADABLE" | "OTHER"),
                    ) => intent.role() != "review",
                    _ => false,
                }
        }
        "suggest" => valid_suggestion(output),
        _ => (1..=3).contains(&output.len()) && output.bytes().all(|c| c.is_ascii_digit()),
    }
}

fn valid_suggestion(output: &str) -> bool {
    // Whitespace around JSON tokens is allowed, but duplicate keys, reordered
    // fields and alternative string encodings cannot attest the legacy result.
    #[derive(Serialize, Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Operation {
        Spaces,
        Trim,
        Upper,
        Lower,
    }
    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Suggestion {
        ops: Vec<Operation>,
        files: IndexFiles,
    }
    #[derive(Serialize, Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum IndexFiles {
        Index,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Unclear {
        #[serde(rename = "issue")]
        _issue: Issue,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Issue {
        Unclear,
    }
    let canonical = output.replace([' ', '\t', '\r', '\n'], "");
    if canonical == r#"{"issue":"unclear"}"# {
        return serde_json::from_str::<Unclear>(output).is_ok();
    }
    serde_json::from_str::<Suggestion>(output).is_ok_and(|value| {
        (1..=2).contains(&value.ops.len())
            && serde_json::to_string(&value).is_ok_and(|expected| expected == canonical)
    })
}
