//! SQLite preview v2 journal, compatible with the legacy append-only layout.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;

use crate::{
    Digest, Intent, Outcome, Phase, PreviewId, PreviewKey, Receipt, Refusal, Response, Result,
    ResultResponse, canonical,
    execution::{
        ExecutionEvent, ExecutionResult, ExecutionRole, execution_result, validate_history,
    },
    files,
    planning::{plan_order, policy_digest, verify_current},
    wire::{Confirmation, MAX_SAFE, NeedsInput, Version, ensure},
};

const APPLICATION_ID: u32 = 0x4643_5056;
const SCHEMA_VERSION: u32 = 2;
const PREVIEW_SCHEMA: &[&str] = &[
    include_str!("preview_table.sql"),
    include_str!("preview_update.sql"),
    include_str!("preview_delete.sql"),
];
const EXECUTION_SCHEMA: &[&str] = &[
    include_str!("execution_table.sql"),
    include_str!("execution_update.sql"),
    include_str!("execution_delete.sql"),
];

/// Selects which SQLite mode is needed for an operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JournalMode {
    Create,
    Read,
    Confirm,
    Execute,
}

/// One preview revision with its validated intent, outcome and event receipts.
pub struct PreviewRecord {
    pub intent: Intent,
    pub outcome: Option<Outcome>,
    pub receipts: Vec<Receipt>,
    confirmation: Option<Confirmation>,
}

impl PreviewRecord {
    /// Returns whether the operator confirmed this proposal.
    pub fn confirmed(&self) -> bool {
        self.confirmed_at().is_some()
    }

    /// Timestamp of the original confirmation, in milliseconds since the Unix epoch.
    pub fn confirmed_at(&self) -> Option<u64> {
        self.confirmation.as_ref().map(|confirmed| confirmed.at)
    }
}

/// A connection to one local SQLite v2 preview journal.
pub struct PreviewJournal {
    db: std::sync::Arc<std::sync::Mutex<Connection>>,
    file: PathBuf,
}

impl PreviewJournal {
    /// Opens the directory containing the private preview database.
    ///
    /// The state directory must be outside the authorized projects. An empty
    /// database can be initialized only in [JournalMode::Create].
    ///
    /// # Errors
    ///
    /// Returns a stable refusal for unsupported paths, format, or SQLite contention.
    pub fn open(state: &Path, mode: JournalMode, project_root: Option<&Path>) -> Result<Self> {
        let path = files::journal_file(state, project_root, mode == JournalMode::Create)?;
        let mut flags = OpenFlags::SQLITE_OPEN_NOFOLLOW | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        flags |= if mode == JournalMode::Read {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        } else {
            OpenFlags::SQLITE_OPEN_READ_WRITE
        };
        let mut db = Connection::open_with_flags(&path, flags).map_err(sqlite_error)?;
        db.busy_timeout(Duration::from_secs(3))
            .map_err(sqlite_error)?;
        db.pragma_update(None, "trusted_schema", false)
            .map_err(sqlite_error)?;
        if mode == JournalMode::Create {
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sqlite_error)?;
            if application_id(&tx)? == 0
                && schema_version(&tx)? == 0
                && tx
                    .query_row("SELECT 1 FROM sqlite_schema LIMIT 1", [], |_| Ok(()))
                    .optional()
                    .map_err(sqlite_error)?
                    .is_none()
            {
                tx.pragma_update(None, "application_id", APPLICATION_ID)
                    .map_err(sqlite_error)?;
                tx.pragma_update(None, "user_version", SCHEMA_VERSION)
                    .map_err(sqlite_error)?;
                tx.execute_batch(&PREVIEW_SCHEMA.join(";\n"))
                    .map_err(sqlite_error)?;
            }
            tx.commit().map_err(sqlite_error)?;
        }
        let tx = db.transaction().map_err(sqlite_error)?;
        let schemas = schemas(&tx)?;
        ensure(
            application_id(&tx)? == APPLICATION_ID
                && schema_version(&tx)? == SCHEMA_VERSION
                && (matches_schema(&schemas, PREVIEW_SCHEMA) || matches_execution_schema(&schemas)),
            Refusal::IncompatibleReplay,
        )?;
        tx.commit().map_err(sqlite_error)?;
        if mode != JournalMode::Read {
            db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL")
                .map_err(sqlite_error)?;
        }
        if mode == JournalMode::Execute {
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sqlite_error)?;
            if !execution_ready(&tx)? {
                tx.execute_batch(&EXECUTION_SCHEMA.join(";\n"))
                    .map_err(sqlite_error)?;
            }
            tx.commit().map_err(sqlite_error)?;
        }
        Ok(Self {
            db: std::sync::Arc::new(std::sync::Mutex::new(db)),
            file: path,
        })
    }

    pub(crate) fn worker(&self) -> Self {
        Self {
            db: self.db.clone(),
            file: self.file.clone(),
        }
    }

    pub(crate) fn require_state_outside(&self, root: &Path) -> Result<()> {
        let root = files::directory(root, Refusal::RepositoryUnavailable)?;
        ensure(!self.file.starts_with(root), Refusal::InvalidInput)
    }

    /// Reads a revision and validates its complete record.
    ///
    /// # Errors
    ///
    /// Returns a refusal on corrupt, unsupported or inaccessible state.
    pub fn lookup(&mut self, key: &PreviewKey) -> Result<Option<PreviewRecord>> {
        ensure(key.valid(), Refusal::InvalidInput)?;
        self.transact(&key.run_id, TransactionBehavior::Deferred, |db, _| {
            read(db, key)
        })
    }

    /// Reads a revision's outcome, optionally preferring a historical confirmation.
    ///
    /// # Errors
    ///
    /// Returns a refusal for missing or incompatible preview state.
    pub fn response(&mut self, key: &PreviewKey, include_confirmation: bool) -> Result<Response> {
        ensure(key.valid(), Refusal::InvalidInput)?;
        self.transact(&key.run_id, TransactionBehavior::Deferred, |db, _| {
            response(db, key, include_confirmation)
        })
    }

    /// Lists at most one hundred receipts after the supplied run sequence.
    ///
    /// Gaps invalidate a replay even when the cursor is beyond the missing event.
    ///
    /// # Errors
    ///
    /// Returns a refusal for a missing run, an invalid cursor or an incompatible history.
    pub fn events(&mut self, run_id: &PreviewId, after: u64) -> Result<Response> {
        ensure(after <= MAX_SAFE, Refusal::InvalidInput)?;
        self.transact(run_id, TransactionBehavior::Deferred, |db, latest| {
            ensure(latest.is_some(), Refusal::UnknownPreview)?;
            let mut query = db.prepare(
                "SELECT revision,sequence FROM preview_events WHERE run=? AND sequence>? ORDER BY sequence LIMIT 100",
            ).map_err(sqlite_error)?;
            let mut rows = query.query(params![run_id.as_str(), i64::try_from(after).map_err(|_| Refusal::InvalidInput)?]).map_err(sqlite_error)?;
            let mut cache: BTreeMap<u64, Vec<Receipt>> = BTreeMap::new();
            let mut receipts = Vec::new();
            let mut expected = after + 1;
            while let Some(row) = rows.next().map_err(sqlite_error)? {
                let (revision, sequence): (i64, i64) = (
                    row.get(0).map_err(sqlite_error)?,
                    row.get(1).map_err(sqlite_error)?,
                );
                let (revision, sequence) = (positive(revision)?, positive(sequence)?);
                ensure(sequence == expected, Refusal::IncompatibleReplay)?;
                expected += 1;
                if let std::collections::btree_map::Entry::Vacant(slot) = cache.entry(revision) {
                    let key = PreviewKey { run_id: run_id.clone(), revision };
                    let prior = read(db, &key)?.ok_or(Refusal::IncompatibleReplay)?;
                    slot.insert(prior.receipts);
                }
                let receipt = cache[&revision].iter().find(|receipt| receipt.sequence == sequence)
                    .ok_or(Refusal::IncompatibleReplay)?;
                receipts.push(receipt.clone());
            }
            Ok(Response::Result(ResultResponse::PreviewEvents { receipts }))
        })
    }

    /// Confirms only the matching proposed digest on the latest revision and unchanged base.
    ///
    /// Confirmation records an operator's acknowledgement. A later execution
    /// request requires separate authority.
    ///
    /// # Errors
    ///
    /// Returns a refusal for stale, changed, missing or unconfirmed inputs.
    pub fn confirm(
        &mut self,
        root: &Path,
        key: &PreviewKey,
        plan_digest: &Digest,
        at: u64,
    ) -> Result<Response> {
        ensure(at <= MAX_SAFE, Refusal::InvalidInput)?;
        self.require_state_outside(root)?;
        let prior = self.lookup(key)?.ok_or(Refusal::UnknownPreview)?;
        verify_proposal(&prior, plan_digest)?;
        verify_current(root, &prior.intent, Instant::now() + Duration::from_secs(5))?;
        self.transact(&key.run_id, TransactionBehavior::Immediate, |db, latest| {
            let prior = read(db, key)?.ok_or(Refusal::UnknownPreview)?;
            ensure(latest == Some(key.revision), Refusal::RevisionConflict)?;
            verify_proposal(&prior, plan_digest)?;
            if !prior.confirmed() {
                append(
                    db,
                    key,
                    Phase::Confirmation,
                    &Confirmation {
                        version: Version,
                        plan_digest: plan_digest.clone(),
                        at,
                    },
                )?;
            }
            response(db, key, true)
        })
    }

    pub(crate) fn reserve(&mut self, intent: &Intent, deadline: Instant) -> Result<bool> {
        let key = intent.context.key();
        self.transact_until(
            &key.run_id,
            TransactionBehavior::Immediate,
            Some(deadline),
            |db, latest| {
                if let Some(prior) = read(db, &key)? {
                    ensure(prior.intent == *intent, Refusal::RevisionConflict)?;
                    return Ok(false);
                }
                ensure(
                    key.revision == latest.unwrap_or_default() + 1,
                    Refusal::RevisionConflict,
                )?;
                if let Some(revision) = latest {
                    let previous = read(
                        db,
                        &PreviewKey {
                            revision,
                            run_id: key.run_id.clone(),
                        },
                    )?
                    .ok_or(Refusal::RevisionConflict)?
                    .intent;
                    ensure(
                        previous.root_scope == intent.root_scope
                            && previous.repository_identity == intent.repository_identity
                            && previous.project == intent.project
                            && previous.branch == intent.branch
                            && previous.context.case.case_id == intent.context.case.case_id,
                        Refusal::RevisionConflict,
                    )?;
                }
                attempt_budget(
                    db,
                    &key.run_id,
                    intent.manifest.limits.max_attempts,
                    1,
                    false,
                )?;
                ensure(Instant::now() < deadline, Refusal::PlanningTimeout)?;
                append(db, &key, Phase::Intent, intent)?;
                read(db, &key)?;
                Ok(true)
            },
        )
    }

    pub(crate) fn finish(&mut self, key: &PreviewKey, outcome: &Outcome) -> Result<Response> {
        self.transact(&key.run_id, TransactionBehavior::Immediate, |db, _| {
            let prior = read(db, key)?.ok_or(Refusal::RevisionConflict)?;
            ensure(prior.outcome.is_none(), Refusal::RevisionConflict)?;
            append(db, key, Phase::Outcome, outcome)?;
            response(db, key, false)
        })
    }

    /// Reads the validated execution history, optionally checking authorization bindings.
    ///
    /// # Errors
    ///
    /// Returns a refusal on a stale or unconfirmed preview, incompatible records or contention.
    pub fn execution(
        &mut self,
        key: &PreviewKey,
        expected_plan: Option<&Digest>,
    ) -> Result<Vec<ExecutionEvent>> {
        ensure(key.valid(), Refusal::InvalidInput)?;
        self.transact(&key.run_id, TransactionBehavior::Deferred, |db, latest| {
            if let Some(expected) = expected_plan {
                check_execution_preview(db, key, latest, expected)?;
            }
            history(db, key)
        })
    }

    /// Appends a validated transition under an immediate write transaction.
    ///
    /// The callback selects the next event from validated history. It must not
    /// start external effects or block. Reserving an effect is a separate operation.
    ///
    /// # Errors
    ///
    /// Returns a refusal on invalid or incompatible transitions, unauthorized
    /// execution, exhausted budget or SQLite contention.
    pub fn change_execution(
        &mut self,
        key: &PreviewKey,
        expected_plan: Option<&Digest>,
        change: impl FnOnce(&[ExecutionEvent]) -> Result<Option<ExecutionEvent>>,
    ) -> Result<Vec<ExecutionEvent>> {
        ensure(key.valid(), Refusal::InvalidInput)?;
        self.transact(&key.run_id, TransactionBehavior::Immediate, |db, latest| {
            let mut events = history(db, key)?;
            if let Some(expected) = expected_plan {
                check_execution_preview(db, key, latest, expected)?;
            }
            let Some(next) = change(&events)? else {
                return Ok(events);
            };
            ensure(execution_ready(db)?, Refusal::ExecutionUnavailable)?;
            let plan = execution_plan(db, key)?;
            match &next {
                ExecutionEvent::Authorize { plan_digest, .. } => {
                    ensure(expected_plan == Some(plan_digest), Refusal::DigestMismatch)?;
                    let prior = db
                        .query_row(
                            "SELECT 1 FROM execution_events WHERE run=? LIMIT 1",
                            [key.run_id.as_str()],
                            |_| Ok(()),
                        )
                        .optional()
                        .map_err(sqlite_error)?;
                    ensure(prior.is_none(), Refusal::RevisionConflict)?;
                    attempt_budget(
                        db,
                        &key.run_id,
                        plan.limits.max_attempts,
                        plan.nodes.len(),
                        true,
                    )?;
                }
                ExecutionEvent::Reserve {
                    role: ExecutionRole::Author,
                    ..
                } => {
                    attempt_budget(db, &key.run_id, plan.limits.max_attempts, 1, false)?;
                }
                _ => {}
            }
            events.push(next);
            ensure(events.len() <= 512, Refusal::IncompatibleReplay)?;
            validate_history(&events, &plan)?;
            let body = canonical::encode(events.last().ok_or(Refusal::IncompatibleReplay)?)?;
            let hash = Digest::from_bytes(&body);
            db.execute(
                "INSERT INTO execution_events VALUES (?,?,?,?,?)",
                params![
                    key.run_id.as_str(),
                    i64::try_from(key.revision).map_err(|_| Refusal::InvalidInput)?,
                    u16::try_from(events.len()).map_err(|_| Refusal::IncompatibleReplay)?,
                    body,
                    hash.as_str()
                ],
            )
            .map_err(sqlite_error)?;
            Ok(events)
        })
    }

    /// Records a stop request once. An active owner confirms that work actually stopped.
    ///
    /// # Errors
    ///
    /// Returns a refusal if no execution is authorized, or if persistence fails.
    pub fn stop_execution(&mut self, key: &PreviewKey, at: u64) -> Result<ExecutionResult> {
        ensure(at <= MAX_SAFE, Refusal::InvalidInput)?;
        let events = self.change_execution(key, None, |history| {
            Ok((!history.is_empty()
                && !history.iter().any(|event| {
                    matches!(
                        event,
                        ExecutionEvent::Stop { .. } | ExecutionEvent::Finish { .. }
                    )
                }))
            .then_some(ExecutionEvent::Stop { at }))
        })?;
        execution_result(key, events)
    }

    fn transact<T>(
        &mut self,
        run: &PreviewId,
        treatment: TransactionBehavior,
        use_db: impl FnOnce(&Connection, Option<u64>) -> Result<T>,
    ) -> Result<T> {
        self.transact_until(run, treatment, None, use_db)
    }

    fn transact_until<T>(
        &mut self,
        run: &PreviewId,
        treatment: TransactionBehavior,
        deadline: Option<Instant>,
        use_db: impl FnOnce(&Connection, Option<u64>) -> Result<T>,
    ) -> Result<T> {
        let mut connection = self.db.lock().map_err(|_| Refusal::IncompatibleReplay)?;
        let remaining = deadline.map(|end| end.saturating_duration_since(Instant::now()));
        let normal = Duration::from_secs(3);
        if let Some(left) = remaining {
            ensure(left.as_millis() > 0, Refusal::PlanningTimeout)?;
            connection
                .busy_timeout(left.min(normal))
                .map_err(sqlite_error)?;
        }
        let result = (|| {
            let tx = connection
                .transaction_with_behavior(treatment)
                .map_err(|err| {
                    if remaining.is_some_and(|left| left <= normal)
                        && matches!(
                            err.sqlite_error_code(),
                            Some(rusqlite::ErrorCode::DatabaseBusy)
                        )
                    {
                        Refusal::PlanningTimeout
                    } else {
                        sqlite_error(err)
                    }
                })?;
            let (continuous, latest): (bool, Option<i64>) = tx.query_row(
            "SELECT count(*) = coalesce(max(sequence),0), max(revision) FROM preview_events WHERE run=?",
            [run.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).map_err(sqlite_error)?;
            ensure(continuous, Refusal::IncompatibleReplay)?;
            let result = use_db(&tx, latest.map(positive).transpose()?)?;
            ensure(
                deadline.is_none_or(|end| Instant::now() < end),
                Refusal::PlanningTimeout,
            )?;
            tx.commit().map_err(sqlite_error)?;
            Ok(result)
        })();
        if remaining.is_some() {
            connection.busy_timeout(normal).map_err(sqlite_error)?;
        }
        result
    }
}

fn verify_proposal(prior: &PreviewRecord, digest: &Digest) -> Result<()> {
    let candidate = prior
        .outcome
        .as_ref()
        .and_then(Outcome::plan_digest)
        .ok_or(Refusal::RevisionConflict)?;
    ensure(candidate == digest, Refusal::DigestMismatch)
}

fn application_id(db: &Connection) -> Result<u32> {
    db.pragma_query_value(None, "application_id", |row| row.get(0))
        .map_err(sqlite_error)
}

fn schema_version(db: &Connection) -> Result<u32> {
    db.pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(sqlite_error)
}

fn schemas(db: &Connection) -> Result<Vec<String>> {
    db.prepare("SELECT sql FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*'")
        .map_err(sqlite_error)?
        .query_map([], |row| row.get(0))
        .map_err(sqlite_error)?
        .collect::<rusqlite::Result<_>>()
        .map_err(sqlite_error)
}

fn matches_schema(actual: &[String], expected: &[&str]) -> bool {
    actual.len() == expected.len()
        && expected
            .iter()
            .all(|sql| actual.iter().any(|entry| entry == sql))
}

fn matches_execution_schema(actual: &[String]) -> bool {
    let expected = [PREVIEW_SCHEMA, EXECUTION_SCHEMA].concat();
    matches_schema(actual, &expected)
}

fn append<T: Serialize>(db: &Connection, key: &PreviewKey, phase: Phase, event: &T) -> Result<()> {
    let body = canonical::encode(event)?;
    db.execute(
        "INSERT INTO preview_events (run,revision,sequence,phase,body,hash)
         SELECT ?,?,coalesce(max(sequence),0)+1,?,?,? FROM preview_events WHERE run=?",
        params![
            key.run_id.as_str(),
            i64::try_from(key.revision).map_err(|_| Refusal::InvalidInput)?,
            phase.as_str(),
            body,
            Digest::from_bytes(&body).as_str(),
            key.run_id.as_str()
        ],
    )
    .map_err(sqlite_error)?;
    Ok(())
}

fn read(db: &Connection, key: &PreviewKey) -> Result<Option<PreviewRecord>> {
    let mut query = db.prepare(
        "SELECT sequence,phase,body,hash FROM preview_events WHERE run=? AND revision=? ORDER BY sequence",
    ).map_err(sqlite_error)?;
    let mut rows = query
        .query(params![
            key.run_id.as_str(),
            i64::try_from(key.revision).map_err(|_| Refusal::InvalidInput)?
        ])
        .map_err(sqlite_error)?;
    let Some(first) = rows.next().map_err(sqlite_error)? else {
        return Ok(None);
    };
    let (intent, seq): (Intent, _) = decode_event(first, Phase::Intent)?;
    validate_intent(key, &intent)?;

    let mut receipts = Vec::with_capacity(3);
    let mut receipt = |sequence, phase| {
        receipts.push(Receipt {
            run_id: key.run_id.clone(),
            revision: key.revision,
            version: Version,
            context_digest: intent.context_digest.clone(),
            sequence,
            phase,
        });
    };
    receipt(seq, Phase::Intent);

    let outcome = if let Some(second) = rows.next().map_err(sqlite_error)? {
        let (outcome, seq): (Outcome, _) = decode_event(second, Phase::Outcome)?;
        if let Outcome::Proposal {
            plan,
            plan_digest,
            order,
        } = &outcome
        {
            let actual_order =
                plan_order(plan, &intent.context).map_err(|_| Refusal::IncompatibleReplay)?;
            ensure(
                actual_order == *order
                    && Digest::from_bytes(canonical::encode(plan)?) == *plan_digest,
                Refusal::IncompatibleReplay,
            )?;
        }
        receipt(seq, Phase::Outcome);
        Some(outcome)
    } else {
        None
    };

    let confirmation = if let Some(third) = rows.next().map_err(sqlite_error)? {
        let (confirmation, seq): (Confirmation, _) = decode_event(third, Phase::Confirmation)?;
        ensure(
            confirmation.at <= MAX_SAFE
                && outcome.as_ref().and_then(Outcome::plan_digest)
                    == Some(&confirmation.plan_digest),
            Refusal::IncompatibleReplay,
        )?;
        receipt(seq, Phase::Confirmation);
        Some(confirmation)
    } else {
        None
    };
    ensure(
        rows.next().map_err(sqlite_error)?.is_none(),
        Refusal::IncompatibleReplay,
    )?;
    Ok(Some(PreviewRecord {
        intent,
        outcome,
        receipts,
        confirmation,
    }))
}

fn decode_event<T: serde::de::DeserializeOwned + Serialize>(
    row: &rusqlite::Row<'_>,
    phase: Phase,
) -> Result<(T, u64)> {
    let sequence = positive(row.get(0).map_err(sqlite_error)?)?;
    let stored_phase: String = row.get(1).map_err(sqlite_error)?;
    let body: String = row.get(2).map_err(sqlite_error)?;
    let hash: String = row.get(3).map_err(sqlite_error)?;
    ensure(
        (1..=MAX_SAFE).contains(&sequence)
            && stored_phase == phase.as_str()
            && Digest::from_bytes(&body).as_str() == hash,
        Refusal::IncompatibleReplay,
    )?;
    let parsed = canonical::decode(body.as_bytes()).map_err(|_| Refusal::IncompatibleReplay)?;
    ensure(
        canonical::encode(&parsed)? == body,
        Refusal::IncompatibleReplay,
    )?;
    Ok((parsed, sequence))
}

fn validate_intent(key: &PreviewKey, intent: &Intent) -> Result<()> {
    let context = &intent.context;
    let manifest = &intent.manifest;
    ensure(
        context.valid()
            && manifest.valid()
            && context.key() == *key
            && Digest::from_bytes(canonical::encode(context)?) == intent.context_digest
            && policy_digest(manifest, &context.provenance)? == context.policy_digest
            && context.case.case_id == manifest.case_id
            && context.case.environment_digest == manifest.environment_digest
            && context.limits == manifest.limits
            && context
                .files
                .iter()
                .map(|file| (&file.path, file.writable))
                .eq(manifest
                    .files
                    .iter()
                    .map(|file| (&file.path, file.writable)))
            && context
                .checks
                .iter()
                .map(|check| (&check.id, check.timeout_ms))
                .eq(manifest
                    .checks
                    .iter()
                    .map(|check| (&check.id, check.timeout_ms))),
        Refusal::IncompatibleReplay,
    )
}

fn response(db: &Connection, key: &PreviewKey, confirmation: bool) -> Result<Response> {
    let PreviewRecord {
        outcome,
        receipts,
        confirmation: acknowledged,
        ..
    } = read(db, key)?.ok_or(Refusal::UnknownPreview)?;
    let receipt = |index: usize| {
        receipts
            .get(index)
            .cloned()
            .ok_or(Refusal::IncompatibleReplay)
    };
    if confirmation && let Some(data) = acknowledged {
        return Ok(Response::Result(ResultResponse::PreviewConfirmed {
            plan_digest: data.plan_digest,
            confirmed_at: data.at,
            receipt: receipt(2)?,
        }));
    }
    Ok(match outcome {
        Some(Outcome::Proposal {
            plan,
            plan_digest,
            order,
        }) => Response::Proposal {
            plan,
            plan_digest,
            order,
            receipt: receipt(1)?,
        },
        Some(Outcome::Question { question }) => Response::Question {
            question,
            status: NeedsInput::Value,
            receipt: receipt(1)?,
        },
        Some(Outcome::Refusal { reason }) => Response::Refusal {
            reason,
            receipt: Some(receipt(1)?),
        },
        None => Response::Refusal {
            reason: Refusal::PlanningPending,
            receipt: Some(receipt(0)?),
        },
    })
}

fn attempt_budget(
    db: &Connection,
    run_id: &PreviewId,
    mut limit: usize,
    additional: usize,
    mut reserve_review: bool,
) -> Result<()> {
    let revisions = db
        .prepare("SELECT revision FROM preview_events WHERE run=? AND phase='intent' LIMIT 10")
        .map_err(sqlite_error)?
        .query_map([run_id.as_str()], |row| row.get::<_, i64>(0))
        .map_err(sqlite_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sqlite_error)?;
    ensure(revisions.len() + additional <= limit, Refusal::Budget)?;
    for revision in &revisions {
        let prior = read(
            db,
            &PreviewKey {
                run_id: run_id.clone(),
                revision: positive(*revision)?,
            },
        )?
        .ok_or(Refusal::IncompatibleReplay)?;
        limit = limit.min(prior.intent.manifest.limits.max_attempts);
    }
    let mut authors = 0;
    if execution_ready(db)? {
        let revisions = db
            .prepare("SELECT revision FROM execution_events WHERE run=? AND sequence=1 LIMIT 2")
            .map_err(sqlite_error)?
            .query_map([run_id.as_str()], |row| row.get::<_, i64>(0))
            .map_err(sqlite_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sqlite_error)?;
        ensure(revisions.len() <= 1, Refusal::IncompatibleReplay)?;
        if let Some(revision) = revisions.first() {
            let key = PreviewKey {
                run_id: run_id.clone(),
                revision: positive(*revision)?,
            };
            limit = limit.min(execution_plan(db, &key)?.limits.max_attempts);
            authors = history(db, &key)?
                .iter()
                .filter(|event| {
                    matches!(
                        event,
                        ExecutionEvent::Reserve {
                            role: ExecutionRole::Author,
                            ..
                        }
                    )
                })
                .count();
            reserve_review = true;
        }
    }
    ensure(
        revisions.len() + authors + additional + usize::from(reserve_review) <= limit,
        Refusal::Budget,
    )
}

fn execution_ready(db: &Connection) -> Result<bool> {
    let present = db
        .prepare("SELECT sql FROM sqlite_schema WHERE name GLOB 'execution_*'")
        .map_err(sqlite_error)?
        .query_map([], |row| row.get(0))
        .map_err(sqlite_error)?
        .collect::<rusqlite::Result<Vec<String>>>()
        .map_err(sqlite_error)?;
    if present.is_empty() {
        return Ok(false);
    }
    ensure(
        matches_schema(&present, EXECUTION_SCHEMA),
        Refusal::IncompatibleReplay,
    )?;
    Ok(true)
}

fn execution_plan(db: &Connection, key: &PreviewKey) -> Result<Box<crate::Plan>> {
    match read(db, key)?.and_then(|record| record.outcome) {
        Some(Outcome::Proposal { plan, .. }) => Ok(plan),
        _ => Err(Refusal::IncompatibleReplay),
    }
}

fn check_execution_preview(
    db: &Connection,
    key: &PreviewKey,
    latest: Option<u64>,
    expected: &Digest,
) -> Result<()> {
    let prior = read(db, key)?.ok_or(Refusal::UnknownPreview)?;
    ensure(latest == Some(key.revision), Refusal::RevisionConflict)?;
    verify_proposal(&prior, expected)?;
    ensure(prior.confirmed(), Refusal::PreviewUnconfirmed)
}

fn history(db: &Connection, key: &PreviewKey) -> Result<Vec<ExecutionEvent>> {
    if !execution_ready(db)? {
        return Ok(Vec::new());
    }
    let mut query = db.prepare(
        "SELECT sequence,body,hash FROM execution_events WHERE run=? AND revision=? ORDER BY sequence",
    ).map_err(sqlite_error)?;
    let mut rows = query
        .query(params![
            key.run_id.as_str(),
            i64::try_from(key.revision).map_err(|_| Refusal::InvalidInput)?,
        ])
        .map_err(sqlite_error)?;
    let mut history = Vec::new();
    while let Some(row) = rows.next().map_err(sqlite_error)? {
        let sequence: u16 = row.get(0).map_err(sqlite_error)?;
        let body: String = row.get(1).map_err(sqlite_error)?;
        let hash: String = row.get(2).map_err(sqlite_error)?;
        ensure(
            usize::from(sequence) == history.len() + 1
                && sequence <= 512
                && Digest::from_bytes(&body).as_str() == hash,
            Refusal::IncompatibleReplay,
        )?;
        let event = canonical::decode(body.as_bytes()).map_err(|_| Refusal::IncompatibleReplay)?;
        ensure(
            canonical::encode(&event)? == body,
            Refusal::IncompatibleReplay,
        )?;
        history.push(event);
    }
    if !history.is_empty() {
        let plan = execution_plan(db, key)?;
        validate_history(&history, &plan)?;
    }
    Ok(history)
}

fn positive(value: i64) -> Result<u64> {
    let value = u64::try_from(value).map_err(|_| Refusal::IncompatibleReplay)?;
    ensure((1..=MAX_SAFE).contains(&value), Refusal::IncompatibleReplay)?;
    Ok(value)
}

fn sqlite_error(error: rusqlite::Error) -> Refusal {
    if let rusqlite::Error::SqliteFailure(code, _) = &error
        && code.extended_code.get() & 0xff == 5
    {
        return Refusal::JournalBusy;
    }
    Refusal::IncompatibleReplay
}
