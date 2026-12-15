//! Register, execute and reconcile the bounded Atlas Toy task.
//!
//! The single fixture uses a private Git worktree and a deterministic peer.
//! It never executes a repository file or dispatches work to a real provider.

#![forbid(unsafe_code)]

mod fixture;

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use forgecrade_domain::Sha;
use forgecrade_persistence::{
    Append, AuditActor, FixtureChoice, Store, StoreError, TaskCommand, TaskEvent, TaskFailure,
    TaskGate, TaskRuntime, TaskState, TaskTransition,
};

use fixture::{Fixture, Receipt};

/// Errors at the local Atlas Toy boundary.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TaskError {
    /// The local fixture journal could not be read or advanced.
    #[error("Atlas Toy journal unavailable")]
    Store(#[from] StoreError),
    /// The fixture's original checkout, exact SHA or worktree failed verification.
    #[error("Atlas Toy repository could not be verified")]
    Git(#[from] forgecrade_git::GitError),
    /// Filesystem operation failed.
    #[error("Atlas Toy fixture storage unavailable")]
    Io(#[from] std::io::Error),
    /// The local receipt did not decode.
    #[error("Atlas Toy receipt is invalid")]
    Receipt(#[from] serde_json::Error),
    /// A fixed Git operation could not complete within its bounds.
    #[error("Atlas Toy Git operation could not be verified")]
    Command,
    /// A concurrent operator holds the private task owner lock.
    #[error("Atlas Toy is busy")]
    Busy,
    /// The supplied command is incompatible with current state.
    #[error("Atlas Toy request no longer matches the recorded state")]
    Stale,
    /// Platform or configured provider cannot enforce fixture isolation.
    #[error("Atlas Toy execution is unavailable in this environment")]
    Unavailable,
}

type Result<T> = std::result::Result<T, TaskError>;

/// Coordinates the synthetic task and its one durable dispatch reservation.
#[derive(Debug, Clone)]
pub struct TaskService {
    root: PathBuf,
}

impl TaskService {
    /// Bind the task service to its private state root, using the legacy directory layout.
    ///
    /// The supplied path must be absolute. Its parent must already exist when
    /// provisioning the fixture. Reading the journal does not touch this path.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Whether this host can open the private fixture and run its fixed Git checks.
    ///
    /// Imported journal history remains readable independently of this capability.
    pub fn execution_available() -> bool {
        Fixture::require_supported().is_ok()
    }

    /// Read historical task activity without opening its checkout or runtime.
    ///
    /// # Errors
    ///
    /// Returns journal validation or storage failures.
    pub fn read(&self, store: &Store) -> Result<TaskState> {
        store.task_state().map_err(Into::into)
    }

    /// Record a registration, exact start request or exact review decision.
    ///
    /// A queued request dispatches separately during recovery. The journal
    /// records approval of the fixture result without modifying Git.
    ///
    /// # Errors
    ///
    /// Returns an error when the command or its authority is stale, or the
    /// required storage boundary fails verification.
    pub fn command(
        &self,
        store: &mut Store,
        command: &TaskCommand<'_>,
    ) -> Result<Append<TaskState>> {
        self.command_with_clock(store, command, now)
    }

    fn command_with_clock(
        &self,
        store: &mut Store,
        command: &TaskCommand<'_>,
        clock: impl Fn() -> Result<u64>,
    ) -> Result<Append<TaskState>> {
        // Retrying a verified prior command is observation-only, even if its old
        // worktree has subsequently changed. The write transaction rechecks the key.
        if let Some(state) = store.replayed_task_command(command)? {
            return Ok(Append::Replayed(state));
        }

        let fixture = Fixture::new(&self.root);
        let _owner = fixture.lock()?;
        if let Some(state) = store.replayed_task_command(command)? {
            return Ok(Append::Replayed(state));
        }
        let state = self.read(store)?;
        let transition = match command {
            TaskCommand::Register { .. } => {
                if !state.events.is_empty() {
                    return Err(TaskError::Stale);
                }
                let base_sha = fixture.provision()?;
                TaskTransition::Registered {
                    base_sha,
                    runtime: TaskRuntime::Fixture,
                }
            }
            TaskCommand::Start { base_sha, .. } => {
                let base = active_base(&state)?.ok_or(TaskError::Stale)?;
                if base != *base_sha
                    || !matches!(last(&state), Some(TaskTransition::Registered { .. }))
                {
                    return Err(TaskError::Stale);
                }
                fixture.assert_ready(base)?;
                TaskTransition::Queued
            }
            TaskCommand::Decide { gate, choice, .. } => {
                active_base(&state)?.ok_or(TaskError::Stale)?;
                validate_decision(&state, gate, clock()?)?;
                let valid = valid_evidence(&fixture, &state);
                validate_decision(&state, gate, clock()?)?;
                if !valid {
                    TaskTransition::Invalidated
                } else {
                    match choice {
                        FixtureChoice::Approve => TaskTransition::Approved {
                            approval_id: gate.id,
                            actor: AuditActor::LocalReviewer,
                        },
                        FixtureChoice::Reject => TaskTransition::Rejected {
                            approval_id: gate.id,
                            actor: AuditActor::LocalReviewer,
                        },
                    }
                }
            }
        };
        let at = clock()?;
        store
            .task_command(command, at, |_| Ok(transition))
            .map_err(Into::into)
    }

    /// Claim one queued dispatch and deliver it to the private synthetic worktree.
    ///
    /// An uncertain outcome retains the permanent dispatch claim. Recovery
    /// observes the receipt and never resubmits that claim.
    ///
    /// # Errors
    ///
    /// Returns an error if the journal cannot advance or the profile is unavailable.
    pub fn dispatch(&self, store: &mut Store) -> Result<()> {
        self.dispatch_with_clock(store, &now)
    }

    fn dispatch_with_clock(
        &self,
        store: &mut Store,
        clock: &impl Fn() -> Result<u64>,
    ) -> Result<()> {
        let state = self.read(store)?;
        if !matches!(last(&state), Some(TaskTransition::Queued)) {
            return Ok(());
        }
        let Some(base) = active_base(&state)? else {
            return Ok(());
        };
        let fixture = Fixture::new(&self.root);
        let _owner = fixture.lock()?;
        if store
            .advance_task(sequence(&state), clock()?, TaskTransition::Dispatched)?
            .is_some()
        {
            // A failure here may have happened after the effect. Do not retry.
            let _submission = fixture.submit(base);
        }
        Ok(())
    }

    /// Observe the task and reconcile a verified receipt after interruption.
    ///
    /// A disconnected dispatch without evidence pauses. A local check has no
    /// external effects and can be safely repeated from the testing state.
    ///
    /// # Errors
    ///
    /// Returns an error if the journal cannot be verified or an imported runtime
    /// cannot safely be recovered by the desktop fixture.
    pub fn recover(&self, store: &mut Store) -> Result<TaskState> {
        self.recover_with_clock(store, now)
    }

    fn recover_with_clock(
        &self,
        store: &mut Store,
        clock: impl Fn() -> Result<u64>,
    ) -> Result<TaskState> {
        self.dispatch_with_clock(store, &clock)?;
        let mut state = self.read(store)?;
        if !matches!(
            last(&state),
            Some(
                TaskTransition::Dispatched
                    | TaskTransition::Paused
                    | TaskTransition::Testing { .. }
                    | TaskTransition::AwaitingApproval { .. }
            )
        ) {
            return Ok(state);
        }
        let Some(base) = active_base(&state)? else {
            return Ok(state);
        };
        Fixture::require_supported()?;
        let fixture = Fixture::new(&self.root);
        if matches!(last(&state), Some(TaskTransition::AwaitingApproval { .. })) {
            if !valid_evidence(&fixture, &state) {
                store.advance_task(sequence(&state), clock()?, TaskTransition::Invalidated)?;
            }
            return self.read(store);
        }

        // A second observer may have paused while our dispatch was still running.
        // Retry observing once against the newer sequence. The dispatch stays claimed.
        for round in 0..2 {
            match last(&state) {
                Some(TaskTransition::Dispatched | TaskTransition::Paused) => {}
                _ if round == 0 => break,
                _ => return Ok(state),
            }
            let receipt = fixture.inspect(base).ok();
            let next = match receipt {
                Some(Receipt { binding, .. }) => TaskTransition::Testing { binding },
                None if matches!(last(&state), Some(TaskTransition::Paused)) => {
                    return self.read(store);
                }
                None => TaskTransition::Paused,
            };
            if let Some(updated) = store.advance_task(sequence(&state), clock()?, next)? {
                state = updated;
                break;
            }
            state = self.read(store)?;
            if round == 1 {
                return Ok(state);
            }
        }

        if let Some(TaskTransition::Testing { binding }) = last(&state) {
            let at;
            let transition = if fixture.test(base, binding).is_err() {
                at = clock()?;
                TaskTransition::Failed {
                    reason: TaskFailure::Tests,
                }
            } else if let Ok(diff) = fixture.confirm_diff(base, binding) {
                at = clock()?;
                TaskTransition::AwaitingApproval {
                    gate: TaskGate::from_diff(base, &diff, at)?,
                    diff,
                }
            } else {
                at = clock()?;
                TaskTransition::Failed {
                    reason: TaskFailure::Isolation,
                }
            };
            store.advance_task(sequence(&state), at, transition)?;
        }
        self.read(store)
    }
}

fn sequence(state: &TaskState) -> u64 {
    state.events.last().map_or(0, |event| event.sequence)
}

fn last(state: &TaskState) -> Option<&TaskTransition> {
    state.events.last().map(|event| &event.transition)
}

fn active_base(state: &TaskState) -> Result<Option<Sha>> {
    match state.events.first().map(|event| &event.transition) {
        None => Ok(None),
        Some(TaskTransition::Registered {
            base_sha,
            runtime: TaskRuntime::Fixture,
        }) => Ok(Some(*base_sha)),
        _ => Err(TaskError::Unavailable),
    }
}

fn validate_decision(state: &TaskState, supplied: &TaskGate, now: u64) -> Result<()> {
    match state.events.last() {
        Some(TaskEvent {
            at,
            transition: TaskTransition::AwaitingApproval { gate, .. },
            ..
        }) if gate == supplied && now >= *at && now < gate.expires_at => Ok(()),
        _ => Err(TaskError::Stale),
    }
}

fn valid_evidence(fixture: &Fixture<'_>, state: &TaskState) -> bool {
    let Some(TaskTransition::AwaitingApproval { gate, diff }) = last(state) else {
        return false;
    };
    state
        .events
        .iter()
        .find_map(|event| match &event.transition {
            TaskTransition::Testing { binding } => Some(binding),
            _ => None,
        })
        .is_some_and(|binding| {
            fixture
                .confirm_diff(gate.base_sha, binding)
                .is_ok_and(|observed| observed == *diff)
        })
}

fn now() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| u64::try_from(duration.as_millis()).ok())
        .ok_or(TaskError::Stale)
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn exact_expiry_and_backward_clock_never_accept_a_decision() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let mut store = Store::open(&root.join("fixture.sqlite")).unwrap();
        let service = TaskService::new(root.join("toy"));
        let ready = service
            .command_with_clock(
                &mut store,
                &TaskCommand::Register {
                    key: "registration",
                },
                || Ok(400),
            )
            .unwrap()
            .into_value();
        let Some(TaskTransition::Registered { base_sha, .. }) = last(&ready) else {
            panic!("registration event missing")
        };
        service
            .command_with_clock(
                &mut store,
                &TaskCommand::Start {
                    key: "start",
                    base_sha: *base_sha,
                },
                || Ok(401),
            )
            .unwrap();
        let awaiting = service.recover_with_clock(&mut store, || Ok(402)).unwrap();
        let Some(TaskTransition::AwaitingApproval { gate, .. }) = last(&awaiting) else {
            panic!("gate missing")
        };
        let request = TaskCommand::Decide {
            key: "reject",
            gate,
            choice: FixtureChoice::Reject,
        };
        for time in [401, gate.expires_at] {
            assert!(matches!(
                service.command_with_clock(&mut store, &request, || Ok(time)),
                Err(TaskError::Stale)
            ));
        }
        assert_eq!(service.read(&store).unwrap(), awaiting);
        let rejected = service
            .command_with_clock(&mut store, &request, || Ok(gate.expires_at - 1))
            .unwrap()
            .into_value();
        assert!(
            matches!(last(&rejected), Some(TaskTransition::Rejected { approval_id, .. }) if *approval_id == gate.id)
        );
    }
}
