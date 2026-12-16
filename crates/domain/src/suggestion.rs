use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
use sha2::{Digest as HashDigest, Sha256};

use crate::{
    AttemptId, Digest, DomainError, IntakeRun, IntakeStatus, PLANNER_MS, PlanSource, PlanTurn,
    Profile, ProjectAction, ProjectId, ProjectRegistration, Result, TextOperation, TextSelection,
    WorkFile, WorkMode, WorkPlan,
    validation::{
        add_time, example, js_whitespace, one, optional, positive, require, require_option, trim,
    },
    workflow::{selection_issue, validate_work},
};

/// Fixed file pair a planned suggestion may inspect.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SuggestionFiles;

impl Serialize for SuggestionFiles {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        [WorkFile::Index, WorkFile::IndexTest].serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SuggestionFiles {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        if <[WorkFile; 2]>::deserialize(deserializer)? == [WorkFile::Index, WorkFile::IndexTest] {
            Ok(Self)
        } else {
            Err(D::Error::custom(
                "suggestions require the standard file pair",
            ))
        }
    }
}

/// Frozen planner grammar corresponding to the persisted reservation.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub enum PlanningVersion {
    /// Historical vocabulary matcher kept for replay.
    One,
    /// Full Italian clause parser.
    #[default]
    Two,
}

impl From<PlanningVersion> for u8 {
    fn from(value: PlanningVersion) -> Self {
        match value {
            PlanningVersion::One => 1,
            PlanningVersion::Two => 2,
        }
    }
}

impl TryFrom<u8> for PlanningVersion {
    type Error = DomainError;

    fn try_from(value: u8) -> Result<Self> {
        match value {
            1 => Ok(Self::One),
            2 => Ok(Self::Two),
            _ => Err(DomainError::Invalid("planner version")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PlannerRole {
    Suggest,
}

/// Single-use reservation for a read-only planner attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reservation {
    /// Attempt identifier.
    pub id: AttemptId,
    /// Positive fencing token.
    pub token: u64,
    /// Digest of the authorized request context.
    pub context: Digest,
    role: PlannerRole,
    /// Frozen planner version.
    pub version: PlanningVersion,
    #[serde(with = "one")]
    turns: (),
}

impl Reservation {
    /// Construct a one-turn suggestion reservation.
    ///
    /// The caller records it before contacting any runtime.
    pub fn new(id: AttemptId, token: u64, context: Digest, version: PlanningVersion) -> Self {
        Self {
            id,
            token,
            context,
            role: PlannerRole::Suggest,
            version,
            turns: (),
        }
    }
}

/// Projected planner reservation and its evidence when closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Planning {
    /// Reserved identity and context.
    #[serde(flatten)]
    pub reservation: Reservation,
    /// Local peer or separate T3 runtime.
    pub mode: WorkMode,
    /// When planning was reserved in Unix milliseconds.
    pub started_at: u64,
    /// Exclusive proposal verification deadline.
    pub expires_at: u64,
    /// Why the planner paused when it could not verify a proposal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<PlanningIssue>,
    /// Digest of the verified proposal when available.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<Digest>,
    /// Observed turn receipt for T3 mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<PlanTurn>,
}

impl Planning {
    /// Observed readonly turn receipt, when this proposal used T3.
    pub fn turn(&self) -> Option<&PlanTurn> {
        self.turn.as_ref()
    }
}

impl std::ops::Deref for Planning {
    type Target = Reservation;

    fn deref(&self) -> &Self::Target {
        &self.reservation
    }
}

/// Reason a read-only planner could not produce a verified proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanningIssue {
    /// Request cannot be resolved by the permitted grammar.
    Unclear,
    /// Request exceeds the approved input vocabulary or length.
    Scope,
    /// Acceptance example is missing or does not show all changes.
    Example,
    /// Standard base or file pair could not be verified.
    Source,
    /// Turn or receipt could not be matched reliably.
    Unconfirmed,
    /// Suggestion does not match the authorized input.
    Mismatch,
    /// Provider rate limit.
    RateLimit,
    /// Provider quota reached.
    Quota,
    /// Planner time limit reached.
    Timeout,
    /// Provider authentication failure.
    Auth,
    /// Provider unavailable.
    Provider,
    /// Operator stopped this attempt.
    Cancelled,
}

impl PlanningIssue {
    /// Operator-facing explanation projected in the request.
    pub const fn question(self) -> &'static str {
        match self {
            Self::Cancelled => {
                "Tentativo annullato. Verifica in sola lettura se il provider ha già ricevuto la richiesta."
            }
            Self::RateLimit => {
                "Limite di frequenza raggiunto. Verifica lo stato del turno originale prima di procedere."
            }
            Self::Quota => {
                "Quota esaurita. Controlla il piano e il turno originale senza cambiare provider."
            }
            Self::Timeout => "Tempo scaduto. Verifica il turno originale e la ricevuta locale.",
            Self::Provider => {
                "Modello o provider non disponibile. Conserva il profilo autorizzato."
            }
            Self::Auth => "Autenticazione non confermata. Verifica la sessione autorizzata.",
            Self::Scope => "Richiesta fuori dal profilo di formattazione.",
            Self::Unclear => "Operazione non univoca.",
            Self::Example => {
                "Il criterio deve mostrare tutte le trasformazioni con un esempio coerente."
            }
            Self::Source => "La base standard o i due file autorizzati non sono confermati.",
            Self::Mismatch => "Il suggerimento non corrisponde alla richiesta e al criterio.",
            Self::Unconfirmed => {
                "Esito incerto. Confronta il turno originale con la ricevuta e la base. Tentativo sospeso."
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SuggestionFileId {
    Index,
}

/// Compact structured peer reply proposing one or two finite operations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Suggestion {
    /// Operations proposed by the peer.
    pub ops: Vec<TextOperation>,
    files: SuggestionFileId,
}

impl Suggestion {
    /// Build a local peer reply for the standard file pair.
    ///
    /// # Errors
    ///
    /// Requires one or two operations. Semantic binding to a request is checked
    /// when applying the observation.
    pub fn new(ops: Vec<TextOperation>) -> Result<Self> {
        require((1..=2).contains(&ops.len()), DomainError::Planner)?;
        Ok(Self {
            ops,
            files: SuggestionFileId::Index,
        })
    }
}

/// The one permissible refusal for a planner peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnclearReply {
    /// No unambiguous supported operation was found.
    Unclear,
}

/// Restricted reply accepted from a planner peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum SuggestionOutput {
    /// Proposed operations on the fixed standard pair.
    Suggestion(Suggestion),
    /// The peer reported uncertainty.
    Unclear {
        /// Closed literal limiting what may enter from the runtime reply.
        issue: UnclearReply,
    },
}

/// Verified proposal payload as recorded in a planner observation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuggestionProposal {
    /// Parsed peer reply.
    pub suggestion: Suggestion,
    /// Exact selection authorized by the original request and example.
    pub selection: TextSelection,
    /// Validated graph bound to the exact context.
    pub plan: WorkPlan,
    /// Digest to be confirmed independently before launch.
    pub digest: Digest,
    /// Runtime turn required in T3 mode.
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub turn: Option<PlanTurn>,
}

/// Recorded result of one reserved planner attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum SuggestionResult {
    /// The planner paused with a closed reason.
    Issue {
        /// Classified terminal reason.
        issue: PlanningIssue,
    },
    /// A verified proposal was recorded.
    Proposal(Box<SuggestionProposal>),
}

/// A response observed for the specified planner reservation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestionObservation {
    /// Planner attempt identifier.
    pub id: AttemptId,
    /// Fencing token captured from the intent.
    pub token: u64,
    /// Authorized request context.
    pub context: Digest,
    /// Verification time before a possibly delayed journal append. Absent for v1.
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub verified_at: Option<u64>,
    /// Verified proposal or terminal issue.
    pub result: SuggestionResult,
}

/// Independent operator confirmation of the displayed proposal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Confirmation {
    /// Planner attempt being confirmed.
    pub attempt: AttemptId,
    /// Digest displayed with the proposal.
    pub digest: Digest,
    /// Exact selections displayed in the proposal.
    pub selection: TextSelection,
}

/// Sanitized text for a peer and the expected local selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannerInput {
    /// Normalized text from the closed vocabulary. This is the only request text for the peer.
    pub text: String,
    /// Locally verified selection and example. This stays in ForgeCrade.
    pub selection: TextSelection,
}

/// Parse a peer reply with exact canonical keys and values.
///
/// # Errors
///
/// Returns an error for duplicate or unknown keys, noncanonical replies,
/// unsupported operations or other malformed data.
pub fn parse_suggestion(value: &str) -> Result<SuggestionOutput> {
    let output: SuggestionOutput =
        serde_json::from_str(value).map_err(DomainError::PlannerCodec)?;
    let compact: String = value
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'))
        .collect();
    let canonical = serde_json::to_string(&output).map_err(DomainError::PlannerCodec)?;
    require(
        canonical == compact
            && match &output {
                SuggestionOutput::Suggestion(s) => (1..=2).contains(&s.ops.len()),
                SuggestionOutput::Unclear { .. } => true,
            },
        DomainError::Planner,
    )?;
    Ok(output)
}

fn hash(input: impl Serialize) -> Result<Digest> {
    let bytes = serde_json::to_vec(&input).map_err(DomainError::PlannerCodec)?;
    Ok(Digest::from_bytes(Sha256::digest(bytes).into()))
}

/// Compute the historical canonical context digest before reserving a planner.
///
/// # Errors
///
/// Requires a suggest command within the supplied request scope, and intact
/// root and repository fingerprints.
pub fn planner_context(
    scope: &ProjectRegistration,
    run: &IntakeRun,
    action: &ProjectAction,
    version: PlanningVersion,
) -> Result<Digest> {
    let ProjectAction::Suggest {
        scope: command,
        run: run_id,
        sha,
        files,
        mode,
        ..
    } = action
    else {
        return Err(DomainError::Planner);
    };
    require(
        *sha == run.sha && command.project == scope.id && *run_id == run.id,
        DomainError::Planner,
    )?;
    let root = require_option(scope.root, DomainError::Planner)?;
    let identity = require_option(scope.identity, DomainError::Planner)?;

    // An array is part of the v1/v2 contract. The tag and write scope participate in the hash.
    // serde implements tuples through arity 16, so serialize the array directly.
    struct Context<'a> {
        scope: &'a ProjectRegistration,
        run: &'a IntakeRun,
        version: PlanningVersion,
        root: Digest,
        identity: Digest,
        files: SuggestionFiles,
        mode: WorkMode,
        key: crate::OperationId,
    }
    impl Serialize for Context<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
            use serde::ser::SerializeSeq;
            let Context {
                scope,
                run,
                version,
                root,
                identity,
                files,
                mode,
                key,
            } = self;
            let mut sequence = serializer.serialize_seq(Some(18))?;
            sequence.serialize_element(&format!("suggest-v{}", u8::from(*version)))?;
            sequence.serialize_element(root)?;
            sequence.serialize_element(identity)?;
            sequence.serialize_element(&scope.id)?;
            sequence.serialize_element(&run.id)?;
            sequence.serialize_element(&run.configuration)?;
            sequence.serialize_element(&run.profile)?;
            sequence.serialize_element(&run.branch)?;
            sequence.serialize_element(&run.sha)?;
            sequence.serialize_element(&run.request.request)?;
            sequence.serialize_element(&run.criteria)?;
            sequence.serialize_element(&run.question)?;
            sequence.serialize_element(&run.answers)?;
            sequence.serialize_element(&run.priority)?;
            sequence.serialize_element(&run.seconds)?;
            sequence.serialize_element(files)?;
            sequence.serialize_element(mode)?;
            sequence.serialize_element(key)?;
            sequence.end()
        }
    }
    hash(Context {
        scope,
        run,
        version,
        root,
        identity,
        files: *files,
        mode: *mode,
        key: command.key,
    })
}

/// Compute the exact proposal digest from a validated graph and its reservation.
///
/// # Errors
///
/// Returns an error if serialization fails.
pub fn suggestion_digest(planning: &Planning, plan: &WorkPlan) -> Result<Digest> {
    hash((
        format!("preview-v{}", u8::from(planning.version)),
        planning.context,
        planning.id,
        planning.token,
        planning.mode,
        planning.started_at,
        planning.expires_at,
        plan,
    ))
}

const WORDS: &str = concat!(
    "per le la il lo un una gli i della del delle nel nelle di in da e poi prima quindi anche alla alle con solo soltanto tutti tutte ",
    "etichette etichetta titoli titolo biblioteca scheda schede rubrica elenco catalogo testo testi riga righe parole lettere caratteri frase frasi ",
    "rimuovi togli elimina taglia ripulisci compatta normalizza riduci comprimi spazi spaziatura doppi multipli ripetuti esterni iniziali finali interni singoli ",
    "converti trasforma metti rendi porta usa scrivi tutto minuscolo minuscole maiuscolo maiuscole sistema migliora formatta uniforma"
);

fn removal(word: &str) -> bool {
    matches!(word, "rimuovi" | "togli" | "elimina" | "taglia")
}

fn compaction(word: &str) -> bool {
    matches!(word, "compatta" | "comprimi")
}

fn case_change(word: &str) -> bool {
    matches!(
        word,
        "converti" | "trasforma" | "metti" | "porta" | "scrivi"
    )
}

fn grammar_v1(text: &str) -> Option<Vec<TextOperation>> {
    let words: Vec<_> = text.split(' ').collect();
    let has = |alternatives: &[&str]| words.iter().any(|w| alternatives.contains(w));
    let trim = has(&["esterni"])
        || words
            .windows(3)
            .any(|w| w == ["iniziali", "e", "finali"] || w == ["finali", "e", "iniziali"]);
    let compact = has(&["compatta", "normalizza", "riduci", "comprimi"]);
    let remove = words.iter().copied().any(removal);
    let lower = has(&["minuscolo", "minuscole"]);
    let upper = has(&["maiuscolo", "maiuscole"]);
    if (upper && lower)
        || trim != remove
        || (trim || compact) != has(&["spazi", "spaziatura"])
        || (trim && compact && has(&["solo", "soltanto"]))
        || (has(&["iniziali", "finali"]) && !trim)
        || (has(&["interni", "doppi", "multipli", "ripetuti", "singoli"]) && !compact)
        || !(trim || compact || lower || upper)
    {
        return None;
    }
    let mut ops = Vec::new();
    if compact {
        ops.push(TextOperation::Spaces);
    } else if trim {
        ops.push(TextOperation::Trim);
    }
    if lower || upper {
        ops.push(if lower {
            TextOperation::Lower
        } else {
            TextOperation::Upper
        });
    }
    Some(ops)
}

fn context_prefix(text: &str) -> &str {
    // Match the exact optional project-neutral prefix from the v2 grammar.
    for scope in [
        "per le etichette",
        "per i titoli",
        "per le schede",
        "per le righe",
    ] {
        let Some(rest) = text.strip_prefix(scope) else {
            continue;
        };
        for subject in [
            " della biblioteca",
            " della rubrica",
            " del catalogo",
            " del testo",
            "",
        ] {
            if let Some(part) = rest.strip_prefix(subject)
                && let Some(body) = part.strip_prefix(", ").or_else(|| part.strip_prefix(' '))
            {
                return body;
            }
        }
    }
    text
}

fn clauses(body: &str) -> Vec<Vec<&str>> {
    let mut iter = body.split(' ').peekable();
    let mut clauses = vec![Vec::new()];
    while let Some(word) = iter.next() {
        let verb = |part: &str| removal(part) || compaction(part) || case_change(part);
        if matches!(word, "e" | "poi" | "quindi") && iter.peek().is_some_and(|part| verb(part)) {
            clauses.push(Vec::new());
        } else if word == "e"
            && iter
                .peek()
                .is_some_and(|part| matches!(*part, "poi" | "quindi"))
        {
            let mut next = iter.clone();
            next.next();
            if next.next().is_some_and(verb) {
                iter.next();
                clauses.push(Vec::new());
            } else if let Some(current) = clauses.last_mut() {
                current.push(word);
            }
        } else if let Some(current) = clauses.last_mut() {
            current.push(word);
        }
    }
    clauses
}

fn outer(clause: &[&str], only: bool) -> bool {
    if let Some((&verb, rest)) = clause.split_first()
        && removal(verb)
    {
        let rest = if only {
            let Some(("solo" | "soltanto", rest)) =
                rest.split_first().map(|(word, rest)| (*word, rest))
            else {
                return false;
            };
            rest
        } else {
            rest
        };
        let rest = rest.strip_prefix(&["gli"]).unwrap_or(rest);
        return matches!(
            rest,
            ["spazi", "esterni"]
                | ["spazi", "iniziali", "e", "finali"]
                | ["spazi", "finali", "e", "iniziali"]
        );
    }
    false
}

fn inner(clause: &[&str]) -> bool {
    matches!(clause, [verb, "gli", "spazi", "interni"] | [verb, "quelli", "interni"] if compaction(verb))
}

fn letter_case(clause: &[&str]) -> Option<TextOperation> {
    let (verb, rest) = clause.split_first()?;
    if !case_change(verb) {
        return None;
    }
    let rest = match rest {
        ["il", "testo", rest @ ..]
        | ["i", "titoli", rest @ ..]
        | ["le", "etichette", rest @ ..]
        | ["tutto", rest @ ..] => rest,
        _ => rest,
    };
    match rest {
        ["in", "minuscolo"] => Some(TextOperation::Lower),
        ["in", "maiuscolo"] => Some(TextOperation::Upper),
        _ => None,
    }
}

fn grammar_v2(text: &str) -> Option<Vec<TextOperation>> {
    let clauses = clauses(context_prefix(text));
    let mut clauses: Vec<_> = clauses.iter().map(Vec::as_slice).collect();
    let first = *clauses.first()?;
    let mut ops = Vec::new();
    if outer(first, false) || (clauses.len() == 1 && outer(first, true)) {
        clauses.remove(0);
        if outer(first, false) && clauses.first().is_some_and(|next| inner(next)) {
            clauses.remove(0);
            ops.push(TextOperation::Spaces);
        } else {
            ops.push(TextOperation::Trim);
        }
    }
    if let Some(next) = clauses.first() {
        ops.push(letter_case(next)?);
        clauses.remove(0);
    }
    (clauses.is_empty() && !ops.is_empty()).then_some(ops)
}

fn acceptance_example(criterion: &str) -> Option<(&str, &str)> {
    let (input, rest) = criterion.strip_prefix('"')?.split_once('"')?;
    let rest = rest.trim_start_matches(js_whitespace);
    let expected = rest
        .strip_prefix("->")
        .or_else(|| rest.strip_prefix('→'))?
        .trim_start_matches(js_whitespace)
        .strip_prefix('"')?
        .strip_suffix('"')?;
    (!input.is_empty() && example(input) && example(expected)).then_some((input, expected))
}

fn normalize(input: &str) -> String {
    input
        .split(js_whitespace)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Interpret the recorded request according to the grammar pinned at reservation.
///
/// # Errors
///
/// Returns the closed issue distinguishing an out-of-scope request, unsupported
/// clauses and a missing or inconsistent example.
pub fn planner_input(run: &IntakeRun) -> std::result::Result<PlannerInput, PlanningIssue> {
    let legacy = run
        .planning
        .as_ref()
        .is_some_and(|p| p.version == PlanningVersion::One);
    let raw = normalize(&run.request.request.to_lowercase());
    let text = if legacy {
        normalize(&raw.replace(['.', ',', ';', ':', '!'], " "))
    } else {
        raw.strip_suffix(['.', '!']).unwrap_or(&raw).to_owned()
    };
    let vocabulary = |candidate: &str| {
        WORDS.split_ascii_whitespace().any(|word| candidate == word)
            || (!legacy && candidate == "quelli")
    };
    if text.is_empty()
        || run.request.request.encode_utf16().count() > 240
        || !trim(&run.question).is_empty()
        || text
            .replace(',', "")
            .split(' ')
            .any(|word| !vocabulary(word))
    {
        return Err(PlanningIssue::Scope);
    }
    let ops = if legacy {
        grammar_v1(&text)
    } else {
        grammar_v2(&text)
    }
    .ok_or(PlanningIssue::Unclear)?;
    let criterion = if trim(&run.criteria).is_empty() {
        run.answers
            .first()
            .map_or("", |answer| trim(&answer.answer))
    } else {
        trim(&run.criteria)
    };
    let (input, expected) = acceptance_example(criterion).ok_or(PlanningIssue::Example)?;
    let selection = TextSelection {
        operations: ops,
        files: vec![WorkFile::Index, WorkFile::IndexTest],
        input: input.to_owned(),
        expected: expected.to_owned(),
    };
    if selection_issue(&selection).is_some() {
        return Err(PlanningIssue::Example);
    }
    Ok(PlannerInput { text, selection })
}

pub(crate) fn open_planning(
    scope: &ProjectRegistration,
    run: &mut IntakeRun,
    action: &ProjectAction,
    reservation: Reservation,
    mode: WorkMode,
    at: u64,
) -> Result<()> {
    require(
        mode != WorkMode::Offline
            && run.planning.is_none()
            && run.proposal.is_none()
            && run.selection.is_none()
            && run.status == IntakeStatus::Ready
            && run.profile == Profile::Test
            && positive(reservation.token)
            && reservation.context == planner_context(scope, run, action, reservation.version)?
            && reservation.id.as_str() != run.id.as_str()
            && action
                .key()
                .is_some_and(|key| reservation.id.as_str() != key.as_str()),
        DomainError::Planner,
    )?;
    let expires_at = require_option(add_time(at, PLANNER_MS), DomainError::Planner)?;
    run.planning = Some(Planning {
        reservation,
        mode,
        started_at: at,
        expires_at,
        issue: None,
        digest: None,
        turn: None,
    });
    run.status = IntakeStatus::Planning;
    Ok(())
}

pub(crate) fn finish_planning(
    run: &mut IntakeRun,
    observation: &SuggestionObservation,
    project: ProjectId,
    at: u64,
) -> Result<()> {
    let p = require_option(run.planning.as_ref(), DomainError::Planner)?;
    require(
        run.status == IntakeStatus::Planning
            && p.context == observation.context
            && p.token == observation.token
            && p.id == observation.id
            && at >= p.started_at,
        DomainError::Planner,
    )?;
    let verified = observation.verified_at.unwrap_or(at);
    require(
        (p.version == PlanningVersion::One) == observation.verified_at.is_none()
            && verified >= p.started_at
            && verified <= at,
        DomainError::Planner,
    )?;
    let proposal = match &observation.result {
        SuggestionResult::Issue { issue } => {
            require_option(run.planning.as_mut(), DomainError::Planner)?.issue = Some(*issue);
            run.pending = issue.question().to_owned();
            run.status = IntakeStatus::NeedsInput;
            return Ok(());
        }
        SuggestionResult::Proposal(proposal) => proposal,
    };
    let input = planner_input(run).map_err(|_| DomainError::Planner)?;
    require(
        verified < p.expires_at
            && proposal.suggestion.ops == input.selection.operations
            && proposal.selection == input.selection
            && proposal
                .plan
                .binding
                .as_ref()
                .is_some_and(|b| b.source == PlanSource::Standard)
            && proposal.turn.is_some() == (p.mode == WorkMode::T3)
            && proposal.digest == suggestion_digest(p, &proposal.plan)?,
        DomainError::Planner,
    )?;
    if let Some(turn) = &proposal.turn {
        require(
            turn.valid()
                && turn.input_sha == run.sha
                && turn.started_at >= p.started_at
                && turn.completed_at >= turn.started_at
                && turn.completed_at <= verified,
            DomainError::Planner,
        )?;
    }
    run.selection = Some(proposal.selection.clone());
    validate_work(run, &proposal.plan, project)?;
    let planner = require_option(run.planning.as_mut(), DomainError::Planner)?;
    planner.turn.clone_from(&proposal.turn);
    planner.digest = Some(proposal.digest);
    run.proposal = Some(proposal.plan.clone());
    run.status = IntakeStatus::Ready;
    Ok(())
}

pub(crate) fn verify_confirmation(
    run: &IntakeRun,
    plan: &WorkPlan,
    confirmation: Option<&Confirmation>,
) -> Result<()> {
    match (run.planning.as_ref(), confirmation) {
        (None, None) => Ok(()),
        (Some(p), Some(c)) => require(
            p.digest == Some(c.digest)
                && c.attempt == p.id
                && Some(&c.selection) == run.selection.as_ref()
                && c.digest == suggestion_digest(p, plan)?,
            DomainError::Planner,
        ),
        _ => Err(DomainError::Planner),
    }
}
