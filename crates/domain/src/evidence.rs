//! Persistent provider evidence, independent of the lifetime of the transport.
use crate::{
    Digest, IntakeRun, ProjectAction, ProjectId, Reservation, RunId, SuggestionResult, WorkMode,
    suggestion_digest,
};
use serde::{Deserialize, Serialize};

/// Exact legacy wire order for a one-shot dispatch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchClaim(pub Digest, pub ProjectId, pub RunId, pub Reservation);

/// Versioned evidence retained with the archive, never a dispatch capability.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "version", deny_unknown_fields)]
pub enum TurnEvidence {
    /// A planner receipt signed off by the project journal.
    #[serde(rename = "1")]
    Proposal {
        claim: DispatchClaim,
        receipt: Box<ProjectAction>,
    },
}

impl TurnEvidence {
    /// Check the exact reservation, turn and accepted proposal against replay.
    pub fn matches_run(&self, root: Digest, project: ProjectId, run: &IntakeRun) -> bool {
        let Self::Proposal { claim, receipt } = self;
        let Some(p) = &run.planning else { return false };
        let Some(turn) = &p.turn else { return false };
        let ProjectAction::Suggested {
            project: id,
            run: key,
            observation,
        } = receipt.as_ref()
        else {
            return false;
        };
        let SuggestionResult::Proposal(proposal) = &observation.result else {
            return false;
        };
        let Some(binding) = &proposal.plan.binding else {
            return false;
        };
        *claim == DispatchClaim(root, project, run.id, p.reservation)
            && *id == project
            && *key == run.id
            && binding.project == project
            && binding.run == run.id
            && p.mode == WorkMode::T3
            && p.id == observation.id
            && p.token == observation.token
            && p.context == observation.context
            && turn.valid()
            && turn.input_sha == run.sha()
            && turn.started_at >= p.started_at
            && observation
                .verified_at
                .is_some_and(|at| at >= turn.completed_at && at < p.expires_at)
            && proposal.turn.as_ref() == Some(turn)
            && proposal.selection == binding.selection
            && proposal.suggestion.ops == binding.selection.operations
            && run.proposal.as_ref() == Some(&proposal.plan)
            && p.digest == Some(proposal.digest)
            && suggestion_digest(p, &proposal.plan).is_ok_and(|digest| digest == proposal.digest)
    }
}
