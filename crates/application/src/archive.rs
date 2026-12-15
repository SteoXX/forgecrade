//! Historical capture and reconstruction, with no executable session in the restore.
use super::*;
use forgecrade_archive::{self as archive, ArchiveError};

impl From<ArchiveError> for AppError {
    fn from(error: ArchiveError) -> Self {
        match error {
            ArchiveError::Busy => Self::Busy,
            ArchiveError::Store(err) => err.into(),
            ArchiveError::Git(_) => Self::Git,
            _ => Self::Storage,
        }
    }
}

impl Client {
    /// Rebuilds the primary SQLite journal in a disposable private directory and returns its inventory.
    pub async fn backup_check(&self) -> Result<forgecrade_persistence::BackupSummary, AppError> {
        self.blocking(|state| {
            let backup = state
                .store
                .backup_with_invoice::<invoice::PlanEvent>(invoice::validate_history)?;
            let verified =
                backup.restore_with_invoice(state.owner.root(), invoice::validate_history)?;
            Ok(verified.summary().clone())
        })
        .await
    }

    /// Capture database and repository history, verified in a scratch directory.
    pub async fn archive_capture(&self) -> Result<SnapshotSummary, AppError> {
        self.blocking(|s| Ok(archive::capture(s.owner.root(), &mut s.store)?))
            .await
    }

    /// Rebuild the specified history into a new private, inactive directory.
    pub async fn archive_restore(&self, digest: Digest) -> Result<RestoreReport, AppError> {
        self.blocking(move |s| Ok(archive::restore(s.owner.root(), digest, None)?))
            .await
    }
}
