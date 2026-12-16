//! Isolated, single-task Atlas Toy profile.
use super::*;
use forgecrade_persistence::TaskCommand;
use forgecrade_task::{TaskError, TaskService};

impl From<TaskError> for AppError {
    fn from(error: TaskError) -> Self {
        match error {
            TaskError::Busy => Self::Busy,
            TaskError::Stale => Self::Stale,
            TaskError::Store(err) => err.into(),
            TaskError::Git(_) => Self::Git,
            TaskError::Unavailable => Self::Unavailable,
            _ => Self::Uncertain,
        }
    }
}

impl Session {
    fn task(&self) -> TaskService {
        TaskService::new(self.owner.root().join("toy"))
    }
}

impl Client {
    /// Read Atlas without reconciling or claiming any work for the Inbox.
    pub async fn task_snapshot(&self) -> Result<TaskState, AppError> {
        self.blocking(|s| Ok(s.task().read(&s.store)?)).await
    }

    /// Observe the local task or display historical external activity without dispatch.
    pub async fn task_view(&self) -> Result<TaskState, AppError> {
        self.blocking(|s| {
            let service = s.task();
            let state = service.read(&s.store)?;
            if matches!(
                state.events.first().map(|e| &e.transition),
                Some(TaskTransition::Registered {
                    runtime: TaskRuntime::Fixture,
                    ..
                })
            ) && TaskService::execution_available()
            {
                return Ok(service.recover(&mut s.store)?);
            }
            Ok(state)
        })
        .await
    }

    /// Provision the private Atlas Toy worktree.
    pub async fn task_register(&self) -> Result<TaskState, AppError> {
        self.blocking(|s| {
            let key = "desktop-atlas-register";
            Ok(s.task()
                .command(&mut s.store, &TaskCommand::Register { key })?
                .into_value())
        })
        .await
    }

    /// Authorize the exact registered base once.
    pub async fn task_start(&self, base_sha: Sha) -> Result<TaskState, AppError> {
        self.blocking(move |s| {
            let service = s.task();
            let key = format!("desktop-atlas-start-{base_sha}");
            service.command(
                &mut s.store,
                &TaskCommand::Start {
                    key: &key,
                    base_sha,
                },
            )?;
            Ok(service.recover(&mut s.store)?)
        })
        .await
    }

    /// Record a candidate-bound decision without modifying the registered checkout.
    pub async fn task_decide(
        &self,
        gate: TaskGate,
        choice: FixtureChoice,
    ) -> Result<TaskState, AppError> {
        self.blocking(move |s| {
            let key = format!("desktop-atlas-decision-{}", gate.id);
            Ok(s.task()
                .command(
                    &mut s.store,
                    &TaskCommand::Decide {
                        key: &key,
                        gate: &gate,
                        choice,
                    },
                )?
                .into_value())
        })
        .await
    }
}
