use std::{io::ErrorKind, path::PathBuf, time::Duration};

use forgecrade_application::{
    AppError, Command, IntakeRequest, IntakeRun, IntakeStatus, Priority, Profile, Snapshot,
};
use forgecrade_platform::Instance;
use tokio::time::Instant;

use crate::{
    Audit, BASE, BRANCH, CHECK_CRITERIA, CHECK_REQUEST, Pilot, PilotError, Result, Status, binding,
    require_supported,
};

pub(super) fn is_standalone_trial(run: &IntakeRun) -> bool {
    run.request.request == CHECK_REQUEST && run.request.criteria == CHECK_CRITERIA
}

impl Pilot {
    /// Authorizes the fixed Test check on the pinned synthetic Pilot base.
    ///
    /// An existing standalone trial is observed by its durable state. Retrying
    /// after a result or interruption does not start another run.
    pub async fn check(&self) -> Result<Snapshot> {
        let mut snapshot = self.execute(Command::Refresh).await?;
        if !snapshot.checks_available && snapshot.projects.is_empty() {
            return Err(PilotError::Unavailable);
        }
        if snapshot.projects.is_empty() {
            snapshot = self
                .execute(Command::Register(self.verify().await?.repo))
                .await?;
        }
        let view = snapshot.selected.as_ref().ok_or(PilotError::Stale)?;
        let mut trials = view.runs.iter().filter(|run| is_standalone_trial(run));
        if let Some(run) = trials.next() {
            if trials.next().is_some() {
                return Err(PilotError::Evidence);
            }
            return match run.status {
                IntakeStatus::Ready if snapshot.checks_available => {
                    self.execute_for(view, Command::Authorize(run.id)).await
                }
                IntakeStatus::Ready => Err(PilotError::Unavailable),
                IntakeStatus::Checking => Err(PilotError::Busy),
                _ if run.result.is_some() => Ok(snapshot),
                _ => Err(PilotError::Stale),
            };
        }
        if !snapshot.checks_available {
            return Err(PilotError::Unavailable);
        }
        if view.profile != Profile::Test {
            snapshot = self
                .execute_for(view, Command::Configure(Profile::Test))
                .await?;
        }
        let view = snapshot.selected.as_ref().ok_or(PilotError::Stale)?;
        let started = self
            .execute_for(
                view,
                Command::Start(IntakeRequest {
                    branch: BRANCH.parse()?,
                    sha: BASE.parse()?,
                    profile: Profile::Test,
                    request: CHECK_REQUEST.to_owned(),
                    criteria: CHECK_CRITERIA.to_owned(),
                    question: String::new(),
                    priority: Priority::Normal,
                    seconds: 15,
                }),
            )
            .await?;
        let view = started.selected.as_ref().ok_or(PilotError::Stale)?;
        let run = view
            .runs
            .iter()
            .find(|run| is_standalone_trial(run))
            .ok_or(PilotError::Evidence)?;
        self.execute_for(view, Command::Authorize(run.id)).await
    }

    /// Waits up to 30 seconds for the current operator to release the Pilot.
    ///
    /// Once the owner has finished, return the redacted audit. If an abandoned
    /// check remains, normal application recovery reconciles its receipt or
    /// records interruption. Draining never authorizes or restarts a check.
    pub async fn drain(root: PathBuf) -> Result<Audit> {
        require_supported()?;
        let root = std::path::absolute(root)?;
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let path = root.clone();
            let audited = tokio::task::spawn_blocking(move || {
                let paths = binding(&path)?;
                if paths.app != path.join("state") {
                    return Err(PilotError::Unavailable);
                }
                let _owner = match Instance::acquire(&paths.app) {
                    Ok(owner) => owner,
                    Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(None),
                    Err(error) => return Err(PilotError::Io(error)),
                };
                Pilot::audit(&path).map(Some)
            })
            .await??;
            if let Some(audit) = audited {
                if !audit
                    .runs
                    .iter()
                    .any(|r| r.status == Status::Intake(IntakeStatus::Checking))
                {
                    return Ok(audit);
                }
                // Owner-free recovery uses the same durable receipt protocol as
                // reopening the application after an interrupted process.
                match Self::open(root.clone()).await {
                    Ok(pilot) => {
                        let path = pilot.root.clone();
                        return tokio::task::spawn_blocking(move || {
                            let _owner = pilot;
                            Pilot::audit(&path)
                        })
                        .await?;
                    }
                    Err(PilotError::Application(AppError::Locked)) => {}
                    Err(error) => return Err(error),
                }
            }
            if Instant::now() >= deadline {
                return Err(PilotError::Busy);
            }
            tokio::time::sleep_until(deadline.min(Instant::now() + Duration::from_millis(100)))
                .await;
        }
    }
}
