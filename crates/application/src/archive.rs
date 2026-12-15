//! Historical capture and reconstruction, with no executable session in the restore.
use super::*;
use forgecrade_archive::{self as historical, ArchiveError};
use forgecrade_persistence::BackupSummary;
use sha2::{Digest as _, Sha256};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

const PRIMARY: &str = "forgecrade.sqlite";
const MAX_COMPONENT: u64 = 32 * 1024 * 1024;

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
    /// Capture database and repository history, verified in a scratch directory.
    pub async fn archive_capture(&self) -> Result<SnapshotSummary, AppError> {
        self.blocking(|s| {
            let _controls = forgecrade_platform::FileLease::invoice_controls(s.owner.root(), true)
                .map_err(|_| AppError::Locked)?;
            Ok(historical::capture(s.owner.root(), &mut s.store)?)
        })
        .await
    }

    /// Rebuild the specified history into a new private, inactive directory.
    pub async fn archive_restore(&self, digest: Digest) -> Result<RestoreReport, AppError> {
        self.blocking(move |s| Ok(historical::restore(s.owner.root(), digest, None)?))
            .await
    }

    /// Verify a scratch database without activating the current state or consuming receipts.
    pub fn backup_check_at(root: &Path) -> Result<BackupSummary, AppError> {
        let owner = Instance::acquire(root).map_err(|_| AppError::Locked)?;
        let _controls = forgecrade_platform::FileLease::invoice_controls(owner.root(), true)
            .map_err(|_| AppError::Locked)?;
        let scratch = scratch_directory()?;
        let path = copy_primary(owner.root(), scratch.path())?
            .unwrap_or_else(|| scratch.path().join(PRIMARY));
        let mut store = Store::open(&path)?;
        copy_database(owner.root(), Path::new("invoice.sqlite"), scratch.path())?;
        if fixtures::journal(scratch.path(), &path, &store)? != path {
            return Err(AppError::FullArchiveRequired);
        }
        let backup = store.backup_with_invoice::<invoice::PlanEvent>(invoice::validate_history)?;
        let verified = backup.restore_with_invoice(scratch.path(), invoice::validate_history)?;
        Ok(verified.summary().clone())
    }

    /// Read and validate Invoice history in a verified scratch copy only.
    pub fn invoice_audit_at(root: &Path) -> Result<Vec<invoice::AuditEntry>, AppError> {
        forgecrade_platform::validate_state_directory(root).map_err(|_| AppError::Locked)?;
        let scratch = scratch_directory()?;
        let primary =
            copy_primary(root, scratch.path())?.unwrap_or_else(|| scratch.path().join(PRIMARY));
        copy_database(root, Path::new("invoice.sqlite"), scratch.path())?;
        let store = Store::open(&primary)?;
        let journal = fixtures::journal(scratch.path(), &primary, &store)?;
        invoice::Invoice::open(&journal, scratch.path())
            .and_then(|invoice| invoice.audit())
            .map_err(|_| AppError::Storage)
    }

    /// Capture state through a verified journal copy with the desktop session closed.
    pub fn archive_capture_at(root: &Path) -> Result<SnapshotSummary, AppError> {
        let owner = Instance::acquire(root).map_err(|_| AppError::Locked)?;
        let _controls = forgecrade_platform::FileLease::invoice_controls(owner.root(), true)
            .map_err(|_| AppError::Locked)?;
        let scratch = scratch_directory()?;
        let path = copy_primary(owner.root(), scratch.path())?
            .unwrap_or_else(|| scratch.path().join(PRIMARY));
        let mut store = Store::open(&path)?;
        Ok(historical::capture(owner.root(), &mut store)?)
    }

    /// Restore archived history without opening the active database.
    pub fn archive_restore_at(root: &Path, digest: Digest) -> Result<RestoreReport, AppError> {
        let owner = Instance::acquire(root).map_err(|_| AppError::Locked)?;
        let _controls = forgecrade_platform::FileLease::invoice_controls(owner.root(), true)
            .map_err(|_| AppError::Locked)?;
        Ok(historical::restore(owner.root(), digest, None)?)
    }
}

pub(super) fn inspect_store<T>(
    root: &Path,
    inspect: impl FnOnce(Option<&mut Store>) -> Result<T, AppError>,
) -> Result<T, AppError> {
    forgecrade_platform::validate_state_directory(root).map_err(|_| AppError::Locked)?;
    let scratch = scratch_directory()?;
    match copy_primary(root, scratch.path())? {
        Some(path) => inspect(Some(&mut Store::open(&path)?)),
        None => inspect(None),
    }
}

fn scratch_directory() -> Result<tempfile::TempDir, AppError> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder
        .prefix("forge-maintenance-")
        .tempdir()
        .map_err(|_| AppError::Storage)
}

pub(super) fn regular_present(path: &Path) -> Result<bool, AppError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_file() => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        _ => Err(AppError::Storage),
    }
}

fn copy_primary(root: &Path, scratch: &Path) -> Result<Option<PathBuf>, AppError> {
    let source = receipts::database(root)?;
    let filename = source.file_name().ok_or(AppError::Storage)?;
    copy_database(root, Path::new(filename), scratch)
}

// SQLite can recover or migrate the private copy, including committed WAL bytes.
// Recheck all raw components before opening the
// copy so external changes cannot silently mix histories.
fn copy_database(root: &Path, name: &Path, scratch: &Path) -> Result<Option<PathBuf>, AppError> {
    let filename = name.to_str().ok_or(AppError::Storage)?;
    let mut components = Vec::new();
    for suffix in ["", "-wal", "-journal"] {
        let filename = format!("{filename}{suffix}");
        let source = root.join(&filename);
        let bytes = snapshot_bytes(&source)?;
        if suffix.is_empty() && bytes.is_none() {
            return Ok(None);
        }
        let digest = if let Some(bytes) = bytes {
            let hash = Sha256::digest(&bytes);
            fs::write(scratch.join(&filename), bytes).map_err(|_| AppError::Storage)?;
            Some(hash)
        } else {
            None
        };
        components.push((source, digest));
    }
    for (source, expected) in components {
        let seen = snapshot_bytes(&source)?.map(Sha256::digest);
        if seen != expected {
            return Err(AppError::Busy);
        }
    }
    Ok(Some(scratch.join(name)))
}

fn snapshot_bytes(path: &Path) -> Result<Option<Vec<u8>>, AppError> {
    if !regular_present(path)? {
        return Ok(None);
    }
    let file = File::open(path).map_err(|_| AppError::Storage)?;
    let meta = file.metadata().map_err(|_| AppError::Storage)?;
    if !meta.is_file() || meta.len() > MAX_COMPONENT {
        return Err(AppError::Storage);
    }
    let mut bytes = Vec::new();
    file.take(MAX_COMPONENT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| AppError::Storage)?;
    if u64::try_from(bytes.len()) != Ok(meta.len()) {
        return Err(AppError::Busy);
    }
    Ok(Some(bytes))
}
