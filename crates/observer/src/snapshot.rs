//! Establish a stable database and WAL copy without opening SQLite on live files.

use crate::Reason;
use rusqlite::Connection;
use std::{
    fs::{self, File, Metadata},
    io::{self, Read},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};
use tempfile::TempDir;

const MAX_DB: u64 = 256 * 1024 * 1024;
const DESKTOP_DATABASE: &str = "forgecrade.sqlite";
const LEGACY_DATABASE: &str = "state.sqlite";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    dev: u64,
    inode: u64,
    bytes: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Stamp {
    pub(crate) fn new(info: &Metadata) -> Self {
        Self {
            dev: info.dev(),
            inode: info.ino(),
            bytes: info.len(),
            modified: (info.mtime(), info.mtime_nsec()),
            changed: (info.ctime(), info.ctime_nsec()),
        }
    }

    pub(crate) fn same_open(self, file: &File) -> io::Result<()> {
        if Stamp::new(&file.metadata()?) != self {
            return Err(io::Error::other("snapshot identity changed"));
        }
        Ok(())
    }
}

pub(crate) fn plain(path: &Path) -> io::Result<Option<Stamp>> {
    match fs::symlink_metadata(path) {
        Ok(info) if info.is_file() && info.nlink() == 1 => Ok(Some(Stamp::new(&info))),
        Ok(_) => Err(io::Error::other(
            "state path is not a private ordinary file",
        )),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

pub(crate) fn canonical(path: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(path)?.is_dir() || path.canonicalize()? != path {
        return Err(io::Error::other("state directory is not canonical"));
    }
    Ok(())
}

pub(crate) fn bounded(path: &Path, max: u64) -> io::Result<Option<Vec<u8>>> {
    let Some(stamp) = plain(path)? else {
        return Ok(None);
    };
    if stamp.bytes > max {
        return Err(io::Error::other("evidence file exceeds size limit"));
    }
    let file = File::open(path)?;
    stamp.same_open(&file)?;
    let mut buffer = vec![];
    (&file).take(max + 1).read_to_end(&mut buffer)?;
    stamp.same_open(&file)?;
    if plain(path)? != Some(stamp) || (buffer.len() as u64) != stamp.bytes {
        return Err(io::Error::other("evidence file changed"));
    }
    Ok(Some(buffer))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Boundary {
    state: Stamp,
    database_name: &'static str,
    database: Stamp,
    wal: Option<Stamp>,
    shm: Option<Stamp>,
    desktop_lock: Option<Stamp>,
}

impl Boundary {
    fn capture(state: &Path) -> io::Result<Self> {
        canonical(state)?;
        let folder = fs::symlink_metadata(state)?;
        if folder.mode() & 0o077 != 0 {
            return Err(io::Error::other("state is not private"));
        }
        let (database_name, database) = match (
            plain(&state.join(DESKTOP_DATABASE))?,
            plain(&state.join(LEGACY_DATABASE))?,
        ) {
            (Some(database), None) => (DESKTOP_DATABASE, database),
            (None, Some(database)) => (LEGACY_DATABASE, database),
            _ => return Err(io::Error::other("missing or ambiguous state database")),
        };
        if database.bytes == 0 || database.bytes > MAX_DB {
            return Err(io::Error::other("empty or oversized state database"));
        }
        if plain(&state.join(format!("{database_name}-journal")))?.is_some() {
            return Err(io::Error::other("state contains a rollback journal"));
        }
        let wal = plain(&state.join(format!("{database_name}-wal")))?;
        if wal.is_some_and(|wal| wal.bytes > MAX_DB) {
            return Err(io::Error::other("state WAL exceeds size limit"));
        }
        Ok(Self {
            state: Stamp::new(&folder),
            database_name,
            database,
            wal,
            shm: plain(&state.join(format!("{database_name}-shm")))?,
            desktop_lock: plain(&state.join("desktop.lock"))?,
        })
    }
}

/// Directory lock for legacy state and desktop lock when installed. Neither
/// lock is created or overwritten by the observer.
pub(crate) struct Snapshot {
    source: PathBuf,
    boundary: Boundary,
    _directory_lock: File,
    _desktop_lock: Option<File>,
    scratch: TempDir,
}

impl Snapshot {
    pub(crate) fn open(source: &Path) -> Result<Self, Reason> {
        canonical(source).map_err(|_| Reason::SnapshotUnavailable)?;
        let directory = File::open(source).map_err(|_| Reason::StateBusy)?;
        directory.try_lock().map_err(|_| Reason::StateBusy)?;

        let boundary = Boundary::capture(source).map_err(|_| Reason::SnapshotUnavailable)?;
        boundary
            .state
            .same_open(&directory)
            .map_err(|_| Reason::SnapshotUnavailable)?;
        let desktop = match boundary.desktop_lock {
            Some(stamp) => {
                let file =
                    File::open(source.join("desktop.lock")).map_err(|_| Reason::StateBusy)?;
                stamp
                    .same_open(&file)
                    .map_err(|_| Reason::SnapshotUnavailable)?;
                file.try_lock().map_err(|_| Reason::StateBusy)?;
                Some(file)
            }
            None => None,
        };
        let temp = std::env::temp_dir()
            .canonicalize()
            .map_err(|_| Reason::SnapshotUnavailable)?;
        if temp.starts_with(source) {
            return Err(Reason::SnapshotUnavailable);
        }
        let scratch = tempfile::Builder::new()
            .prefix("forgecrade-observe-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(temp)
            .map_err(|_| Reason::SnapshotUnavailable)?;
        let snapshot = Self {
            source: source.to_owned(),
            boundary,
            _directory_lock: directory,
            _desktop_lock: desktop,
            scratch,
        };
        snapshot.copy().map_err(|_| Reason::SnapshotUnavailable)?;
        snapshot.verify()?;
        snapshot.check_wal()?;
        snapshot.verify()?;
        Ok(snapshot)
    }

    pub(crate) fn database(&self) -> PathBuf {
        self.scratch.path().join("copy.sqlite")
    }

    pub(crate) fn verify(&self) -> Result<(), Reason> {
        match Boundary::capture(&self.source) {
            Ok(after) if after == self.boundary => Ok(()),
            _ => Err(Reason::SnapshotUnavailable),
        }
    }

    fn copy(&self) -> io::Result<()> {
        fn exact(from: &Path, to: &Path, stamp: Stamp) -> io::Result<()> {
            let from = File::open(from)?;
            stamp.same_open(&from)?;
            let mut to = File::create_new(to)?;
            if io::copy(&mut (&from).take(stamp.bytes + 1), &mut to)? != stamp.bytes {
                return Err(io::Error::other("state changed while copying"));
            }
            stamp.same_open(&from)
        }
        exact(
            &self.source.join(self.boundary.database_name),
            &self.database(),
            self.boundary.database,
        )?;
        if let Some(wal) = self.boundary.wal.filter(|wal| wal.bytes != 0) {
            exact(
                &self
                    .source
                    .join(format!("{}-wal", self.boundary.database_name)),
                &self.scratch.path().join("copy.sqlite-wal"),
                wal,
            )?;
        }
        Ok(())
    }

    fn check_wal(&self) -> Result<(), Reason> {
        let check = || -> rusqlite::Result<bool> {
            let connection = Connection::open(self.database())?;
            connection.execute_batch("PRAGMA temp_store=MEMORY; PRAGMA trusted_schema=OFF")?;
            if connection.query_row("PRAGMA quick_check(1)", [], |row| row.get::<_, String>(0))?
                != "ok"
            {
                return Ok(false);
            }
            if let Some(wal) = self.boundary.wal.filter(|wal| wal.bytes != 0) {
                let page =
                    connection.query_row("PRAGMA page_size", [], |row| row.get::<_, i64>(0))?;
                let (busy, log, written) =
                    connection.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, i64>(1)?,
                            row.get::<_, i64>(2)?,
                        ))
                    })?;
                return Ok(busy == 0
                    && log > 0
                    && log == written
                    && log
                        .checked_mul(page + 24)
                        .and_then(|bytes| bytes.checked_add(32))
                        == i64::try_from(wal.bytes).ok());
            }
            Ok(true)
        };
        if check().unwrap_or(false) {
            Ok(())
        } else {
            Err(Reason::SnapshotUnavailable)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_copy_replays_wal_without_touching_live_files()
    -> Result<(), Box<dyn std::error::Error>> {
        let state = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let root = state.path().canonicalize()?;
        let db_path = root.join("state.sqlite");
        let writer = Connection::open(&db_path)?;
        writer.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; CREATE TABLE example (value TEXT); INSERT INTO example VALUES ('synthetic');")?;
        let wal = root.join("state.sqlite-wal");
        let base_before = fs::read(&db_path)?;
        let wal_before = fs::read(&wal)?;
        let snapshot = Snapshot::open(&root).map_err(|why| format!("{why:?}"))?;
        let connection = Connection::open(snapshot.database())?;
        let value: String =
            connection.query_row("SELECT value FROM example", [], |row| row.get(0))?;
        assert_eq!(value, "synthetic");
        assert_eq!(fs::read(&db_path)?, base_before);
        assert_eq!(fs::read(&wal)?, wal_before);
        snapshot.verify().map_err(|why| format!("{why:?}"))?;
        writer.execute("INSERT INTO example VALUES ('newer')", [])?;
        assert_eq!(snapshot.verify(), Err(Reason::SnapshotUnavailable));
        Ok(())
    }

    #[test]
    fn desktop_wal_is_copied_independently_and_two_database_names_are_ambiguous()
    -> Result<(), Box<dyn std::error::Error>> {
        let state = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let root = state.path().canonicalize()?;
        let desktop = root.join(DESKTOP_DATABASE);
        let writer = Connection::open(&desktop)?;
        writer.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; CREATE TABLE example (value TEXT); INSERT INTO example VALUES ('desktop WAL');")?;
        // Stray legacy sidecars must never be associated with the native store.
        fs::write(root.join(format!("{LEGACY_DATABASE}-wal")), b"foreign WAL")?;
        fs::write(root.join(format!("{LEGACY_DATABASE}-shm")), b"foreign SHM")?;
        let main_before = fs::read(&desktop)?;
        let wal_path = root.join(format!("{DESKTOP_DATABASE}-wal"));
        let shm_path = root.join(format!("{DESKTOP_DATABASE}-shm"));
        let wal_before = fs::read(&wal_path)?;
        let shm_before = fs::read(&shm_path)?;
        let snapshot = Snapshot::open(&root).map_err(|why| format!("{why:?}"))?;
        let copied = Connection::open(snapshot.database())?;
        let projected: String =
            copied.query_row("SELECT value FROM example", [], |row| row.get(0))?;
        assert_eq!(projected, "desktop WAL");
        assert_eq!(fs::read(&desktop)?, main_before);
        assert_eq!(fs::read(wal_path)?, wal_before);
        assert_eq!(fs::read(shm_path)?, shm_before);

        fs::copy(desktop, root.join(LEGACY_DATABASE))?;
        assert_eq!(snapshot.verify(), Err(Reason::SnapshotUnavailable));
        drop(snapshot);
        assert!(matches!(
            Snapshot::open(&root),
            Err(Reason::SnapshotUnavailable)
        ));
        Ok(())
    }

    #[test]
    fn refuses_busy_lock_and_partial_wal_tail() -> Result<(), Box<dyn std::error::Error>> {
        let state = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let root = state.path().canonicalize()?;
        let writer = Connection::open(root.join("state.sqlite"))?;
        writer.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; CREATE TABLE example (id INTEGER);")?;
        let lock = File::create_new(root.join("desktop.lock"))?;
        lock.try_lock().map_err(io::Error::from)?;
        assert!(matches!(Snapshot::open(&root), Err(Reason::StateBusy)));
        drop(lock);
        let wal_file = fs::OpenOptions::new()
            .append(true)
            .open(root.join("state.sqlite-wal"))?;
        use std::io::Write;
        (&wal_file).write_all(b"partial frame")?;
        assert!(matches!(
            Snapshot::open(&root),
            Err(Reason::SnapshotUnavailable)
        ));
        Ok(())
    }
}
