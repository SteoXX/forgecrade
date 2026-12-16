use std::path::Path;

use forgecrade_domain::{
    AttemptId, Digest, IntakeStatus, ProjectView, RepairReason, RunId, Sha, SuggestionOutput,
    WorkTask, WorkVerdict, WorkflowStatus, parse_suggestion, work_ref,
};
use forgecrade_git::{
    ArchiveHistory, ArchivedRef, HeldCommit, RefEvidence, Repository, read_archive_ref,
};
use forgecrade_invoice::{Module, Plan, PlanEvent, Status, replay};
use forgecrade_persistence::{Store, TaskState, TaskTransition};
use forgecrade_t3::{TurnBinding, TurnIntent, TurnReceipt};
use serde::{Deserialize, Serialize};

use crate::minutes::{Minutes, NativeMinutes, read_minutes, read_native};
use crate::{ArchiveError, Result, read_json};

#[path = "partial.rs"]
mod partial;

const INVOICE_REF: &str = "refs/forgecrade/private/invoice";
const PILOT_BASE: &str = "c9b654a8df01c7da6187ff3d49b3f9a807c4833f";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ArchiveRecords {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minutes: Option<Minutes>,
    #[serde(
        default,
        rename = "nativeMinutes",
        skip_serializing_if = "Option::is_none"
    )]
    pub native_minutes: Option<NativeMinutes>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposals: Vec<forgecrade_domain::TurnEvidence>,
    #[serde(
        default,
        rename = "partialInvoice",
        skip_serializing_if = "Vec::is_empty"
    )]
    partial_invoice: Vec<partial::Role>,
    pub held: Vec<Held>,
    pub receipts: Vec<Receipt>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Held {
    run: RunId,
    attempt: AttemptId,
    commit: Sha,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Receipt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation: Option<Box<forgecrade_t3::RoleAttestation>>,
    pub intent: TurnIntent,
    pub receipt: TurnReceipt,
}

pub(crate) struct Inventory {
    pub projects: Vec<(Digest, ProjectView)>,
    observations: std::collections::BTreeMap<
        (forgecrade_domain::ProjectId, AttemptId),
        forgecrade_domain::ProjectAction,
    >,
    task: TaskState,
    invoice: Option<Plan>,
    invoice_events: Vec<PlanEvent>,
}

impl Inventory {
    pub(crate) fn load(main: &mut Store, invoice: Option<&mut Store>) -> Result<Self> {
        let mut observations = std::collections::BTreeMap::new();
        let mut projects = main
            .projects()?
            .into_iter()
            .map(|entry| {
                let root = entry
                    .root
                    .ok_or(ArchiveError::Invalid("missing project root"))?;
                for event in main.project_events(root, entry.id)? {
                    if let forgecrade_domain::ProjectAction::Suggested { observation, .. } =
                        &event.data
                        && matches!(
                            observation.result,
                            forgecrade_domain::SuggestionResult::Proposal(_)
                        )
                        && observations
                            .insert((entry.id, observation.id), event.data)
                            .is_some()
                    {
                        return Err(ArchiveError::Invalid("duplicate proposal"));
                    }
                }
                Ok((root, main.read_project(root, entry.id)?))
            })
            .collect::<Result<Vec<_>>>()?;
        projects.sort_by_key(|(_, project)| project.id);
        let task = main.task_state()?;
        let primary = main.invoice_events::<PlanEvent>()?;
        let dedicated = invoice
            .map(|db| db.invoice_events::<PlanEvent>())
            .transpose()?
            .unwrap_or_default();
        if !primary.is_empty() && !dedicated.is_empty() {
            return Err(ArchiveError::Invalid(
                "Invoice has two authoritative journals",
            ));
        }
        let events = if primary.is_empty() {
            &dedicated
        } else {
            &primary
        };
        let invoice = if events.is_empty() {
            None
        } else {
            Some(replay(events).map_err(|_| ArchiveError::Invalid("Invoice journal replay"))?)
        };
        Ok(Self {
            projects,
            observations,
            task,
            invoice,
            invoice_events: if primary.is_empty() {
                dedicated
            } else {
                primary
            },
        })
    }
}

pub(crate) struct History {
    pub area: String,
    pub git: ArchiveHistory,
}

impl History {
    pub(crate) fn new(area: String, base: String) -> Result<Self> {
        let branch = if area.starts_with("workflows/") && base == PILOT_BASE {
            "pilot-base"
        } else {
            "main"
        };
        Ok(Self {
            area,
            git: ArchiveHistory::new(base, branch.into())?,
        })
    }

    pub(crate) fn tip(&mut self, edge: impl ToString) {
        self.git.tips.insert(edge.to_string());
    }

    pub(crate) fn reference(&mut self, name: String, sha: impl ToString, evidence: RefEvidence) {
        self.git.refs.insert(
            name,
            ArchivedRef {
                commit: sha.to_string(),
                evidence,
            },
        );
    }
}

pub(crate) struct Histories {
    pub repositories: Vec<History>,
    pub unresolved: usize,
}

pub(crate) struct Evidence<'a> {
    records: &'a mut ArchiveRecords,
    source: Option<&'a Path>,
    next_receipt: usize,
    held: usize,
}

impl Evidence<'_> {
    pub(crate) fn veto_available(&self, history: &History, key: &str) -> bool {
        if let Some(root) = self.source {
            let base = root.join(&history.area).join("t3-receipts");
            let intent = crate::present(&base.join(format!("{key}.intent")));
            let receipt = crate::present(&base.join(format!("{key}.receipt")));
            matches!((intent, receipt), (Ok(true), Ok(true)))
        } else {
            self.records
                .receipts
                .get(self.next_receipt)
                .is_some_and(|entry| entry.intent.key() == key)
        }
    }

    pub(crate) fn turn(
        &mut self,
        history: &mut History,
        key: &str,
        expected: &impl Serialize,
        version: Option<u8>,
        output_ok: impl FnOnce(&str) -> bool,
    ) -> Result<String> {
        self.checked_turn(history, key, expected, version, true, output_ok)
    }

    fn checked_turn(
        &mut self,
        history: &mut History,
        key: &str,
        expected: &impl Serialize,
        version: Option<u8>,
        persistent_branch: bool,
        output_ok: impl FnOnce(&str) -> bool,
    ) -> Result<String> {
        if let Some(root) = self.source
            && self.records.receipts.len() == self.next_receipt
        {
            let base = root.join(&history.area).join("t3-receipts");
            let intent = read_json(&base.join(format!("{key}.intent")), 4_096)?;
            let receipt = read_json(&base.join(format!("{key}.receipt")), 4_096)?;
            let path = base.join(format!("{key}.attestation"));
            let attestation = crate::present(&path)?
                .then(|| read_json(&path, 4096))
                .transpose()?;
            self.records.receipts.push(Receipt {
                intent,
                receipt,
                attestation,
            });
        }
        let proof = self
            .records
            .receipts
            .get(self.next_receipt)
            .ok_or(ArchiveError::Invalid("missing recorded provider receipt"))?;
        if let Some(record) = &proof.attestation {
            record
                .verify(&proof.intent, &proof.receipt)
                .map_err(|_| ArchiveError::Invalid("scoped role receipt"))?;
        }
        let expected = serde_json::from_slice::<TurnBinding>(&serde_json::to_vec(expected)?)?;
        let scoped = proof
            .intent
            .branch()
            .starts_with(&format!("factory/{}/", proof.intent.run()));
        let output = proof.receipt.output();
        if proof.intent.key() != key
            || proof.intent.sha() != expected.input_sha()
            || scoped != (version == Some(2))
            || proof.receipt.turn() != &expected
            || output.encode_utf16().count() > 64
            || !valid_binding(&expected)
            || !output_ok(output)
        {
            return Err(ArchiveError::Invalid("provider receipt mismatch"));
        }
        // The three confined roles run in disposable repositories. Their SHA,
        // checkout name, receipt and durable attempt refs remain independently checked.
        if persistent_branch {
            history.reference(
                format!("refs/heads/{}", proof.intent.branch()),
                proof.intent.sha(),
                RefEvidence::Exact,
            );
        }
        history.tip(proof.intent.sha());
        self.next_receipt += 1;
        Ok(output.to_owned())
    }

    // A turn may be durable before its WorkOutcome. Bind it to the original
    // slot without synthesizing success, a gate, or a dispatch capability.
    fn partial_text(
        &mut self,
        history: &mut History,
        flow: &forgecrade_domain::Workflow,
        slot: &forgecrade_domain::AttemptRecord,
        held: Option<Sha>,
    ) -> Result<()> {
        let expected = match slot.task {
            WorkTask::Qa => None,
            WorkTask::Examples => Some("examples"),
            WorkTask::Review => Some("audit"),
            _ => Some("module"),
        };
        let mut found = false;
        for role in ["module", "examples", "audit"] {
            let key = format!("{}-{role}", slot.id);
            let pending = if let Some(root) = self.source
                && expected == Some(role)
            {
                let request = forgecrade_t3::RoleRequest::text(flow, slot)
                    .map_err(|_| ArchiveError::Invalid("partial Text contract"))?;
                forgecrade_t3::RoleProof::pending_text(&root.join(&history.area), &request)
                    .map_err(|_| ArchiveError::Invalid("pending Text evidence"))?
            } else {
                None
            };
            let turn = if let Some(proof) = pending {
                let turn = proof.receipt.turn().clone();
                self.records.receipts.push(Receipt {
                    intent: proof.intent,
                    receipt: proof.receipt,
                    attestation: proof.attestation,
                });
                turn
            } else if let Some(root) = self.source {
                let base = root.join(&history.area).join("t3-receipts");
                let path = base.join(format!("{key}.receipt"));
                if !crate::present(&path)? {
                    if crate::present(&base.join(format!("{key}.intent")))?
                        || crate::present(&base.join(format!("{key}.attestation")))?
                    {
                        return Err(ArchiveError::Invalid("incomplete Text evidence"));
                    }
                    continue;
                }
                read_json::<TurnReceipt>(&path, 4096)?.turn().clone()
            } else if let Some(record) = self
                .records
                .receipts
                .get(self.next_receipt)
                .filter(|r| r.intent.key() == key)
            {
                record.receipt.turn().clone()
            } else {
                continue;
            };
            if expected != Some(role)
                || turn.started_at() < slot.started_at
                || turn.input_sha() != slot.input.as_str()
            {
                return Err(ArchiveError::Invalid("partial Text identity"));
            }
            self.checked_turn(history, &key, &turn, Some(2), false, |text| {
                if role == "audit" {
                    verdict(text, slot.input).is_some()
                } else {
                    text == "DONE"
                }
            })?;
            let proof = self.records.receipts[self.next_receipt - 1]
                .attestation
                .as_ref()
                .ok_or(ArchiveError::Invalid("missing partial Text attestation"))?;
            let request = forgecrade_t3::RoleRequest::text(flow, slot)
                .map_err(|_| ArchiveError::Invalid("partial Text contract"))?;
            if proof.request() != &request {
                return Err(ArchiveError::Invalid("partial Text scope"));
            }
            if let Some(commit) = held {
                let [digest] = proof.changes() else {
                    return Err(ArchiveError::Invalid("partial Text digest"));
                };
                let name = if role == "module" {
                    "index.mjs"
                } else {
                    "index.test.mjs"
                };
                history
                    .git
                    .outputs
                    .insert((commit.to_string(), name.to_owned()), digest.to_string());
            }
            found = true;
        }
        if held.is_some() && !found {
            return Err(ArchiveError::Invalid("missing Text writer receipt"));
        }
        Ok(())
    }

    fn unfinished(
        &mut self,
        history: &History,
        run: RunId,
        attempt: AttemptId,
    ) -> Result<Option<Sha>> {
        let found = if let Some(root) = self.source {
            let repo = Repository::inspect(&root.join(&history.area).join("repo"))?;
            read_archive_ref(&repo, &format!("refs/forgecrade/attempts/{attempt}"))?
                .map(|sha| {
                    sha.parse()
                        .map_err(|_| ArchiveError::Invalid("held commit revision"))
                })
                .transpose()?
        } else {
            self.records
                .held
                .iter()
                .find(|entry| entry.run == run && entry.attempt == attempt)
                .map(|entry| entry.commit)
        };
        if let Some(commit) = found {
            if self.source.is_some() {
                self.records.held.push(Held {
                    run,
                    attempt,
                    commit,
                });
            }
            self.held += 1;
        }
        Ok(found)
    }
}

pub(crate) fn records_for_capture(root: &Path) -> Result<ArchiveRecords> {
    let native_minutes = read_native(root)?;
    let minutes = if native_minutes.is_none() {
        read_minutes(root)?
    } else {
        None
    };
    Ok(ArchiveRecords {
        minutes,
        native_minutes,
        proposals: Vec::new(),
        partial_invoice: Vec::new(),
        held: Vec::new(),
        receipts: Vec::new(),
    })
}

pub(crate) fn derive(
    inventory: &Inventory,
    records: &mut ArchiveRecords,
    source: Option<&Path>,
) -> Result<Histories> {
    if records.held.len() > 128 || records.receipts.len() > 512 {
        return Err(ArchiveError::Invalid("receipt count exceeds limit"));
    }
    let minutes = records.minutes.clone();
    let native_minutes = records.native_minutes.clone();
    if minutes.is_some() && native_minutes.is_some() {
        return Err(ArchiveError::Invalid(
            "Minutes has two authoritative journals",
        ));
    }
    let mut evidence = Evidence {
        records,
        source,
        next_receipt: 0,
        held: 0,
    };
    let mut repositories = Vec::new();
    let mut unresolved = 0;
    if let Some(TaskTransition::Registered { base_sha, .. }) =
        inventory.task.events.first().map(|event| &event.transition)
    {
        let mut history = History::new("toy".into(), base_sha.to_string())?;
        if inventory
            .task
            .events
            .iter()
            .any(|entry| matches!(entry.transition, TaskTransition::Testing { .. }))
        {
            history.reference(
                "refs/heads/factory/m2/task".into(),
                base_sha,
                RefEvidence::Exact,
            );
        }
        if inventory.task.events.last().is_some_and(|event| {
            matches!(
                event.transition,
                TaskTransition::Dispatched
                    | TaskTransition::Testing { .. }
                    | TaskTransition::Paused
                    | TaskTransition::Queued
            )
        }) {
            unresolved += 1;
        }
        repositories.push(history);
    }
    if let Some(plan) = &inventory.invoice {
        let mut history = History::new("invoice".into(), plan.seed.base_sha.to_string())?;
        let first = evidence.next_receipt;
        let partial =
            partial::derive(&mut evidence, &mut history, plan, &inventory.invoice_events)?;
        if let Some(root) = evidence.source
            && plan.seed.runtime.is_some()
        {
            ensure_invoice_inventory(&root.join("invoice"), plan, &partial)?;
        }
        for review in &plan.reviews {
            history.tip(review.sha);
            for parent in &review.parents {
                history.tip(parent);
            }
            if let Some(turn) = &review.turn {
                let key = format!(
                    "{}-{}-{}",
                    plan.seed.run,
                    module_name(review.task),
                    review.attempt
                );
                evidence.turn(
                    &mut history,
                    &key,
                    turn,
                    plan.seed.dispatch_version,
                    |output| {
                        (1..=3).contains(&output.len())
                            && output.bytes().all(|b| b.is_ascii_digit())
                    },
                )?;
            }
        }
        if let Some(candidate) = &plan.candidate {
            let text = format!(
                "{} {}",
                if candidate.pass { "APPROVE" } else { "REJECT" },
                candidate.sha
            );
            evidence.turn(
                &mut history,
                &format!("{}-review", plan.seed.run),
                &candidate.turn,
                plan.seed.dispatch_version,
                |output| output == text,
            )?;
        }
        for item in &evidence.records.receipts[first..evidence.next_receipt] {
            if let Some(record) = &item.attestation {
                forgecrade_invoice::verify_role(&inventory.invoice_events, record.request())
                    .map_err(|_| ArchiveError::Invalid("Invoice authorization"))?;
            }
        }
        if let Some(candidate) = plan.gate.as_ref().and_then(|gate| gate.candidate_sha) {
            history.tip(candidate);
        }
        if let Some(commit) = plan.integrated_sha {
            history.reference(INVOICE_REF.into(), commit, RefEvidence::Exact);
        }
        if !partial.is_empty()
            || plan.paused
            || matches!(
                plan.status,
                Status::Reserved | Status::Running | Status::Approved | Status::Cancelling
            )
        {
            unresolved += 1;
        }
        repositories.push(history);
    }
    if let Some(minutes) = minutes {
        let (history, issues) = minutes.history(&mut evidence)?;
        unresolved += issues;
        repositories.push(history);
    }

    if let Some(minutes) = native_minutes {
        let (history, issues) = minutes.history()?;
        unresolved += issues;
        repositories.push(history);
    }

    let mut proposals = 0;
    for (root_digest, project) in &inventory.projects {
        for run in &project.runs {
            let planning = run.planning.as_ref();
            if matches!(run.status, IntakeStatus::Checking | IntakeStatus::Planning)
                || planning.is_some_and(|p| p.issue.is_some())
            {
                unresolved += 1;
            }
            if let Some((planning, turn)) = planning.and_then(|p| p.turn().map(|t| (p, t))) {
                if let Some(root) = source {
                    let claim = root.join(format!("t3-claim-{}.json", planning.id));
                    let receipt = root.join(format!("t3-proposal-{}.json", planning.id));
                    if crate::present(&claim)? || crate::present(&receipt)? {
                        evidence.records.proposals.push(
                            forgecrade_domain::TurnEvidence::Proposal {
                                claim: read_json(&claim, 16384)
                                    .map_err(|_| ArchiveError::Invalid("dispatch claim"))?,
                                receipt: read_json(&receipt, 16384)
                                    .map_err(|_| ArchiveError::Invalid("dispatch receipt"))?,
                            },
                        );
                    }
                }
                if evidence
                    .records
                    .proposals
                    .get(proposals)
                    .is_some_and(|proof| {
                        let forgecrade_domain::TurnEvidence::Proposal { receipt, .. } = proof;
                        inventory.observations.get(&(project.id, planning.id))
                            == Some(receipt.as_ref())
                            && proof.matches_run(*root_digest, project.id, run)
                    })
                {
                    proposals += 1;
                } else if source.is_some() && evidence.records.proposals.len() > proposals {
                    return Err(ArchiveError::Invalid("dispatch evidence"));
                } else {
                    let mut history = History::new(
                        format!("workflows/suggest-{}", planning.id),
                        run.sha().to_string(),
                    )?;
                    let output = evidence.turn(
                        &mut history,
                        &format!("{}-suggest", planning.id),
                        turn,
                        Some(2),
                        |text| text.starts_with('{'),
                    )?;
                    let parsed = parse_suggestion(&output)
                        .map_err(|_| ArchiveError::Invalid("planner reply"))?;
                    if !matches!(
                        parsed,
                        SuggestionOutput::Suggestion(proposal)
                            if run.selection.as_ref().is_some_and(|selection| selection.operations == proposal.ops)
                    ) {
                        return Err(ArchiveError::Invalid(
                            "planner receipt did not authorize the selection",
                        ));
                    }
                    repositories.push(history);
                }
            }
            let Some(work) = &run.workflow else { continue };
            if matches!(
                work.status(),
                WorkflowStatus::Paused | WorkflowStatus::Running | WorkflowStatus::Approved
            ) {
                unresolved += 1;
            }
            if work.attempts.is_empty() {
                continue;
            }
            let mut history = History::new(format!("workflows/{}", run.id), run.sha().to_string())?;
            for attempt in &work.attempts {
                history.tip(attempt.input);
                for parent in &attempt.parents {
                    history.tip(parent);
                }
                let reference = format!("refs/forgecrade/attempts/{}", attempt.id);
                let Some(outcome) = &attempt.outcome else {
                    let held = evidence.unfinished(&history, run.id, attempt.id)?;
                    if work.mode == forgecrade_domain::WorkMode::Offline {
                        evidence.partial_text(&mut history, work, attempt, held)?;
                    }
                    if let Some(commit) = held {
                        if matches!(attempt.task, WorkTask::Qa | WorkTask::Review) {
                            return Err(ArchiveError::Invalid(
                                "read-only attempt has a writer commit",
                            ));
                        }
                        history.reference(reference, commit, RefEvidence::Exact);
                        history.git.held.push(HeldCommit {
                            commit: commit.to_string(),
                            parent: attempt.input.to_string(),
                            subject: format!(
                                "{} {} {}",
                                task_name(attempt.task),
                                attempt.number,
                                attempt.id
                            ),
                        });
                    }
                    continue;
                };
                history.tip(outcome.commit);
                if outcome.verdict == WorkVerdict::Written {
                    history.reference(reference, outcome.commit, RefEvidence::Exact);
                }
                if let Some(turn) = &outcome.turn {
                    let role = match attempt.task {
                        WorkTask::Examples => "examples",
                        WorkTask::Review => "audit",
                        _ => "module",
                    };
                    evidence.checked_turn(
                        &mut history,
                        &format!("{}-{role}", attempt.id),
                        turn,
                        Some(2),
                        work.mode != forgecrade_domain::WorkMode::Offline,
                        |text| {
                            if role == "audit" {
                                match verdict(text, attempt.input) {
                                    Some((true, None)) => outcome.verdict == WorkVerdict::Approved,
                                    Some((false, reason)) => {
                                        outcome.verdict == WorkVerdict::Rejected
                                            && outcome.reason
                                                == Some(reason.unwrap_or(RepairReason::Other))
                                    }
                                    _ => false,
                                }
                            } else {
                                text == "DONE"
                            }
                        },
                    )?;
                    if work.mode == forgecrade_domain::WorkMode::Offline {
                        let record = &evidence.records.receipts[evidence.next_receipt - 1];
                        // Only the historical T3 branch above accepts untyped receipts.
                        {
                            let proof = record
                                .attestation
                                .as_ref()
                                .ok_or(ArchiveError::Invalid("missing Text role attestation"))?;
                            let request = forgecrade_t3::RoleRequest::text(work, attempt)
                                .map_err(|_| ArchiveError::Invalid("Text role request"))?;
                            if proof.request() != &request {
                                return Err(ArchiveError::Invalid("Text scope mismatch"));
                            }
                            if role != "audit" {
                                let [digest] = proof.changes() else {
                                    return Err(ArchiveError::Invalid(
                                        "missing Text output digest",
                                    ));
                                };
                                let name = if role == "module" {
                                    "index.mjs"
                                } else {
                                    "index.test.mjs"
                                };
                                history.git.outputs.insert(
                                    (outcome.commit.to_string(), name.to_owned()),
                                    digest.to_string(),
                                );
                            }
                        }
                    }
                }
            }
            if let Some(gate) = work.gate() {
                history.tip(gate.candidate);
                if work.status() == WorkflowStatus::Delivered {
                    history.reference(work_ref(run.id), gate.candidate, RefEvidence::Historical);
                }
            }
            repositories.push(history);
        }
    }
    if (inventory.invoice.is_none() && !evidence.records.partial_invoice.is_empty())
        || proposals != evidence.records.proposals.len()
        || evidence.records.receipts.len() != evidence.next_receipt
        || evidence.records.held.len() != evidence.held
        || evidence.records.held.len() > 128
        || evidence.records.receipts.len() > 512
        || repositories.len() > 64
    {
        return Err(ArchiveError::Invalid(
            "archive contains unexpected evidence",
        ));
    }
    Ok(Histories {
        repositories,
        unresolved,
    })
}

pub(crate) use forgecrade_domain::review_verdict as verdict;

// Every file must belong to a journal turn or a validated inert partial role.
fn ensure_invoice_inventory(area: &Path, plan: &Plan, partial: &[String]) -> Result<()> {
    let mut roles = partial
        .iter()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    for review in &plan.reviews {
        if review.turn.is_some() {
            roles.insert(format!("{}-{}", module_name(review.task), review.attempt));
        }
    }
    if plan.candidate.is_some() {
        roles.insert("review".into());
    }
    let receipts = area.join("t3-receipts");
    for dir in [area, receipts.as_path()] {
        if !crate::present(dir)? {
            continue;
        }
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default();
            if !(if dir == area {
                matches!(ext, "verified" | "claim")
            } else {
                matches!(ext, "intent" | "invoice" | "receipt" | "attestation")
            }) {
                continue;
            }
            let key = path
                .file_stem()
                .and_then(|n| n.to_str())
                .ok_or(ArchiveError::Invalid("Invoice evidence name"))?;
            let role = if dir == area {
                key
            } else {
                key.strip_prefix(&format!("{}-", plan.seed.run))
                    .ok_or(ArchiveError::Invalid("Invoice evidence run"))?
            };
            if !roles.contains(role) {
                return Err(ArchiveError::Invalid("unaggregated Invoice evidence"));
            }
            if ext == "invoice"
                && !partial.iter().any(|r| r == role)
                && !crate::present(&path.with_extension("attestation"))?
            {
                return Err(ArchiveError::Invalid("missing Invoice attestation"));
            }
        }
    }
    Ok(())
}

fn module_name(module: Module) -> &'static str {
    match module {
        Module::Net => "net",
        Module::Tax => "tax",
        Module::Total => "total",
        Module::Summary => "summary",
    }
}

fn task_name(task: WorkTask) -> &'static str {
    match task {
        WorkTask::Trim => "trim",
        WorkTask::Spaces => "spaces",
        WorkTask::Upper => "upper",
        WorkTask::Lower => "lower",
        WorkTask::Examples => "examples",
        WorkTask::Qa => "qa",
        WorkTask::Review => "review",
    }
}

fn valid_binding(turn: &TurnBinding) -> bool {
    [turn.project_id(), turn.thread_id(), turn.run_id()]
        .into_iter()
        .all(|id| {
            (1..=100).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'%' | b'-'))
        })
        && (1..=160).contains(&turn.worktree().len())
        && turn
            .worktree()
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && turn.started_at() <= turn.completed_at()
        && turn.completed_at() <= 8_640_000_000_000_000
}

#[test]
fn archived_auditor_veto_retains_every_typed_reason_on_restore() {
    use forgecrade_t3::DispatchVersion;
    let base = "a".repeat(40);
    let sha: Sha = base.parse().unwrap();
    let key = format!("{}-audit", uuid::Uuid::new_v4());
    let intent = TurnIntent::new(&key, &base, DispatchVersion::Scoped).unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let area = "workflows/text";
    let root = scratch.path().canonicalize().unwrap();
    let dir = root.join(area).join("t3-receipts");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{key}.intent")),
        serde_json::to_vec(&intent).unwrap(),
    )
    .unwrap();
    let turn = serde_json::json!({
        "projectId":"project", "threadId":"thread", "runId":"run", "worktree":"factory-audit",
        "inputSha":base, "startedAt":12, "completedAt":13,
    });
    for (code, reason) in [
        ("LOGIC", RepairReason::Logic),
        ("TESTS", RepairReason::Tests),
        ("SCOPE", RepairReason::Scope),
        ("UNREADABLE", RepairReason::Unreadable),
        ("OTHER", RepairReason::Other),
    ] {
        let reply = format!("REJECT {sha} {code}");
        let record = serde_json::json!({"output":reply, "turn":turn});
        std::fs::write(
            dir.join(format!("{key}.receipt")),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
        let mut records = ArchiveRecords {
            minutes: None,
            native_minutes: None,
            proposals: vec![],
            partial_invoice: vec![],
            held: vec![],
            receipts: vec![],
        };
        for source in [Some(root.as_path()), None] {
            let mut history = History::new(area.into(), base.clone()).unwrap();
            let mut evidence = Evidence {
                records: &mut records,
                source,
                next_receipt: 0,
                held: 0,
            };
            let text = evidence
                .checked_turn(&mut history, &key, &turn, Some(2), false, |text| {
                    verdict(text, sha) == Some((false, Some(reason)))
                })
                .unwrap();
            assert_eq!(text, reply);
            assert_eq!(evidence.next_receipt, 1);
            records = serde_json::from_slice(&serde_json::to_vec(&records).unwrap()).unwrap();
        }
    }
}
