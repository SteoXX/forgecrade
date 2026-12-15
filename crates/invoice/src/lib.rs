//! Invoice profile with a validated event journal and isolated local execution.

mod journal;
mod model;
mod planner;
mod repository;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use planner::offline::OfflineInvoice;

pub use journal::validate_history;
pub use model::{
    ActiveLease, Actor, Approval, ApprovalAction, AuditCommand, AuditDecision, AuditEntry,
    AuditReason, BudgetLimit, CandidateReview, Choice, Control, ControlAction, DashboardAction,
    DashboardCommand, Decision, Destination, EventKind, Graph, Hold, Job, Lease, Limits, Module,
    Node, Oid, Plan, PlanError, PlanEvent, Risk, Runtime, Scenario, Seed, Source, Status,
    StopReason, Turn, Vote, replay,
};
pub use planner::{Invoice, InvoiceError};

impl Plan {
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
        RoleRequest::invoice(intent, lease, &self.seed, limits.turns, self.turns)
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
    if reserved.role_request(request.intent().role(), input)? != *request {
        return Err(InvoiceError::Conflict);
    }
    Ok(())
}
