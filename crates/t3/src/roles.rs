//! Typed single-turn contracts. A verified receipt is evidence, never authority.
use crate::{DispatchLease, ProviderError, TurnIntent, TurnReceipt};
use forgecrade_domain::{
    Digest, ProjectId, RepairReason, RunId, Sha, TextSelection, WorkAttempt, WorkTask, Workflow,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

type Result<T> = std::result::Result<T, ProviderError>;

fn digest(data: &[u8]) -> Digest {
    Digest::from_bytes(Sha256::digest(data).into())
}

/// Synthetic integer amounts bound before reserving any Invoice turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvoiceInputs {
    /// Value before tax.
    pub net: u16,
    /// Tax amount.
    pub tax: u16,
}
impl Default for InvoiceInputs {
    fn default() -> Self {
        Self { net: 100, tax: 22 }
    }
}
impl InvoiceInputs {
    /// Only three-digit positive amounts fit the profile.
    pub fn valid(self) -> bool {
        self.net > 0 && self.tax > 0 && self.net.saturating_add(self.tax) <= 999
    }
}

/// Bounded synthetic writers selected before the first turn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MinutesWriter {
    /// Padding with direct examples.
    #[default]
    Padding,
    /// Composition with a parameterized suite.
    Composition,
    /// Correct implementation with deliberately incomplete coverage.
    Sparse,
}

/// Outcomes of three isolated checks of the candidate suite.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MinutesChecks {
    /// Ordered candidate module and suite digests.
    pub changes: [Digest; 2],
    /// Did the suite detect a wrong answer at 0, 65 and 5999 respectively?
    pub detected: [bool; 3],
}

/// Profile, immutable parent, original reservation and budget of one turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleRequest {
    version: u8,
    intent: TurnIntent,
    lease: DispatchLease,
    plan: Digest,
    profile: Profile,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Profile {
    Text {
        project: ProjectId,
        run: RunId,
        task: WorkTask,
        number: u8,
        selection: TextSelection,
    },
    Minutes {
        run: Uuid,
        base: Sha,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        writer: Option<MinutesWriter>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checks: Option<MinutesChecks>,
    },
    Invoice {
        run: Uuid,
        turns: u8,
        charged: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inputs: Option<InvoiceInputs>,
    },
}

impl RoleRequest {
    /// Reconstruct the exact authorized job from the recorded graph.
    ///
    /// # Errors
    /// Refuses unreserved tasks, mismatched inputs and ungranted file pairs.
    pub fn text(flow: &Workflow, attempt: &WorkAttempt) -> Result<Self> {
        let binding = flow.plan.binding.as_ref().ok_or(ProviderError::Scope)?;
        let slot = flow
            .attempts
            .iter()
            .position(|a| a.attempt == *attempt)
            .ok_or(ProviderError::Scope)?;
        let role = match attempt.task {
            WorkTask::Qa => return Err(ProviderError::Scope),
            WorkTask::Review => "audit",
            WorkTask::Examples => "examples",
            _ => "module",
        };
        let intent = TurnIntent::new(
            &format!("{}-{role}", attempt.id),
            attempt.input.as_str(),
            crate::DispatchVersion::Scoped,
        )?;
        let lease = DispatchLease::new(
            slot as u64 + 1,
            flow.started_at.saturating_add(forgecrade_domain::PLAN_MS),
        )?;
        let plan = digest(&serde_json::to_vec(&flow.plan).map_err(|_| ProviderError::Scope)?);
        let request = Self {
            version: 1,
            intent,
            lease,
            plan,
            profile: Profile::Text {
                project: binding.project,
                run: binding.run,
                task: attempt.task,
                number: attempt.number,
                selection: binding.selection.clone(),
            },
        };
        request.validate()?;
        Ok(request)
    }

    /// Bind one of the two Minutes roles to the same registered fixture.
    ///
    /// # Errors
    /// Rejects mismatched role slots or base revisions.
    pub fn minutes(intent: TurnIntent, lease: DispatchLease, run: Uuid, base: Sha) -> Result<Self> {
        Self::minutes_job(intent, lease, run, base, None, None)
    }

    /// Build an author request or an independent review of the exact candidate.
    ///
    /// # Errors
    /// Refuses a review without its bounded evidence and incorrect roles.
    pub fn minutes_job(
        intent: TurnIntent,
        lease: DispatchLease,
        run: Uuid,
        base: Sha,
        writer: Option<MinutesWriter>,
        checks: Option<MinutesChecks>,
    ) -> Result<Self> {
        let contract = writer.map_or_else(
            || format!("minutes-v1/{run}/{base}/0-5999"),
            |w| format!("minutes-v2/{run}/{base}/0-5999/{w:?}"),
        );
        let plan = digest(contract.as_bytes());
        let request = Self {
            version: 1,
            intent,
            lease,
            plan,
            profile: Profile::Minutes {
                run,
                base,
                writer,
                checks,
            },
        };
        request.validate()?;
        Ok(request)
    }

    /// Bind the Invoice reservation to the seed, exact charge and lease.
    ///
    /// # Errors
    /// Refuses a foreign role or exhausted budget.
    pub fn invoice(
        intent: TurnIntent,
        lease: DispatchLease,
        seed: &impl Serialize,
        turns: u8,
        charged: u8,
        inputs: Option<InvoiceInputs>,
    ) -> Result<Self> {
        let run = intent.run();
        let plan = digest(&serde_json::to_vec(seed).map_err(|_| ProviderError::Scope)?);
        let request = Self {
            version: 1,
            intent,
            lease,
            plan,
            profile: Profile::Invoice {
                run,
                turns,
                charged,
                inputs,
            },
        };
        request.validate()?;
        Ok(request)
    }

    /// The original author selection survives a restart.
    pub fn minutes_writer(&self) -> Option<MinutesWriter> {
        if let Profile::Minutes { writer, .. } = self.profile {
            writer
        } else {
            None
        }
    }

    pub(crate) fn minutes_checks(&self) -> Option<&MinutesChecks> {
        if let Profile::Minutes { checks, .. } = &self.profile {
            checks.as_ref()
        } else {
            None
        }
    }

    pub(crate) fn paired_minutes(&self, other: &Self, start: u64, changes: &[Digest]) -> bool {
        let Profile::Minutes { run, base, .. } = self.profile else {
            return false;
        };
        self.matches_minutes(run, base, start)
            && other.matches_minutes(run, base, start)
            && other.minutes_checks().is_none_or(|c| c.changes == changes)
            && self.plan == other.plan
            && self.lease.expires_at() == start.saturating_add(300_000)
            && self.lease.expires_at() == other.lease.expires_at()
    }

    /// Check the exact original run, base and deadline for a Minutes receipt.
    pub fn matches_minutes(&self, run: Uuid, base: Sha, start: u64) -> bool {
        Self::minutes_job(
            self.intent.clone(),
            self.lease,
            run,
            base,
            self.minutes_writer(),
            self.minutes_checks().cloned(),
        )
        .is_ok_and(|r| r == *self)
            && self.lease.expires_at() == start.saturating_add(300_000)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn invoice_inputs(&self) -> Result<Option<InvoiceInputs>> {
        self.validate()?;
        match self.profile {
            Profile::Invoice { inputs, .. } => Ok(inputs),
            _ => Err(ProviderError::Scope),
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn same_reservation(&self, next: &Self) -> bool {
        self.version == next.version
            && self.plan == next.plan
            && self.intent == next.intent
            && self.profile == next.profile
    }

    /// The immutable scoped attempt.
    pub fn intent(&self) -> &TurnIntent {
        &self.intent
    }
    /// The existing authorization; replays never extend it.
    pub fn lease(&self) -> DispatchLease {
        self.lease
    }

    pub(crate) fn validate(&self) -> Result<()> {
        let role = self.intent.role();
        let slot = self.lease.token();
        DispatchLease::new(slot, self.lease.expires_at())?;
        let valid = match &self.profile {
            Profile::Text {
                selection,
                task,
                number,
                ..
            } => {
                selection.supports_offline_roles()
                    && slot <= forgecrade_domain::ATTEMPTS as u64
                    && (1..=1 + forgecrade_domain::REPAIRS).contains(number)
                    && match role {
                        "module" => selection
                            .operations
                            .iter()
                            .any(|op| WorkTask::from(*op) == *task),
                        "examples" => *task == WorkTask::Examples,
                        "audit" => *task == WorkTask::Review && *number == 1,
                        _ => false,
                    }
            }
            Profile::Minutes {
                run,
                base,
                writer,
                checks,
            } => {
                !run.is_nil()
                    && (checks.is_some() == (role == "inspect" && writer.is_some()))
                    && match (role, slot) {
                        ("minutes", 1) => self.intent.sha() == base.as_str(),
                        ("inspect", 2) => self.intent.sha() != base.as_str(),
                        _ => false,
                    }
            }
            Profile::Invoice {
                run,
                turns,
                charged,
                inputs,
            } => {
                inputs.is_none_or(InvoiceInputs::valid)
                    && self.intent.run() == *run
                    && *charged > 0
                    && charged <= turns
                    && crate::bridge::file_grants(role)?.is_none()
            }
        };
        if self.version != 1 || !valid {
            return Err(ProviderError::Scope);
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn text_task(&self) -> Option<(&TextSelection, WorkTask, u8)> {
        if let Profile::Text {
            selection,
            task,
            number,
            ..
        } = &self.profile
        {
            Some((selection, *task, *number))
        } else {
            None
        }
    }

    /// Correlate the provider answer and independently digest the granted edits.
    ///
    /// # Errors
    /// Rejects late receipts or unexpected output files.
    pub fn attest(&self, receipt: &TurnReceipt, edits: &[String]) -> Result<Box<RoleAttestation>> {
        let record = RoleAttestation {
            request: self.clone(),
            result: result(
                &self.intent,
                receipt,
                edits.iter().map(|s| digest(s.as_bytes())).collect(),
            )?,
        };
        record.verify(&self.intent, receipt)?;
        Ok(Box::new(record))
    }
}

/// Versioned authorization and the independently checked result of one role.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleAttestation {
    request: RoleRequest,
    result: RoleResult,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum RoleResult {
    Changes {
        digests: Vec<Digest>,
    },
    Review {
        approved: bool,
        reason: Option<RepairReason>,
    },
    Amount {
        value: u16,
    },
}

fn result(intent: &TurnIntent, receipt: &TurnReceipt, digests: Vec<Digest>) -> Result<RoleResult> {
    receipt.validate(intent)?;
    let count = crate::bridge::file_grants(intent.role())?
        .map_or(0, |f| f.iter().filter(|g| g.writable).count());
    if digests.len() != count {
        return Err(ProviderError::Scope);
    }
    if count != 0 {
        return Ok(RoleResult::Changes { digests });
    }
    if matches!(intent.role(), "review" | "audit" | "inspect") {
        let sha = intent.sha().parse().map_err(|_| ProviderError::Scope)?;
        let (approved, reason) =
            forgecrade_domain::review_verdict(receipt.output(), sha).ok_or(ProviderError::Scope)?;
        return Ok(RoleResult::Review { approved, reason });
    }
    Ok(RoleResult::Amount {
        value: receipt.output().parse().map_err(|_| ProviderError::Scope)?,
    })
}

impl RoleAttestation {
    /// Original immutable authorization.
    pub fn request(&self) -> &RoleRequest {
        &self.request
    }
    /// Ordered hashes of the files granted for writing.
    pub fn changes(&self) -> &[Digest] {
        match &self.result {
            RoleResult::Changes { digests } => digests,
            _ => &[],
        }
    }
    /// Verify the original turn and lease without requiring a currently live lease.
    ///
    /// # Errors
    /// Rejects altered scope, candidate, verdict or expiration.
    pub fn verify(&self, intent: &TurnIntent, receipt: &TurnReceipt) -> Result<()> {
        self.request.validate()?;
        if let Some(checks) = self.request.minutes_checks()
            && checks.detected.contains(&false)
            && matches!(self.result, RoleResult::Review { approved: true, .. })
        {
            return Err(ProviderError::Conflict);
        }
        if let (
            Profile::Invoice {
                inputs: Some(amounts),
                ..
            },
            RoleResult::Amount { value },
        ) = (&self.request.profile, &self.result)
        {
            let expected = match intent.role() {
                "net-1" | "net-2" => amounts.net,
                "tax-1" | "tax-2" => amounts.tax,
                "total-1" | "total-2" => amounts.net + amounts.tax,
                _ => return Err(ProviderError::Scope),
            };
            if *value != expected {
                return Err(ProviderError::Conflict);
            }
        }
        if self.request.intent() != intent
            || receipt.turn().completed_at() >= self.request.lease.expires_at()
            || self.result != result(intent, receipt, self.changes().to_owned())?
        {
            return Err(ProviderError::Conflict);
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) enum Input {
    Proposal(String),
    Task(Box<RoleRequest>),
}
