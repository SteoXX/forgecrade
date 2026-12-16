//! SQLite persistence for local ForgeCrade journals and standalone snapshots.
//!
//! Use one owner per connection. The storage API is synchronous and is intended
//! for a dedicated application worker when rendering or scheduling asynchronously.

#![forbid(unsafe_code)]

mod backup;
mod fixture_run;
mod invoice;
mod legacy;
mod project;
mod schema;
mod task;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::{Connection, ErrorCode, OpenFlags};
use sha2::{Digest as _, Sha256};

pub use backup::{
    Backup, BackupSummary, RestoredBackup, restore_snapshot, restore_snapshot_with_invoice,
};
pub use fixture_run::{
    AuditActor, AuditEvent, AuditKind, FixtureAction, FixtureApproval, FixtureBinding,
    FixtureChoice, FixtureDecision, FixtureObservation, FixtureProject, FixtureProjection,
    FixtureRun, FixtureStart, FixtureStatus, FixtureTask, ObservationStatus, ReconciledRun,
};
pub use invoice::InvoiceUpdate;
pub use task::{
    TaskBinding, TaskCommand, TaskEvent, TaskFailure, TaskGate, TaskRuntime, TaskState,
    TaskTransition,
};

/// Current version of the shared SQLite schema (`PRAGMA user_version`).
pub const SCHEMA_VERSION: u32 = 5;

/// The result of applying an idempotent journal request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Append<T> {
    /// This request advanced the journal.
    Added(T),
    /// The same request already advanced the journal.
    Replayed(T),
}

impl<T> Append<T> {
    /// Returns the validated result for either outcome.
    pub fn into_value(self) -> T {
        match self {
            Self::Added(value) | Self::Replayed(value) => value,
        }
    }

    /// Returns whether this transaction wrote a new event.
    pub const fn added(&self) -> bool {
        matches!(self, Self::Added(_))
    }
}

/// Storage errors categorized by recovery behavior.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StoreError {
    /// A concurrent writer holds the SQLite lock. No write was committed.
    #[error("local journal is busy")]
    Busy,
    /// The database belongs to an unsupported version.
    #[error("unsupported SQLite schema version {0}")]
    UnsupportedSchema(i64),
    /// The desktop extension has an incompatible format.
    #[error("unsupported desktop SQLite extension version {0}")]
    UnsupportedDesktopSchema(i64),
    /// A request is stale, mismatched, or attempts to reuse a key.
    #[error("request conflicts with durable state: {0}")]
    Conflict(&'static str),
    /// Journal contents failed structural or semantic validation.
    #[error("invalid journal: {0}")]
    Invalid(&'static str),
    /// A serialized event is invalid.
    #[error("could not encode or decode a journal record")]
    Json(#[from] serde_json::Error),
    /// SQLite could not complete a query or transaction.
    #[error("SQLite operation failed")]
    Sqlite(#[source] rusqlite::Error),
    /// The filesystem could not complete a read or a write.
    #[error("snapshot or state I/O failed")]
    Io(#[from] std::io::Error),
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        match error {
            rusqlite::Error::SqliteFailure(code, _)
                if matches!(
                    code.code,
                    ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked
                ) =>
            {
                Self::Busy
            }
            _ => Self::Sqlite(error),
        }
    }
}

/// An owned connection to a local ForgeCrade database.
pub struct Store {
    connection: Connection,
    path: PathBuf,
}

impl Store {
    /// Opens a database and applies all outstanding migrations in one transaction.
    ///
    /// # Errors
    ///
    /// Returns an error if SQLite cannot open the path, the schema is unsupported,
    /// or the migration cannot be committed.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let path = std::path::absolute(path)?;
        // SQLite may reject a conflicting journal-mode change immediately,
        // bypassing the busy handler to avoid an upgrade deadlock. Retry only
        // the idempotent open, dropping the connection and any locks first.
        let started = Instant::now();
        for delay_ms in [1, 4, 16, 64, 128] {
            match Self::open_once(&path) {
                Err(StoreError::Busy) if started.elapsed() < Duration::from_millis(250) => {
                    std::thread::sleep(Duration::from_millis(delay_ms));
                }
                result => return result,
            }
        }
        Self::open_once(&path)
    }

    fn open_once(path: &Path) -> Result<Self, StoreError> {
        let mut connection = connect(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )?;
        // A reader must not compete with an active writer just to reopen an
        // up-to-date database. Inspect both versions in one read snapshot.
        let current = {
            let tx = connection.transaction()?;
            let version = schema::version(&tx)?;
            let desktop = schema::desktop_version(&tx)?;
            tx.commit()?;
            version == SCHEMA_VERSION && desktop.is_some()
        };
        connection.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;")?;
        if !current {
            // Migration rechecks both versions after acquiring its writer lock.
            schema::migrate(&mut connection)?;
        }
        let journal_mode =
            || connection.pragma_query_value(None, "journal_mode", |row| row.get::<_, String>(0));
        if journal_mode()? != "wal" {
            connection.pragma_update(None, "journal_mode", "WAL")?;
            if journal_mode()? != "wal" {
                return Err(StoreError::Invalid("WAL mode unavailable"));
            }
        }
        Ok(Self {
            connection,
            path: path.to_owned(),
        })
    }

    /// Returns the shared SQLite schema version.
    pub fn schema_version(&self) -> Result<u32, StoreError> {
        schema::version(&self.connection)
    }
}

fn connect(path: &Path, flags: OpenFlags) -> Result<Connection, StoreError> {
    let connection = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    connection.busy_timeout(Duration::from_secs(3))?;
    connection.pragma_update(None, "trusted_schema", false)?;
    Ok(connection)
}

fn sha256(bytes: impl AsRef<[u8]>) -> String {
    hex(&Sha256::digest(bytes.as_ref()))
}

fn valid_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn positive_version(previous: u64) -> Result<u64, StoreError> {
    previous
        .checked_add(1)
        .filter(|value| *value <= 9_007_199_254_740_991)
        .ok_or(StoreError::Invalid("unrepresentable journal sequence"))
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        encoded.push(char::from(HEX[usize::from(byte >> 4)]));
        encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    encoded
}

fn sql_uint(value: i64) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| StoreError::Invalid("negative journal value"))
}

fn sql_int(value: u64) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(|_| StoreError::Invalid("journal value outside SQLite range"))
}
