use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use rusqlite::{
    Connection, OpenFlags, TransactionBehavior, backup::Backup as SqliteBackup, types::ValueRef,
};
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
        let actual = inspect_file(&file, &validate_invoice)?;
        if expected != actual {
            return Err(StoreError::Invalid("snapshot inventory mismatch"));
        }
        tx.commit()?;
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
    row_digest: [u8; 32],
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
    let has_desktop = schema::desktop_version(db)?.is_some();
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
        row_digest: snapshot_row_digest(db, has_desktop)?,
    })
}

// The SQLite backup uses a second connection to the recorded path while the
// application connection holds its write reservation. A replaced pathname can
// point that reader at another valid database. Compare all durable state,
// including rows whose values are not rendered by the semantic replay.
fn snapshot_row_digest(db: &Connection, has_desktop: bool) -> Result<[u8; 32], StoreError> {
    const JOURNALS: &[&str] = &[
        "SELECT type,name,tbl_name,sql FROM sqlite_schema ORDER BY type,name",
        "SELECT project,id,version,body FROM runs ORDER BY project,id",
        "SELECT project,key,run,hash FROM operations ORDER BY project,key",
        "SELECT sequence,project,run,version,at,kind,status,sha,actor,approval
         FROM audit ORDER BY sequence",
        "SELECT sequence,body,key,hash FROM task_events ORDER BY sequence",
        "SELECT sequence,body FROM plan_events ORDER BY sequence",
        "SELECT id,root,name,identity,at,key FROM project_registry ORDER BY id",
        "SELECT project,version,at,key,body FROM project_events ORDER BY project,version",
    ];
    const DESKTOP: &[&str] = &[
        "SELECT singleton,version FROM forgecrade_desktop_schema ORDER BY singleton",
        "SELECT project,platform,path FROM forgecrade_desktop_project_directory ORDER BY project",
    ];

    let mut hash = Sha256::new();
    let desktop = if has_desktop { DESKTOP } else { &[] };
    for sql in JOURNALS.iter().chain(desktop) {
        hash_bytes(&mut hash, sql.as_bytes())?;
        let mut statement = db.prepare(sql)?;
        let columns = statement.column_count();
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            hash.update([1]); // Row follows.
            for index in 0..columns {
                match row.get_ref(index)? {
                    ValueRef::Null => hash.update([0]),
                    ValueRef::Integer(value) => {
                        hash.update([1]);
                        hash.update(value.to_le_bytes());
                    }
                    ValueRef::Real(value) => {
                        hash.update([2]);
                        hash.update(value.to_bits().to_le_bytes());
                    }
                    ValueRef::Text(value) => {
                        hash.update([3]);
                        hash_bytes(&mut hash, value)?;
                    }
                    ValueRef::Blob(value) => {
                        hash.update([4]);
                        hash_bytes(&mut hash, value)?;
                    }
                }
            }
        }
        hash.update([0]); // End of table.
    }
    Ok(hash.finalize().into())
}

fn hash_bytes(hash: &mut Sha256, bytes: &[u8]) -> Result<(), StoreError> {
    let len = u64::try_from(bytes.len()).map_err(|_| StoreError::Invalid("snapshot row size"))?;
    hash.update(len.to_le_bytes());
    hash.update(bytes);
    Ok(())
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
