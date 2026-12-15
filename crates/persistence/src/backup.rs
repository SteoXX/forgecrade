use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, TransactionBehavior, backup::Backup as SqliteBackup};
use serde::de::DeserializeOwned;
use sha2::{Digest as _, Sha256};
use tempfile::{NamedTempFile, TempDir};

use crate::invoice::{invoice_empty, read_invoice};
use crate::{
    SCHEMA_VERSION, Store, StoreError, connect, fixture_run, project, schema, task, valid_hex,
};

const MAX_SNAPSHOT_BYTES: u64 = 32 * 1024 * 1024;

/// Verified inventory of a standalone SQLite snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSummary {
    /// Shared SQLite schema version.
    pub schema_version: u32,
    /// Number of registered projects.
    pub projects: usize,
    /// Number of recorded fixture runs.
    pub fixture_runs: u64,
    /// Number of M2 task events.
    pub task_events: usize,
    /// Number of Invoice journal events.
    pub invoice_events: u64,
    /// Exact size of the standalone database in bytes.
    pub bytes: u64,
    /// SHA-256 of the standalone database file, as lowercase hex.
    pub sha256: String,
}

/// A SQLite snapshot owned by an isolated temporary directory.
///
/// Dropping the handle deletes its temporary copy. Use the save method to
/// preserve an independent verified snapshot.
pub struct Backup {
    _directory: TempDir,
    file: PathBuf,
    summary: BackupSummary,
}

/// A verified, isolated restore. Dropping it removes the scratch directory.
pub struct RestoredBackup {
    _directory: TempDir,
    file: PathBuf,
    summary: BackupSummary,
}

impl Store {
    /// Takes an independent private snapshot including the committed WAL.
    ///
    /// For a database that contains Invoice events, use the backup_with_invoice
    /// method to validate its state machine too.
    pub fn backup(&mut self) -> Result<Backup, StoreError> {
        self.backup_using(invoice_empty)
    }

    /// Takes a snapshot and validates all recorded Invoice events with the supplied replay.
    pub fn backup_with_invoice<E: DeserializeOwned>(
        &mut self,
        replay: impl Fn(&[E]) -> Result<(), StoreError>,
    ) -> Result<Backup, StoreError> {
        self.backup_using(|db| replay(&read_invoice(db)?))
    }

    fn backup_using(
        &mut self,
        validate_invoice: impl Fn(&Connection) -> Result<(), StoreError>,
    ) -> Result<Backup, StoreError> {
        let directory = tempfile::Builder::new().prefix("forge-backup-").tempdir()?;
        let file = directory.path().join("snapshot.sqlite");
        let placeholder = private_file(&file)?;
        drop(placeholder);

        // A separate reader includes the WAL. Taking this write reservation
        // prevents any writer from changing the source during validation/copy.
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let expected = inspect(&tx, &validate_invoice)?;
        let source = connect(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        {
            let mut destination = connect(&file, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
            let backup = SqliteBackup::new(&source, &mut destination)?;
            if !matches!(backup.step(-1)?, rusqlite::backup::StepResult::Done) {
                return Err(StoreError::Busy);
            }
            drop(backup);
            // The archive must be standalone even if the source uses WAL.
            destination.pragma_update(None, "journal_mode", "DELETE")?;
            let journal: String =
                destination.pragma_query_value(None, "journal_mode", |r| r.get(0))?;
            if journal != "delete" {
                return Err(StoreError::Invalid("snapshot requires a dependent journal"));
            }
        }
        tx.commit()?;
        let actual = inspect_file(&file, &validate_invoice)?;
        if expected != actual {
            return Err(StoreError::Invalid("snapshot inventory mismatch"));
        }
        OpenOptions::new().write(true).open(&file)?.sync_all()?;
        let (sha256, bytes) = verify_bytes(&file, io::sink())?;
        let summary = make_summary(actual, sha256, bytes);
        Ok(Backup {
            _directory: directory,
            file,
            summary,
        })
    }
}

impl Backup {
    /// Returns the private temporary database path.
    pub fn path(&self) -> &Path {
        &self.file
    }

    /// Returns the inventory and digest verified at snapshot creation.
    pub fn summary(&self) -> &BackupSummary {
        &self.summary
    }

    /// Saves the independently usable SQLite snapshot to a new file.
    ///
    /// The destination must be absent. The snapshot is staged in its parent
    /// directory and checked before it becomes visible.
    pub fn save(&self, destination: &Path) -> Result<(), StoreError> {
        let parent = destination
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut staging = NamedTempFile::new_in(parent)?;
        let (sha256, bytes) = verify_bytes(self.path(), staging.as_file_mut())?;
        validate_receipt(&self.summary, &sha256, bytes)?;
        staging.as_file().sync_all()?;
        staging
            .persist_noclobber(destination)
            .map_err(|error| error.error)?;
        #[cfg(unix)]
        File::open(parent)?.sync_all()?;
        Ok(())
    }

    /// Restores a validated copy in a fresh private directory under the given parent.
    pub fn restore_in(&self, parent: &Path) -> Result<RestoredBackup, StoreError> {
        self.restore_using(parent, invoice_empty)
    }

    /// Restores a snapshot and replays its Invoice history with the supplied validator.
    pub fn restore_with_invoice<E: DeserializeOwned>(
        &self,
        parent: &Path,
        replay: impl Fn(&[E]) -> Result<(), StoreError>,
    ) -> Result<RestoredBackup, StoreError> {
        self.restore_using(parent, |db| replay(&read_invoice(db)?))
    }

    fn restore_using(
        &self,
        parent: &Path,
        validate_invoice: impl Fn(&Connection) -> Result<(), StoreError>,
    ) -> Result<RestoredBackup, StoreError> {
        let copy = restore(self.path(), &self.summary.sha256, parent, validate_invoice)?;
        if copy.summary != self.summary {
            return Err(StoreError::Invalid("restored inventory differs"));
        }
        Ok(copy)
    }
}

impl RestoredBackup {
    /// Returns the restored standalone copy.
    pub fn path(&self) -> &Path {
        &self.file
    }

    /// Returns the restored copy's verified inventory.
    pub fn summary(&self) -> &BackupSummary {
        &self.summary
    }
}

/// Restores a saved snapshot after checking the expected SHA-256 against its bytes.
///
/// The copy is independent of the source and lives in a newly-created private
/// directory. Invoice-bearing snapshots require the restore_snapshot_with_invoice
/// function.
pub fn restore_snapshot(
    source: &Path,
    expected_sha256: &str,
    parent: &Path,
) -> Result<RestoredBackup, StoreError> {
    restore(source, expected_sha256, parent, invoice_empty)
}

/// Restores a saved snapshot and validates its recorded Invoice state.
pub fn restore_snapshot_with_invoice<E: DeserializeOwned>(
    source: &Path,
    expected_sha256: &str,
    parent: &Path,
    replay: impl Fn(&[E]) -> Result<(), StoreError>,
) -> Result<RestoredBackup, StoreError> {
    restore(source, expected_sha256, parent, |db| {
        replay(&read_invoice(db)?)
    })
}

fn restore(
    source: &Path,
    expected_sha256: &str,
    parent: &Path,
    validate_invoice: impl Fn(&Connection) -> Result<(), StoreError>,
) -> Result<RestoredBackup, StoreError> {
    if !valid_hex(expected_sha256, 64) {
        return Err(StoreError::Conflict("invalid snapshot SHA-256"));
    }
    let directory = tempfile::Builder::new()
        .prefix("forge-restore-")
        .tempdir_in(parent)?;
    let file = directory.path().join("state.sqlite");
    let mut target = private_file(&file)?;
    let (sha256, bytes) = verify_bytes(source, &mut target)?;
    if sha256 != expected_sha256 {
        return Err(StoreError::Invalid("snapshot checksum mismatch"));
    }
    target.sync_all()?;
    drop(target);

    let inventory = inspect_file(&file, validate_invoice)?;
    let summary = make_summary(inventory, sha256, bytes);
    Ok(RestoredBackup {
        _directory: directory,
        file,
        summary,
    })
}

#[derive(PartialEq, Eq)]
struct Inventory {
    schema: u32,
    projects: usize,
    runs: u64,
    task: usize,
    invoice: u64,
}

fn inspect_file(
    file: &Path,
    validate_invoice: impl Fn(&Connection) -> Result<(), StoreError>,
) -> Result<Inventory, StoreError> {
    let source = connect(file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    inspect(&source, validate_invoice)
}

fn inspect(
    db: &Connection,
    validate_invoice: impl Fn(&Connection) -> Result<(), StoreError>,
) -> Result<Inventory, StoreError> {
    let schema = schema::version(db)?;
    if schema != SCHEMA_VERSION {
        return Err(StoreError::UnsupportedSchema(i64::from(schema)));
    }
    schema::desktop_version(db)?;
    let integrity: String = db.pragma_query_value(None, "integrity_check", |row| row.get(0))?;
    let foreign_rows = db.prepare("PRAGMA foreign_key_check")?.exists([])?;
    if integrity != "ok" || foreign_rows {
        return Err(StoreError::Invalid("SQLite integrity check"));
    }
    let projects = project::validate_journals(db)?;
    let runs = fixture_run::validate_journals(db)?;
    let task = task::read_task(db)?.events.len();
    validate_invoice(db)?;
    let invoice =
        crate::sql_uint(db.query_row("SELECT count(*) FROM plan_events", [], |row| row.get(0))?)?;
    Ok(Inventory {
        schema,
        projects,
        runs,
        task,
        invoice,
    })
}

fn make_summary(inventory: Inventory, sha256: String, bytes: u64) -> BackupSummary {
    BackupSummary {
        schema_version: inventory.schema,
        projects: inventory.projects,
        fixture_runs: inventory.runs,
        task_events: inventory.task,
        invoice_events: inventory.invoice,
        bytes,
        sha256,
    }
}

fn validate_receipt(summary: &BackupSummary, sha256: &str, bytes: u64) -> Result<(), StoreError> {
    if summary.sha256 != sha256 || summary.bytes != bytes {
        return Err(StoreError::Invalid("snapshot checksum mismatch"));
    }
    Ok(())
}

fn private_file(path: &Path) -> Result<File, StoreError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    Ok(options.open(path)?)
}

fn verify_bytes(path: &Path, mut output: impl Write) -> Result<(String, u64), StoreError> {
    let observed = std::fs::symlink_metadata(path)?;
    if !observed.file_type().is_file() || observed.len() > MAX_SNAPSHOT_BYTES {
        return Err(StoreError::Invalid("snapshot file or size"));
    }
    let mut input = File::open(path)?;
    let opened = input.metadata()?;
    if !opened.is_file() || !(1..=MAX_SNAPSHOT_BYTES).contains(&opened.len()) {
        return Err(StoreError::Invalid("snapshot file or size"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened.nlink() != 1 || opened.dev() != observed.dev() || opened.ino() != observed.ino() {
            return Err(StoreError::Invalid("snapshot file identity changed"));
        }
    }
    let mut hash = Sha256::new();
    let mut buffer = [0; 8192];
    let mut bytes = 0;
    loop {
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        bytes += u64::try_from(read).map_err(|_| StoreError::Invalid("snapshot file size"))?;
        if bytes > MAX_SNAPSHOT_BYTES {
            return Err(StoreError::Invalid("snapshot exceeded size limit"));
        }
        hash.update(&buffer[..read]);
        output.write_all(&buffer[..read])?;
    }
    if bytes != opened.len() {
        return Err(StoreError::Invalid("snapshot size changed during read"));
    }
    Ok((crate::hex(&hash.finalize()), bytes))
}
