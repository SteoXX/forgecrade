//! Operations on the independently journaled Minutes fixture.
use super::*;
use forgecrade_minutes::{Minutes, MinutesError};

impl From<MinutesError> for AppError {
    fn from(error: MinutesError) -> Self {
        match error {
            MinutesError::Busy => Self::Busy,
            MinutesError::Stale => Self::Stale,
            MinutesError::Git(_) => Self::Git,
            MinutesError::Interrupted => Self::Uncertain,
            _ => Self::Storage,
        }
    }
}

impl Client {
    async fn minutes(&self) -> Result<Minutes, AppError> {
        self.blocking(|s| match &s.rebound_minutes {
            Some(fixture) => Ok(fixture.clone()),
            None => Ok(Minutes::open(&s.owner.root().join("minutes"))?),
        })
        .await
    }

    /// Explicitly bind one original legacy gate for this active session only.
    pub async fn minutes_reassociate(
        &self,
        project: MinutesProject,
    ) -> Result<MinutesView, AppError> {
        self.blocking(move |s| {
            if !s.checks_available {
                return Err(AppError::Unavailable);
            }
            let fixture = Minutes::open(&s.owner.root().join("minutes"))?.reassociate(project)?;
            let view = fixture.view();
            if view.gate.is_none() {
                return Err(AppError::Stale);
            }
            s.rebound_minutes = Some(fixture);
            Ok(view)
        })
        .await
    }

    /// Inspect historical or current fixture evidence.
    pub async fn minutes_view(&self) -> Result<MinutesView, AppError> {
        let fixture = self.minutes().await?;
        tokio::task::spawn_blocking(move || fixture.view())
            .await
            .map_err(|_| AppError::Storage)
    }

    /// Provision a dedicated Minutes repository.
    pub async fn minutes_register(&self) -> Result<MinutesView, AppError> {
        let fixture = self.minutes().await?;
        tokio::task::spawn_blocking(move || fixture.register())
            .await
            .map_err(|_| AppError::Uncertain)?
            .map_err(Into::into)
    }

    /// Run the deterministic local scenario once.
    pub async fn minutes_start(&self, project: MinutesProject) -> Result<MinutesView, AppError> {
        if self.cancellation.is_cancelled() || !self.blocking(|s| Ok(s.checks_available)).await? {
            return Err(AppError::Unavailable);
        }
        Ok(self
            .minutes()
            .await?
            .start(project, self.cancellation.child_token())
            .await?)
    }

    /// Explicit consent for the two confined Minutes turns. Never uses an account.
    pub async fn minutes_offline(
        &self,
        project: MinutesProject,
        bundle: std::path::PathBuf,
    ) -> Result<MinutesView, AppError> {
        self.minutes_offline_writer(project, bundle, forgecrade_t3::MinutesWriter::default())
            .await
    }

    /// Explicit authorization with a selected synthetic author.
    pub async fn minutes_offline_writer(
        &self,
        project: MinutesProject,
        bundle: std::path::PathBuf,
        writer: forgecrade_t3::MinutesWriter,
    ) -> Result<MinutesView, AppError> {
        if self.cancellation.is_cancelled() || !self.blocking(|s| Ok(s.checks_available)).await? {
            return Err(AppError::Unavailable);
        }
        Ok(self
            .minutes()
            .await?
            .with_writer(writer)
            .start_offline(project, bundle, self.cancellation.child_token())
            .await?)
    }

    /// Apply a decision only to the exact candidate being reviewed.
    pub async fn minutes_decide(
        &self,
        gate: MinutesGate,
        choice: Choice,
    ) -> Result<MinutesView, AppError> {
        if choice == Choice::Approve
            && !self.blocking(|s| Ok(s.checks_available)).await?
            && self.minutes_view().await?.status != MinutesStatus::Delivered
        {
            return Err(AppError::Unavailable);
        }
        Ok(self
            .minutes()
            .await?
            .decide(gate, choice, self.cancellation.child_token())
            .await?)
    }
}
