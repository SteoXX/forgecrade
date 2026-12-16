use std::{
    path::Path,
    sync::{Mutex, MutexGuard},
};

use forgecrade_domain::{
    IntakeRun, PlanBinding, Sha, WorkAttempt, WorkGate, WorkMode, WorkTask, WorkVerdict,
};
use forgecrade_git::{
    Attribution, CheckoutSnapshot, Delivery, Edit, FixtureHistory, GitEvidence, IsolatedRepository,
    Repository, Worktree,
};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    Result, TextError,
    coordinator::{create_private_dir, now},
    spec,
};

type FilePair = [Vec<u8>; 2];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Profile {
    Flat,
    Catalog,
}

pub(crate) struct WorkRepository {
    source: Repository,
    isolated: FixtureHistory,
    names: [&'static str; 2],
    mutation: Mutex<()>,
    pub(crate) profile: Profile,
}

pub(crate) fn read_source(
    repo: &Repository,
    run: &IntakeRun,
    names: [&str; 2],
) -> Result<FilePair> {
    read_source_for(repo, run, names, Profile::Flat)
}

pub(crate) fn read_source_for(
    repo: &Repository,
    run: &IntakeRun,
    names: [&str; 2],
    profile: Profile,
) -> Result<FilePair> {
    repo.require_local()?;
    let branch = run.request.branch.as_str();
    if repo.head(branch)? != run.sha().as_str() {
        return Err(TextError::Source);
    }
    let inputs = read_pair(repo, run.sha(), names, profile)?;
    if repo.head(branch)? != run.sha().as_str() {
        return Err(TextError::Source);
    }
    Ok(inputs)
}

pub(crate) fn binding(run: &IntakeRun) -> Result<&PlanBinding> {
    run.workflow
        .as_ref()
        .and_then(|flow| flow.plan.binding.as_deref())
        .ok_or(TextError::State)
}

fn read_pair(repo: &Repository, sha: Sha, names: [&str; 2], profile: Profile) -> Result<FilePair> {
    let pair: FilePair = match profile {
        Profile::Flat => repo
            .read_flat(sha.as_str(), &names)?
            .try_into()
            .map_err(|_| TextError::Source)?,
        Profile::Catalog if names == ["index.mjs", "index.test.mjs"] => {
            let snapshot = repo.read_catalog(sha.as_str())?;
            [snapshot.module().to_vec(), snapshot.suite().to_vec()]
        }
        Profile::Catalog => return Err(TextError::Source),
    };
    for bytes in &pair {
        spec::checked_text(bytes)?;
    }
    Ok(pair)
}

/// Only locally retained evidence authorizes using a T3 proposal as a local plan.
pub(crate) fn verify_planner(state: &Path, run: &IntakeRun) -> Result<()> {
    use forgecrade_domain::{ProjectAction, SuggestionResult, suggestion_digest};
    let Some(p) = run.planning.as_ref() else {
        return Ok(());
    };
    if p.mode == WorkMode::Local && p.turn.is_none() {
        return Ok(());
    }
    let turn = p.turn.as_ref().ok_or(TextError::Unavailable)?;
    let path = crate::planner_proof(state, p.id);
    let meta = path
        .symlink_metadata()
        .map_err(|_| TextError::Unavailable)?;
    if !meta.is_file() || meta.len() > 16384 {
        return Err(TextError::Unavailable);
    }
    let ProjectAction::Suggested {
        project,
        run: id,
        observation,
    } = serde_json::from_slice(&std::fs::read(path)?)?
    else {
        return Err(TextError::State);
    };
    let SuggestionResult::Proposal(proposal) = observation.result else {
        return Err(TextError::State);
    };
    let binding = proposal.plan.binding.as_ref().ok_or(TextError::State)?;
    if p.mode != WorkMode::T3
        || project != binding.project
        || id != run.id
        || binding.run != run.id
        || p.id != observation.id
        || p.context != observation.context
        || p.token != observation.token
        || !turn.valid()
        || turn.input_sha != run.sha()
        || turn.started_at < p.started_at
        || observation
            .verified_at
            .is_none_or(|at| at < turn.completed_at || at >= p.expires_at)
        || proposal.turn.as_ref() != Some(turn)
        || proposal.selection != binding.selection
        || proposal.suggestion.ops != binding.selection.operations
        || run.proposal.as_ref() != Some(&proposal.plan)
        || p.digest != Some(proposal.digest)
        || proposal.digest != suggestion_digest(p, &proposal.plan)?
    {
        return Err(TextError::State);
    }
    Ok(())
}

impl WorkRepository {
    pub(crate) fn owned(&self) -> Result<&IsolatedRepository> {
        self.isolated.owned().ok_or(TextError::Unavailable)
    }

    pub(crate) fn create(
        root: &Path,
        source: Repository,
        run: &IntakeRun,
        profile: Profile,
    ) -> Result<Self> {
        verify_planner(root.parent().ok_or(TextError::State)?, run)?;
        let run_dir = root.join(run.id.as_str());
        create_private_dir(&run_dir)?;
        let names = spec::names(&binding(run)?.selection)?;
        // The Pilot archive authenticates this fixed legacy branch as well as its SHA.
        let branch = if run.sha().as_str() == "c9b654a8df01c7da6187ff3d49b3f9a807c4833f"
            && run.request.branch.as_str() == "pilot-base"
        {
            "pilot-base"
        } else {
            "main"
        };
        let isolated = IsolatedRepository::create_on_branch(&run_dir.join("repo"), branch)?;
        let work = Self {
            source,
            isolated: isolated.into(),
            names,
            mutation: Mutex::new(()),
            profile,
        };
        work.original(run)?;
        match profile {
            Profile::Flat => {
                work.owned()?
                    .reproduce_flat(&work.source, run.sha().as_str(), &work.names)?
            }
            Profile::Catalog => work.owned()?.reproduce_catalog(&work.source)?,
        }
        Ok(work)
    }

    pub(crate) fn open(
        root: &Path,
        source: Repository,
        run: &IntakeRun,
        profile: Profile,
    ) -> Result<Self> {
        let names = spec::names(&binding(run)?.selection)?;
        verify_planner(root.parent().ok_or(TextError::State)?, run)?;
        let isolated = FixtureHistory::inspect(&root.join(run.id.as_str()).join("repo"))?;
        Ok(Self {
            source,
            isolated,
            names,
            mutation: Mutex::new(()),
            profile,
        })
    }

    pub(crate) fn mutation(&self) -> Result<MutexGuard<'_, ()>> {
        self.mutation.lock().map_err(|_| TextError::State)
    }

    pub(crate) fn original(&self, run: &IntakeRun) -> Result<FilePair> {
        let inputs = read_source_for(&self.source, run, self.names, self.profile)?;
        if spec::source_kind(self.names, &inputs[0], &inputs[1])? != binding(run)?.source {
            return Err(TextError::Source);
        }
        Ok(inputs)
    }

    pub(crate) fn candidate(&self, commit: Sha) -> Result<FilePair> {
        read_pair(self.isolated.repository(), commit, self.names, self.profile)
    }

    pub(crate) fn combine(
        &self,
        parents: &[Sha],
        guard: &impl Fn() -> std::result::Result<std::fs::File, forgecrade_git::GitError>,
    ) -> Result<Sha> {
        match parents {
            [parent] => {
                self.candidate(*parent)?;
                Ok(*parent)
            }
            [left, right] => Ok(self
                .owned()?
                .join_guarded(&[left.as_str(), right.as_str()], guard)?
                .parse()?),
            _ => Err(TextError::State),
        }
    }

    pub(crate) fn checkout(
        &self,
        attempt: &WorkAttempt,
        guard: &impl Fn() -> std::result::Result<std::fs::File, forgecrade_git::GitError>,
    ) -> Result<Worktree> {
        Ok(self.owned()?.checkout_guarded(
            uuid(attempt.id.as_str())?,
            attempt.input.as_str(),
            guard,
        )?)
    }

    pub(crate) fn record(
        &self,
        checkout: &Worktree,
        attempt: &WorkAttempt,
        previous: &[u8],
        text: &str,
        guard: &impl Fn() -> std::result::Result<std::fs::File, forgecrade_git::GitError>,
    ) -> Result<Sha> {
        spec::checked_text(text.as_bytes())?;
        let path = spec::output(attempt.task, self.names).ok_or(TextError::State)?;
        let before = forgecrade_domain::Digest::from_bytes(Sha256::digest(previous).into());
        let edit = Edit {
            path,
            before: before.as_str(),
            text,
        };
        let message = format!(
            "{} {} {}",
            task_name(attempt.task),
            attempt.number,
            attempt.id
        );
        let evidence = self
            .owned()?
            .record_guarded(checkout, &message, &[edit], guard)?;
        Ok(evidence.sha.parse()?)
    }

    pub(crate) fn verify_checkout(&self, attempt: &WorkAttempt, commit: Sha) -> Result<Worktree> {
        Ok(self.isolated.verify_worktree(
            uuid(attempt.id.as_str())?,
            attempt.input.as_str(),
            commit.as_str(),
        )?)
    }

    pub(crate) fn verify(&self, run: &IntakeRun) -> Result<()> {
        self.verified_paths(run, false).map(|_| ())
    }

    fn verified_paths(&self, run: &IntakeRun, capture: bool) -> Result<Vec<std::path::PathBuf>> {
        let original = self.original(run)?;
        let flow = run.workflow.as_ref().ok_or(TextError::State)?;
        if flow.mode == WorkMode::T3 {
            return Err(TextError::Unavailable);
        }
        let repo = self.isolated.repository();
        if self.candidate(run.sha())? != original {
            return Err(TextError::Source);
        }
        let mut paths = Vec::new();
        for attempt in &flow.attempts {
            let outcome = attempt.outcome.as_ref().ok_or(TextError::State)?;
            if let Some(turn) = &outcome.turn {
                if flow.mode != WorkMode::Offline {
                    return Err(TextError::Unavailable);
                }
                let role = match attempt.task {
                    WorkTask::Trim | WorkTask::Spaces | WorkTask::Upper | WorkTask::Lower => {
                        "module"
                    }
                    WorkTask::Examples => "examples",
                    WorkTask::Review => "audit",
                    _ => return Err(TextError::State),
                };
                let root = repo.path().parent().ok_or(TextError::State)?;
                let intent = forgecrade_t3::TurnIntent::new(
                    &format!("{}-{role}", attempt.id),
                    attempt.input.as_str(),
                    forgecrade_t3::DispatchVersion::Scoped,
                )
                .map_err(|_| TextError::State)?;
                let proof = forgecrade_t3::RoleProof::retained(root, intent)
                    .map_err(|_| TextError::State)?;
                {
                    let record = proof.attestation.as_ref().ok_or(TextError::State)?;
                    let expected = forgecrade_t3::RoleRequest::text(flow, attempt)
                        .map_err(|_| TextError::State)?;
                    if record.request() != &expected {
                        return Err(TextError::State);
                    }
                    if role != "audit" {
                        let files = self.candidate(outcome.commit)?;
                        let index = usize::from(role == "examples");
                        if record.changes()
                            != [forgecrade_domain::Digest::from_bytes(
                                Sha256::digest(&files[index]).into(),
                            )]
                        {
                            return Err(TextError::State);
                        }
                    }
                    if capture {
                        paths.push(
                            root.join("t3-receipts")
                                .join(format!("{}.attestation", proof.intent.key())),
                        );
                    }
                }
                if serde_json::to_value(proof.receipt.turn())? != serde_json::to_value(turn)?
                    || (role == "audit"
                        && match forgecrade_domain::review_verdict(
                            proof.receipt.output(),
                            attempt.input,
                        ) {
                            Some((true, None)) => {
                                outcome.verdict != WorkVerdict::Approved || outcome.reason.is_some()
                            }
                            Some((false, reason)) => {
                                outcome.verdict != WorkVerdict::Rejected
                                    || outcome.reason
                                        != Some(
                                            reason
                                                .unwrap_or(forgecrade_domain::RepairReason::Other),
                                        )
                            }
                            _ => true,
                        })
                {
                    return Err(TextError::State);
                }
                if capture {
                    for suffix in ["intent", "receipt"] {
                        paths.push(
                            root.join("t3-receipts")
                                .join(format!("{}.{suffix}", proof.intent.key())),
                        );
                    }
                }
            }
            if self.profile == Profile::Flat {
                self.candidate(outcome.commit)?;
            }
            match (capture, self.profile) {
                (true, Profile::Catalog) => paths.extend(self.owned()?.catalog_snapshot_paths(
                    uuid(attempt.id.as_str())?,
                    attempt.input.as_str(),
                    outcome.commit.as_str(),
                )?),
                (true, Profile::Flat) => paths.extend(
                    self.verify_checkout(attempt, outcome.commit)?
                        .snapshot_paths()?,
                ),
                (false, _) => {
                    self.verify_checkout(attempt, outcome.commit)?;
                }
            }
            if let [left, right] = attempt.parents.as_slice() {
                let parents = repo.parents(attempt.input.as_str())?;
                if parents != [left.as_str(), right.as_str()]
                    || !verify_join(
                        &original,
                        &self.candidate(*left)?,
                        &self.candidate(*right)?,
                        &self.candidate(attempt.input)?,
                    )
                {
                    return Err(TextError::State);
                }
            }
            if outcome.verdict == WorkVerdict::Written {
                self.isolated.verify_evidence(&GitEvidence {
                    sha: outcome.commit.to_string(),
                    attempt_id: uuid(attempt.id.as_str())?,
                })?;
                let expected = spec::output(attempt.task, self.names).ok_or(TextError::State)?;
                if repo.parents(outcome.commit.as_str())? != [attempt.input.as_str()]
                    || repo.changed_paths(attempt.input.as_str(), outcome.commit.as_str())?
                        != [expected]
                {
                    return Err(TextError::State);
                }
                if attempt.task == WorkTask::Examples && attempt.number > 1 {
                    let candidate = self.candidate(outcome.commit)?;
                    let before = self.candidate(attempt.input)?;
                    if !forgecrade_runtime::corrected_suite(
                        &binding(run)?.selection,
                        &before[1],
                        &candidate[1],
                    ) {
                        return Err(TextError::State);
                    }
                }
            }
        }
        Ok(paths)
    }

    pub(crate) fn diff(&self, base: Sha, candidate: Sha) -> Result<String> {
        Ok(self
            .isolated
            .repository()
            .diff(base.as_str(), candidate.as_str())?)
    }

    pub(crate) fn publish(
        &self,
        run: &IntakeRun,
        gate: WorkGate,
        authorized: impl Fn() -> bool,
    ) -> Result<()> {
        let flow = run.workflow.as_ref().ok_or(TextError::State)?;
        let [.., qa, review] = flow.attempts.as_slice() else {
            return Err(TextError::State);
        };
        if flow.phase != forgecrade_domain::ApprovalPhase::Approved(gate)
            || qa.task != WorkTask::Qa
            || review.task != WorkTask::Review
            || qa.id == review.id
            || qa.input != gate.candidate
            || review.input != gate.candidate
            || !qa.outcome.as_ref().is_some_and(|out| {
                out.commit == gate.candidate
                    && out.verdict == WorkVerdict::Passed
                    && out.exit == Some(0)
            })
            || !review.outcome.as_ref().is_some_and(|out| {
                out.commit == gate.candidate && out.verdict == WorkVerdict::Approved
            })
        {
            return Err(TextError::State);
        }
        let paths = self.verified_paths(run, true)?;
        let snapshot = match self.profile {
            Profile::Flat => CheckoutSnapshot::capture(&paths)?,
            Profile::Catalog => CheckoutSnapshot::capture_catalog(&paths)?,
        };
        // Check the bytes again after capturing the checkout timestamps.
        self.verify(run)?;
        let delivery = Delivery::new(
            run.branch.as_str(),
            run.sha().as_str(),
            gate.candidate.as_str(),
            Attribution::Text {
                run: uuid(run.id.as_str())?,
                gate: uuid(gate.id.as_str())?,
            },
            gate.expires_at,
            snapshot,
        )?;
        let clock = || {
            if authorized() {
                now().unwrap_or(gate.expires_at)
            } else {
                gate.expires_at
            }
        };
        match self.profile {
            Profile::Flat => {
                self.owned()?
                    .publish_flat(&self.source, &delivery, &self.names, clock)?
            }
            Profile::Catalog => self
                .owned()?
                .publish_catalog(&self.source, &delivery, clock)?,
        }
        Ok(())
    }

    pub(crate) fn confirm(&self, run: &IntakeRun, gate: WorkGate) -> Result<()> {
        let run = uuid(run.id.as_str())?;
        let approval = uuid(gate.id.as_str())?;
        let candidate = gate.candidate.as_str();
        match self.profile {
            Profile::Flat => self
                .source
                .confirm_text(run, approval, candidate, &self.names)?,
            Profile::Catalog => self.source.confirm_catalog(run, approval, candidate)?,
        }
        Ok(())
    }
}

fn uuid(text: &str) -> Result<Uuid> {
    text.parse().map_err(|_| TextError::State)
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

fn verify_join(base: &FilePair, left: &FilePair, right: &FilePair, actual: &FilePair) -> bool {
    (0..2).all(|i| {
        if left[i] == right[i] || right[i] == base[i] {
            actual[i] == left[i]
        } else if left[i] == base[i] {
            actual[i] == right[i]
        } else {
            false
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_merge_rejects_an_extra_change_or_a_conflicting_parent() {
        let base = [b"a".to_vec(), b"b".to_vec()];
        let left = [b"c".to_vec(), b"b".to_vec()];
        let right = [b"a".to_vec(), b"d".to_vec()];
        let combined = [b"c".to_vec(), b"d".to_vec()];
        assert!(verify_join(&base, &left, &right, &combined));
        assert!(!verify_join(&base, &left, &right, &left));
        let conflicting = [b"e".to_vec(), b"b".to_vec()];
        assert!(!verify_join(&base, &left, &conflicting, &left));
    }
}
