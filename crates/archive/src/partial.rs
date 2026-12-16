//! Observation-only records. No runtime paths, owner files or executable grants
//! are materialized by restore. Replay derives the reservation from SQLite.
use super::{
    ArchiveError, Evidence, HeldCommit, History, Module, Plan, PlanEvent, Result, TurnBinding,
    TurnIntent, TurnReceipt, module_name,
};
use crate::{available_json, present};
use forgecrade_invoice::{Job, Oid, Review, verify_role};
use forgecrade_t3::RoleRequest;
use serde::{Deserialize, Serialize};
use std::path::Path;

const INVALID: ArchiveError = ArchiveError::Invalid("inconsistent partial Invoice evidence");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    version: u8,
    run: uuid::Uuid,
    role: String,
    parents: Vec<Oid>,
    input: Oid,
    request: RoleRequest,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Dispatch {
    request: RoleRequest,
    granted: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Role {
    prepared: RoleRequest,
    dispatch: Option<Dispatch>,
    intent_written: bool,
    outcome: Outcome,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
enum Outcome {
    Prepared,
    Unconfirmed,
    Confirmed {
        turn: TurnBinding,
        revision: Option<Box<Review>>,
    },
}

fn capture(area: &Path, plan: &Plan, role: &str, job: Option<&Job>) -> Result<Option<Role>> {
    let Some(claim): Option<Claim> = available_json(&area.join(format!("{role}.claim")), 16384)?
    else {
        return Ok(None);
    };
    let key = format!("{}-{role}", plan.seed.run);
    let intent = claim.request.intent();
    if claim.version != 3
        || claim.run != plan.seed.run
        || claim.role != role
        || claim.parents != job.map_or(&[][..], |j| j.parents.as_slice())
        || intent.key() != key
        || intent.sha() != claim.input.to_string()
    {
        return Err(INVALID);
    }
    let base = area.join("t3-receipts").join(&key);
    let dispatch: Option<Dispatch> = available_json(&base.with_extension("invoice"), 16384)?;
    let written: Option<TurnIntent> = available_json(&base.with_extension("intent"), 4096)?;
    if written.as_ref().is_some_and(|i| i != intent) {
        return Err(INVALID);
    }
    let receipt: Option<TurnReceipt> = available_json(&base.with_extension("receipt"), 4096)?;
    let recorded: Option<Review> = available_json(&area.join(format!("{role}.verified")), 8192)?;
    if present(&base.with_extension("attestation"))? != receipt.is_some() {
        return Err(INVALID);
    }
    let revision = job
        .map(|job| plan.partial_revision(area, job, claim.input))
        .transpose()
        .map_err(|_| INVALID)?
        .flatten();
    let outcome = if let Some(receipt) = receipt {
        let turn = receipt.turn().clone();
        let mut revision = revision.map(Box::new);
        if let Some(review) = revision.as_mut() {
            review.turn = Some(serde_json::from_slice(&serde_json::to_vec(&turn)?)?);
        }
        if recorded
            .as_ref()
            .is_some_and(|r| Some(r) != revision.as_deref())
        {
            return Err(INVALID);
        }
        Outcome::Confirmed { turn, revision }
    } else if recorded.is_some() || revision.is_some() {
        return Err(INVALID);
    } else if dispatch.as_ref().is_some_and(|d| d.granted) {
        Outcome::Unconfirmed
    } else {
        Outcome::Prepared
    };
    Ok(Some(Role {
        prepared: claim.request,
        dispatch,
        intent_written: written.is_some(),
        outcome,
    }))
}

pub(super) fn derive(
    evidence: &mut Evidence<'_>,
    history: &mut History,
    plan: &Plan,
    events: &[PlanEvent],
) -> Result<Vec<String>> {
    let mut names = Vec::new();
    if plan.seed.runtime.is_some() && plan.lease.is_none() {
        let jobs = plan.pending.iter().map(|job| {
            (
                format!("{}-{}", module_name(job.task), job.attempt),
                Some(job),
            )
        });
        let review = (plan.candidate.is_none()
            && events
                .iter()
                .any(|e| matches!(e, PlanEvent::CandidateReserved { .. })))
        .then(|| ("review".into(), None));
        for (role, job) in jobs.chain(review) {
            if let Some(root) = evidence.source
                && let Some(part) = capture(&root.join("invoice"), plan, &role, job)?
            {
                evidence.records.partial_invoice.push(part);
            }
            let Some(part) = evidence
                .records
                .partial_invoice
                .get(names.len())
                .filter(|p| p.prepared.intent().role() == role)
            else {
                continue;
            };
            verify_role(events, &part.prepared).map_err(|_| INVALID)?;
            let intent = part.prepared.intent();
            let input = intent.sha().to_owned();
            let key = format!("{}-{role}", plan.seed.run);
            if intent.key() != key
                || job.is_some_and(
                    |j| matches!(j.parents.as_slice(), [parent] if parent.to_string() != input),
                )
                || (job.is_none()
                    && !plan
                        .reviews
                        .last()
                        .is_some_and(|r| r.task == Module::Total && r.sha.to_string() == input))
            {
                return Err(INVALID);
            }
            history.tip(&input);
            names.push(role.clone());
            let granted = part.dispatch.as_ref().filter(|d| d.granted);
            if let Some(dispatch) = &part.dispatch {
                verify_role(events, &dispatch.request).map_err(|_| INVALID)?;
                if dispatch.request.intent() != intent || (dispatch.granted && !part.intent_written)
                {
                    return Err(INVALID);
                }
            } else if part.intent_written {
                return Err(INVALID);
            }
            match &part.outcome {
                Outcome::Prepared if granted.is_none() => {}
                Outcome::Unconfirmed if granted.is_some() => {}
                Outcome::Confirmed { turn, revision } => {
                    let token = granted.ok_or(INVALID)?.request.lease().token();
                    if turn.input_sha() != input || turn.started_at() < plan.seed.at {
                        return Err(INVALID);
                    }
                    if let Some(rev) = revision {
                        let j = job.ok_or(INVALID)?;
                        if rev.task != j.task
                            || rev.attempt != j.attempt
                            || rev.parents != j.parents
                            || !rev.passed().map_err(|_| INVALID)?
                            || serde_json::to_value(&rev.turn)? != serde_json::to_value(turn)?
                        {
                            return Err(INVALID);
                        }
                        history.git.held.push(HeldCommit {
                            commit: rev.sha.to_string(),
                            parent: input.clone(),
                            subject: format!("{} {role}", plan.seed.run),
                        });
                    }
                    let turn = turn.clone();
                    evidence.turn(history, &key, &turn, plan.seed.dispatch_version, |output| {
                        match job {
                            Some(j) => output == plan.seed.expected(j.task).to_string(),
                            None => {
                                output == format!("APPROVE {input}")
                                    || output == format!("REJECT {input}")
                            }
                        }
                    })?;
                    let record = evidence.records.receipts[evidence.next_receipt - 1]
                        .attestation
                        .as_ref()
                        .ok_or(INVALID)?;
                    if record.request().lease().token() != token {
                        return Err(INVALID);
                    }
                }
                _ => return Err(INVALID),
            }
        }
    }
    if names.len() != evidence.records.partial_invoice.len() || names.len() > 2 {
        return Err(INVALID);
    }
    Ok(names)
}
