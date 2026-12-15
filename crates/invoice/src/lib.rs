//! Invoice profile with a validated event journal and isolated local execution.

mod journal;
mod model;
mod planner;
mod repository;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use planner::offline::OfflineInvoice;

pub use forgecrade_t3::InvoiceInputs;
pub use journal::validate_history;
pub use model::{
    ActiveLease, Actor, Approval, ApprovalAction, AuditCommand, AuditDecision, AuditEntry,
    AuditReason, BudgetLimit, CandidateReview, Choice, Control, ControlAction, DashboardAction,
    DashboardCommand, Decision, Destination, EventKind, Graph, Hold, Job, Lease, Limits, Module,
    Node, Oid, Plan, PlanError, PlanEvent, Review, Risk, Runtime, Scenario, Seed, Source, Status,
    StopReason, Turn, Vote, replay,
};
pub use planner::{Invoice, InvoiceError};

impl Plan {
    /// Observe the original input and any completed Git effect for an
    /// unaggregated reservation. No lease, checkout or ref is created.
    ///
    /// # Errors
    /// Refuses a foreign checkout, changed job or unrelated commit.
    pub fn partial_revision(
        &self,
        area: &std::path::Path,
        job: &Job,
        input: Oid,
    ) -> Result<Option<Review>, InvoiceError> {
        if self.lease.is_some()
            || !self.pending.contains(job)
            || self.seed.runtime != Some(Runtime::T3)
        {
            return Err(InvoiceError::Conflict);
        }
        let repo = repository::Repository::new(area)?;
        repo.verify_input(job, input)?;
        if repo.head(job)? == input {
            return Ok(None);
        }
        let review = repo.review(self, job)?;
        if !review.passed()? || repo.parent(review.sha)? != input {
            return Err(InvoiceError::Conflict);
        }
        Ok(Some(review))
    }

    /// Reconstruct one scoped job from its charged reservation.
    ///
    /// # Errors
    /// Refuses a role outside the wave or a missing original lease.
    pub fn role_request(
        &self,
        role: &str,
        input: Oid,
    ) -> Result<forgecrade_t3::RoleRequest, InvoiceError> {
        use forgecrade_t3::{DispatchLease, DispatchVersion, RoleRequest, TurnIntent};
        let limits = self.seed.limits.ok_or(InvoiceError::Conflict)?;
        let lease = self.lease.ok_or(InvoiceError::LeaseLost)?;
        let reviewer = self.pending.is_empty()
            && role == "review"
            && self
                .reviews
                .last()
                .is_some_and(|r| r.task == Module::Total && r.sha == input);
        if self.seed.runtime != Some(Runtime::T3)
            || self.status != Status::Reserved
            || !(reviewer || self.pending.iter().any(|j| j.name() == role))
        {
            return Err(InvoiceError::Conflict);
        }
        let intent = TurnIntent::new(
            &format!("{}-{role}", self.seed.run),
            &input.to_string(),
            DispatchVersion::Scoped,
        )
        .map_err(|_| InvoiceError::Conflict)?;
        let lease = DispatchLease::new(
            lease.token,
            lease.expires_at.min(self.seed.at + limits.duration_ms),
        )
        .map_err(|_| InvoiceError::Conflict)?;
        RoleRequest::invoice(
            intent,
            lease,
            &self.seed,
            limits.turns,
            self.turns,
            self.seed.inputs,
        )
        .map_err(|_| InvoiceError::Conflict)
    }
}

/// Correlate with the original reservation even if the wave was reclaimed.
///
/// # Errors
/// Rejects an altered authorization, plan, budget, token or task.
pub fn verify_role(
    events: &[PlanEvent],
    request: &forgecrade_t3::RoleRequest,
) -> Result<(), InvoiceError> {
    let end = usize::try_from(request.lease().token()).map_err(|_| InvoiceError::Conflict)?;
    let reserved = replay(events.get(..end).ok_or(InvoiceError::Conflict)?)?;
    let input = Oid::parse(request.intent().sha()).map_err(|_| InvoiceError::Conflict)?;
    let original = reserved.role_request(request.intent().role(), input)?;
    if original == *request {
        return Ok(());
    }
    let renewed = completion_authority(
        events,
        &original,
        request.lease().expires_at().saturating_sub(1),
    )?;
    if renewed != *request {
        return Err(InvoiceError::Conflict);
    }
    Ok(())
}

// Reconstruct the earliest contiguous renewal covering the receipt. Replay
// checks token sequence, expiry and global budget, including across restart.
fn completion_authority(
    events: &[PlanEvent],
    original: &forgecrade_t3::RoleRequest,
    completed: u64,
) -> Result<forgecrade_t3::RoleRequest, InvoiceError> {
    if completed < original.lease().expires_at() {
        return Ok(original.clone());
    }
    let token = original.lease().token();
    let input = Oid::parse(original.intent().sha()).map_err(|_| InvoiceError::Conflict)?;
    let start = usize::try_from(token).map_err(|_| InvoiceError::Conflict)?;
    for (i, event) in events.iter().enumerate().skip(start) {
        if let PlanEvent::Heartbeat { token: t, at } = event
            && *t == token
        {
            let active = replay(&events[..=i])?;
            if *at > completed {
                return Err(InvoiceError::LeaseLost);
            }
            let renewed = active.role_request(original.intent().role(), input)?;
            if completed < renewed.lease().expires_at() {
                return Ok(renewed);
            }
        }
    }
    Err(InvoiceError::LeaseLost)
}
