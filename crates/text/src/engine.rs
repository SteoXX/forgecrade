use std::{
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};

use forgecrade_domain::{
    ApprovalPhase, AttemptId, QaChecks, RepairReason, Sha, TextSelection, WorkAttempt, WorkHold,
    WorkOutcome, WorkStep, WorkTask, WorkVerdict, ready_tasks,
};
use forgecrade_persistence::StoreError;
use forgecrade_runtime::{
    QaDiagnosis, QaPhase, TextReview, diagnose_text, repair_suite, review_text,
};
use tokio_util::sync::CancellationToken;

use crate::{
    Result, TextError,
    coordinator::{Control, TextWorkflow, check_deadline, workflow},
    git::{Profile, WorkRepository, binding},
    spec,
};

enum Wave {
    Finished,
    Tasks {
        attempts: Vec<WorkAttempt>,
        selection: TextSelection,
        check_budget: Duration,
    },
}

enum Started {
    Written(Sha),
    Qa { module: Vec<u8>, suite: Vec<u8> },
    Review { original: Vec<u8>, suite: Vec<u8> },
}

impl TextWorkflow {
    pub(crate) async fn execute(&self, control: &Control) -> Result<()> {
        control.check()?;
        let scope = control.scope;
        let deadline = control.deadline;
        let owner = Arc::clone(&control.owner);
        let token = control.cancel.clone();
        let work = self
            .blocking(move |this| {
                let _owner = owner;
                check_deadline(&token, deadline)?;
                let view = this.running(scope)?;
                let source = this.source(scope, deadline)?;
                check_deadline(&token, deadline)?;
                let run = scope.run(&view)?;
                let profile = this.profile(&source, run)?;
                let work = WorkRepository::create(&this.workspace()?, source, run, profile)?;
                Ok(Arc::new(work))
            })
            .await?;

        loop {
            let Wave::Tasks {
                mut attempts,
                selection,
                check_budget,
            } = self.reserve_wave(control, &work).await?
            else {
                return Ok(());
            };
            if control.peer.is_some() {
                // Both reservations are durable. Only one confined runtime may own
                // the staged bundle at a time, including shutdown and verification.
                for attempt in attempts {
                    self.perform(control, &work, &selection, attempt, check_budget)
                        .await?;
                }
                continue;
            }
            match attempts.pop() {
                Some(right) => {
                    if let Some(left) = attempts.pop() {
                        // Only two reserved attempts can overlap. Both futures are
                        // drained before another wave is admitted.
                        let (first, second) = tokio::join!(
                            self.perform(control, &work, &selection, left, check_budget),
                            self.perform(control, &work, &selection, right, check_budget),
                        );
                        first?;
                        second?;
                    } else {
                        self.perform(control, &work, &selection, right, check_budget)
                            .await?;
                    }
                }
                None => return Err(TextError::State),
            }
        }
    }

    async fn reserve_wave(&self, control: &Control, work: &Arc<WorkRepository>) -> Result<Wave> {
        control.check()?;
        let scope = control.scope;
        let deadline = control.deadline;
        let token = control.cancel.clone();
        let owner = Arc::clone(&control.owner);
        let work = Arc::clone(work);
        self.blocking(move |this| {
            let _owner = owner;
            let view = this.read(scope)?;
            let flow = workflow(scope, &view)?;
            match flow.phase {
                ApprovalPhase::Paused {
                    reason: WorkHold::Exhausted | WorkHold::Rejected,
                    ..
                } => return Ok(Wave::Finished),
                ApprovalPhase::Running => {}
                _ => return Err(TextError::Stopped),
            }
            let run = scope.run(&view)?;
            work.verify(run)?;
            check_deadline(&token, deadline)?;
            if let Some(last) = flow.attempts.last()
                && last.task == WorkTask::Review
                && last
                    .outcome
                    .as_ref()
                    .is_some_and(|out| out.verdict == WorkVerdict::Approved)
            {
                this.issue_gate(scope, last.input)?;
                return Ok(Wave::Finished);
            }

            let ready = ready_tasks(run)?;
            let parallel = usize::from(flow.plan.parallel);
            if !(1..=2).contains(&parallel) {
                return Err(TextError::State);
            }
            let mut attempts = Vec::new();
            for job in ready.into_iter().take(parallel) {
                check_deadline(&token, deadline)?;
                this.running(scope)?;
                let input = work.combine(&job.parents)?;
                check_deadline(&token, deadline)?;
                let attempt = WorkAttempt {
                    id: AttemptId::new(),
                    task: job.task,
                    number: job.number,
                    input,
                    parents: job.parents,
                };
                this.append_step(
                    scope,
                    WorkStep::Reserve {
                        attempt: attempt.clone(),
                    },
                )?;
                attempts.push(attempt);
            }
            Ok(Wave::Tasks {
                attempts,
                selection: binding(run)?.selection.clone(),
                check_budget: Duration::from_secs(u64::from(flow.plan.seconds)),
            })
        })
        .await
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    async fn scoped_role(
        &self,
        control: &Control,
        work: &Arc<WorkRepository>,
        attempt: &WorkAttempt,
    ) -> Result<(
        Option<forgecrade_domain::PlanTurn>,
        Vec<String>,
        Option<RepairReason>,
    )> {
        use forgecrade_t3::{DispatchLease, DispatchVersion, ProviderError, RoleProof, TurnIntent};
        let Some(peer) = &control.peer else {
            return Ok((None, vec![], None));
        };
        let (role, token) = match (attempt.task, attempt.number) {
            (WorkTask::Qa, _) => return Ok((None, vec![], None)),
            (WorkTask::Trim, 1) => ("module", 1),
            (WorkTask::Examples, 1) => ("examples", 2),
            (WorkTask::Review, 1) => ("audit", 3),
            _ => return Err(TextError::Unavailable),
        };
        let scope = control.scope;
        let sha = attempt.input;
        let id = uuid::Uuid::parse_str(attempt.id.as_str()).map_err(|_| TextError::State)?;
        let intent = TurnIntent::new(
            &format!("{id}-{role}"),
            sha.as_str(),
            DispatchVersion::Scoped,
        )
        .map_err(|_| TextError::State)?;
        let area = Arc::clone(work);
        let reservation = attempt.clone();
        let authority = move |this: &TextWorkflow| -> Result<u64> {
            let view = this.running(scope)?;
            let flow = workflow(scope, &view)?;
            if flow.mode != forgecrade_domain::WorkMode::Offline {
                return Err(TextError::State);
            }
            flow.attempts
                .iter()
                .find(|r| r.attempt == reservation && r.outcome.is_none())
                .map(|r| r.started_at)
                .ok_or(TextError::State)
        };
        let check = authority.clone();
        let owner = Arc::clone(&control.owner);
        let (at, state) = self
            .blocking(move |this| {
                let _owner = owner;
                let at = check(&this)?;
                let state = tempfile::Builder::new()
                    .prefix("forgecrade-text-")
                    .tempdir_in("/tmp")
                    .map_err(|_| TextError::Unavailable)?;
                forgecrade_git::IsolatedRepository::create(&state.path().join("repo"))?
                    .reproduce_flat(
                        area.owned()?.repository(),
                        sha.as_str(),
                        &["index.mjs", "index.test.mjs"],
                    )?;
                Ok((at, state))
            })
            .await?;
        control.check()?;
        let expires = crate::coordinator::now()?.saturating_add(
            u64::try_from(
                control
                    .deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis(),
            )
            .map_err(|_| TextError::State)?,
        );
        let lease = DispatchLease::new(token, expires).map_err(|_| TextError::State)?;
        let cancel = control.cancel.child_token();
        let session = self.clone();
        let stop = cancel.clone();
        let job = peer.role(state, intent.clone(), lease, cancel.clone(), move || {
            if authority(&session).ok() != Some(at) || stop.is_cancelled() {
                return Err(ProviderError::Cancelled);
            }
            Ok(())
        });
        let (receipt, edits) = self
            .observe_check(control, &cancel, job)
            .await?
            .map_err(|_| TextError::Unavailable)?;
        let proof = RoleProof { intent, receipt };
        proof
            .verify(id, role, sha.as_str(), at, expires)
            .map_err(|_| TextError::State)?;
        let turn = proof.receipt.turn();
        let evidence = forgecrade_domain::PlanTurn {
            thread_id: turn.thread_id().into(),
            run_id: turn.run_id().into(),
            project_id: turn.project_id().into(),
            worktree: turn.worktree().into(),
            input_sha: sha,
            started_at: turn.started_at(),
            completed_at: turn.completed_at(),
        };
        let veto = if role == "audit" {
            match forgecrade_domain::review_verdict(proof.receipt.output(), sha) {
                Some((true, None)) => None,
                Some((false, reason)) => Some(reason.unwrap_or(RepairReason::Other)),
                _ => return Err(TextError::State),
            }
        } else {
            None
        };
        let owner = Arc::clone(&control.owner);
        self.blocking(move |this| {
            let _owner = owner;
            proof
                .retain(&this.workspace()?.join(scope.run.as_str()))
                .map_err(|_| TextError::State)
        })
        .await?;
        Ok((Some(evidence), edits, veto))
    }

    async fn perform(
        &self,
        control: &Control,
        work: &Arc<WorkRepository>,
        selection: &TextSelection,
        attempt: WorkAttempt,
        check_budget: Duration,
    ) -> Result<()> {
        control.check()?;
        let scope = control.scope;
        let deadline = control.deadline;
        let token = control.cancel.clone();
        let owner = Arc::clone(&control.owner);
        let work_area = Arc::clone(work);
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        let (turn, edits, veto) = self.scoped_role(control, work, &attempt).await?;
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        let (turn, edits, veto) = if control.peer.is_some() {
            return Err(TextError::Unavailable);
        } else {
            (None, Vec::<String>::new(), None::<RepairReason>)
        };
        let scoped = turn.is_some();
        let (attempt, started) = self
            .blocking(move |this| {
                let _owner = owner;
                check_deadline(&token, deadline)?;
                // Git index and ref mutations on this object store are serialized.
                let _mutation = work_area.mutation()?;
                check_deadline(&token, deadline)?;
                let view = this.running(scope)?;
                let run = scope.run(&view)?;
                if !workflow(scope, &view)?
                    .attempts
                    .iter()
                    .any(|entry| entry.attempt == attempt && entry.outcome.is_none())
                {
                    return Err(TextError::State);
                }
                let checkout = work_area.checkout(&attempt)?;
                let [module, suite] = work_area.candidate(attempt.input)?;
                let started = match attempt.task {
                    WorkTask::Qa => Started::Qa { module, suite },
                    WorkTask::Review => {
                        let [original, _] = work_area.original(run)?;
                        Started::Review { original, suite }
                    }
                    task => {
                        let selection = &binding(run)?.selection;
                        let (previous, text) = match task {
                            WorkTask::Examples if attempt.number > 1 => {
                                let fixed = repair_suite(selection, &suite)
                                    .ok_or(TextError::Qa(QaPhase::Generated))?;
                                if !forgecrade_runtime::corrected_suite(
                                    selection,
                                    &suite,
                                    fixed.as_bytes(),
                                ) {
                                    return Err(TextError::Qa(QaPhase::Generated));
                                }
                                (&suite, fixed)
                            }
                            WorkTask::Examples => (&suite, spec::example_suite(selection)?),
                            _ => (
                                &module,
                                spec::implementation(selection, task, attempt.number)?,
                            ),
                        };
                        check_deadline(&token, deadline)?;
                        this.running(scope)?;
                        let output = if scoped {
                            let [peer_output] = edits.as_slice() else {
                                return Err(TextError::State);
                            };
                            if peer_output != &text {
                                return Err(TextError::State);
                            }
                            peer_output
                        } else {
                            &text
                        };
                        Started::Written(work_area.record(&checkout, &attempt, previous, output)?)
                    }
                };
                Ok((attempt, started))
            })
            .await?;

        control.check()?;
        let budget = check_budget.min(control.deadline.saturating_duration_since(Instant::now()));
        let mut outcome = WorkOutcome {
            id: attempt.id,
            commit: attempt.input,
            checks: None,
            verdict: WorkVerdict::Written,
            turn,
            exit: None,
            duration_ms: None,
            reason: None,
        };
        match started {
            Started::Written(commit) => outcome.commit = commit,
            Started::Qa { module, suite } => {
                let cancel = control.cancel.child_token();
                let result = self
                    .observe_check(
                        control,
                        &cancel,
                        diagnose_text(selection, &module, &suite, budget, cancel.clone()),
                    )
                    .await?;
                if result.diagnosis == QaDiagnosis::Passed && work.profile == Profile::Catalog {
                    let cancel = control.cancel.child_token();
                    let report = self
                        .observe_check(
                            control,
                            &cancel,
                            forgecrade_runtime::score_catalog(&module, &suite, cancel.clone()),
                        )
                        .await?
                        .map_err(|error| {
                            tracing::debug!(
                                ?error,
                                "Catalog check did not produce confirmed evidence"
                            );
                            TextError::Qa(QaPhase::Generated)
                        })?;
                    if !report.build
                        || report.pass != 12
                        || report.total != 12
                        || !report.regression
                        || report.suite_id != forgecrade_runtime::catalog_suite_id()
                    {
                        return Err(TextError::Qa(QaPhase::Generated));
                    }
                    tracing::debug!(pass = report.pass, suite_id = %report.suite_id, "Catalog acceptance verified");
                }
                let (verdict, checks, exit) = match result.diagnosis {
                    QaDiagnosis::Passed => (WorkVerdict::Passed, QaChecks::Passed, 0),
                    QaDiagnosis::Logic => (WorkVerdict::Logic, QaChecks::Logic, 1),
                    QaDiagnosis::TestFault => (WorkVerdict::TestFault, QaChecks::TestFault, 1),
                    QaDiagnosis::Inconclusive(phase) => return Err(TextError::Qa(phase)),
                };
                if u128::from(result.duration_ms) > check_budget.as_millis() {
                    return Err(TextError::Qa(QaPhase::Generated));
                }
                outcome.verdict = verdict;
                outcome.checks = Some(checks);
                outcome.exit = Some(exit);
                outcome.duration_ms = Some(result.duration_ms);
            }
            Started::Review { original, suite } => {
                let cancel = control.cancel.child_token();
                let review = self
                    .observe_check(
                        control,
                        &cancel,
                        review_text(selection, &original, &suite, budget, cancel.clone()),
                    )
                    .await?;
                match (veto, review) {
                    (Some(reason), _) => {
                        outcome.verdict = WorkVerdict::Rejected;
                        outcome.reason = Some(reason);
                    }
                    (None, TextReview::Approved) => outcome.verdict = WorkVerdict::Approved,
                    (None, TextReview::Rejected) if !scoped => {
                        outcome.verdict = WorkVerdict::Rejected;
                        outcome.reason = Some(RepairReason::Tests);
                    }
                    (None, TextReview::Rejected) => return Err(TextError::Qa(QaPhase::Generated)),
                    (None, TextReview::Inconclusive) => return Err(TextError::State),
                }
            }
        }
        let owner = Arc::clone(&control.owner);
        let work = Arc::clone(work);
        let token = control.cancel.clone();
        let commit = outcome.commit;
        self.blocking(move |this| {
            let _owner = owner;
            check_deadline(&token, deadline)?;
            this.running(scope)?;
            work.verify_checkout(&attempt, commit)?;
            Ok(())
        })
        .await?;
        self.finish(control, outcome).await
    }

    async fn observe_check<T>(
        &self,
        control: &Control,
        cancel: &CancellationToken,
        action: impl Future<Output = T>,
    ) -> Result<T> {
        let _cancel_on_drop = cancel.clone().drop_guard();
        tokio::pin!(action);
        let scope = control.scope;
        let mut poll = tokio::time::interval(Duration::from_millis(100));
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let authority = tokio::select! {
                result = &mut action => {
                    control.check()?;
                    return Ok(result);
                }
                () = control.cancel.cancelled() => Err(TextError::Stopped),
                _ = poll.tick() => {
                    match control.check() {
                        Ok(()) => self.blocking(move |this| this.running(scope).map(|_| ())).await,
                        Err(error) => Err(error),
                    }
                }
            };
            if let Err(error) = authority {
                // The runtime resolves only after its sandbox has terminated.
                cancel.cancel();
                action.await;
                return Err(error);
            }
        }
    }

    async fn finish(&self, control: &Control, outcome: WorkOutcome) -> Result<()> {
        // Only the journal write may be retried. The worker's effect and proof stay fixed.
        let outcome = Arc::new(outcome);
        for sequence in 1..=12 {
            control.check()?;
            let scope = control.scope;
            let deadline = control.deadline;
            let owner = Arc::clone(&control.owner);
            let token = control.cancel.clone();
            let receipt = Arc::clone(&outcome);
            let result = self
                .blocking(move |this| {
                    let _owner = owner;
                    check_deadline(&token, deadline)?;
                    this.running(scope)?;
                    this.append_step(
                        scope,
                        WorkStep::Finish {
                            outcome: (*receipt).clone(),
                        },
                    )?;
                    Ok(())
                })
                .await;
            if matches!(result, Err(TextError::Journal(StoreError::Busy))) && sequence < 12 {
                tokio::time::sleep(Duration::from_millis(25 * sequence)).await;
                continue;
            }
            return result;
        }
        Err(TextError::Journal(StoreError::Busy))
    }
}
