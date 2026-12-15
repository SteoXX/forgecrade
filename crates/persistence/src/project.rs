use std::path::{Path, PathBuf};
use std::time::Duration;

use forgecrade_domain::{
    Digest, OperationId, ProjectAction, ProjectEvent, ProjectId, ProjectRegistration, ProjectView,
    project_state,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::{Append, Store, StoreError, positive_version};

impl Store {
    /// Resolve a recorded request only within the authorized project history.
    pub fn project_request(
        &self,
        project: ProjectId,
        key: OperationId,
    ) -> Result<Option<ProjectAction>, StoreError> {
        let body: Option<String> = self
            .connection
            .query_row(
                "SELECT body FROM project_events WHERE key=?1",
                [key.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        let Some(body) = body else { return Ok(None) };
        let stored: ProjectAction = serde_json::from_str(&body)?;
        if stored.project() != project || stored.key() != Some(key) {
            return Err(StoreError::Conflict("different project request for key"));
        }
        Ok(Some(stored))
    }

    /// Lists registrations in name and ID order across local roots.
    ///
    /// The returned root and identity are digests. Native directory bindings
    /// are available only through the separate scoped lookup.
    pub fn projects(&self) -> Result<Vec<ProjectRegistration>, StoreError> {
        registrations(&self.connection, None)
    }

    /// Lists registrations for a single authorized project root.
    pub fn projects_in(&self, root: Digest) -> Result<Vec<ProjectRegistration>, StoreError> {
        registrations(&self.connection, Some(root))
    }

    /// Registers a repository identity and optionally binds its native directory.
    ///
    /// The caller validates the Git identity and the path first. Both writes use
    /// the same transaction. Repeating the same request returns its original ID.
    ///
    /// # Errors
    ///
    /// Returns a conflict for a duplicate repository, a mismatched retry, or
    /// an unusable path.
    pub fn register_project(
        &mut self,
        root: Digest,
        name: &str,
        identity: Digest,
        key: OperationId,
        at: u64,
        directory: Option<&Path>,
    ) -> Result<ProjectRegistration, StoreError> {
        if !valid_name(name) || at > 9_007_199_254_740_991 {
            return Err(StoreError::Conflict("invalid project registration"));
        }
        let directory = directory.map(encode_path).transpose()?;
        project_write(&mut self.connection, |tx| {
            let existing = tx
                .query_row(
                    "SELECT id,root,name,identity,at FROM project_registry WHERE key=?1",
                    [key.to_string()],
                    raw_registration,
                )
                .optional()?;
            if let Some(record) = existing {
                let record = parse_registration(record)?;
                if record.root != Some(root)
                    || record.identity != Some(identity)
                    || record.name != name
                    || raw_path(tx, record.id)? != directory
                {
                    return Err(StoreError::Conflict(
                        "different project registration for key",
                    ));
                }
                return Ok(record);
            }

            let record = ProjectRegistration {
                id: ProjectId::new(),
                name: name.to_owned(),
                at,
                root: Some(root),
                identity: Some(identity),
            };
            let inserted = tx.execute(
                "INSERT INTO project_registry(id, root, name, identity, at, key)
                 VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT DO NOTHING",
                params![
                    record.id.to_string(),
                    root.to_string(),
                    name,
                    identity.to_string(),
                    crate::sql_int(at)?,
                    key.to_string()
                ],
            )?;
            if inserted != 1 {
                return Err(StoreError::Conflict("repository already registered"));
            }
            if let Some((platform, path)) = directory {
                tx.execute(
                    "INSERT INTO forgecrade_desktop_project_directory(project,platform,path)
                     VALUES (?1,?2,?3)",
                    params![record.id.to_string(), platform, path],
                )?;
            }
            Ok(record)
        })
    }

    /// Reads a registered project by replaying the entire scoped journal.
    pub fn read_project(&mut self, root: Digest, id: ProjectId) -> Result<ProjectView, StoreError> {
        let tx = self.connection.transaction()?;
        let (entry, events) = read_events(&tx, root, id)?;
        let view = replay(&entry, &events)?;
        tx.commit()?;
        Ok(view)
    }

    /// Reads and validates all events in ascending version order.
    pub fn project_events(
        &mut self,
        root: Digest,
        id: ProjectId,
    ) -> Result<Vec<ProjectEvent>, StoreError> {
        let tx = self.connection.transaction()?;
        let (entry, events) = read_events(&tx, root, id)?;
        replay(&entry, &events)?;
        tx.commit()?;
        Ok(events)
    }

    /// Appends a request if the scoped state machine can apply it.
    ///
    /// Replaying a keyed event returns the current state without appending. The
    /// append and replay check share one write lock. Git and provider operations
    /// belong in the application and must be performed outside the transaction.
    pub fn append_project_event(
        &mut self,
        root: Digest,
        event: &ProjectAction,
        at: u64,
    ) -> Result<Append<ProjectView>, StoreError> {
        if at > 9_007_199_254_740_991 {
            return Err(StoreError::Conflict("invalid project event timestamp"));
        }
        let id = event.project();
        let body = serde_json::to_string(event)?;
        // Validate constructed actions at the same boundary as historical events.
        let data: ProjectAction = serde_json::from_str(&body)?;
        project_write(&mut self.connection, |tx| {
            let (entry, mut events) = read_events(tx, root, id)?;
            let previous = replay(&entry, &events)?;
            if let Some(key) = data.key()
                && let Some(body) = tx
                    .query_row(
                        "SELECT body FROM project_events WHERE key=?1",
                        [key.to_string()],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()?
            {
                let stored: ProjectAction = serde_json::from_str(&body)?;
                if stored.project() != id || !stored.same_request(&data) {
                    return Err(StoreError::Conflict("different project request for key"));
                }
                return Ok(Append::Replayed(previous));
            }
            if matches!(&data, ProjectAction::Launch { plan, .. } if plan.binding.is_none()) {
                return Err(StoreError::Conflict("historical plan cannot be launched"));
            }
            if duplicate_outcome(tx, id, &body)? {
                return Ok(Append::Replayed(previous));
            }

            let version = positive_version(previous.version)?;
            let key = data.key().map(|key| key.to_string());
            events.push(ProjectEvent { version, at, data });
            let projection = project_state(&entry, &events)
                .map_err(|_| StoreError::Conflict("invalid project transition"))?;
            tx.execute(
                "INSERT INTO project_events(project,version,at,key,body) VALUES (?1,?2,?3,?4,?5)",
                params![
                    id.to_string(),
                    crate::sql_int(version)?,
                    crate::sql_int(at)?,
                    key,
                    body
                ],
            )?;
            Ok(Append::Added(projection))
        })
    }

    /// Attaches a verified native directory to an unbound legacy registration.
    ///
    /// The caller verifies the repository identity, root and name. The original
    /// identity and root are checked again under the write lock. Existing
    /// bindings cannot be replaced.
    pub fn attach_project_directory(
        &mut self,
        id: ProjectId,
        root: Digest,
        identity: Digest,
        directory: &Path,
    ) -> Result<(), StoreError> {
        let (platform, path) = encode_path(directory)?;
        project_write(&mut self.connection, |tx| {
            let attached = tx.execute(
                "INSERT INTO forgecrade_desktop_project_directory(project,platform,path)
                 SELECT id,?4,?5 FROM project_registry
                 WHERE id=?1 AND root=?2 AND identity=?3
                 ON CONFLICT DO NOTHING",
                params![
                    id.to_string(),
                    root.to_string(),
                    identity.to_string(),
                    platform,
                    path
                ],
            )?;
            if attached != 1 {
                return Err(StoreError::Conflict(
                    "project path already bound or identity differs",
                ));
            }
            Ok(())
        })
    }

    /// Reads the bound native path for a project on this operating system.
    ///
    /// A legacy registration or a snapshot imported from another platform can
    /// have no usable directory binding. Verify the current repository identity
    /// before executing any operation on the returned path.
    pub fn project_directory(&self, id: ProjectId) -> Result<Option<PathBuf>, StoreError> {
        raw_path(&self.connection, id)?
            .map(|(platform, bytes)| decode_path(&platform, bytes))
            .transpose()
            .map(Option::flatten)
    }
}

fn project_write<T>(
    db: &mut Connection,
    write: impl FnOnce(&Transaction<'_>) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    // Match the legacy ProjectJournal policy so a blocked project writer does
    // not wait through the default timeout for the unrelated active journal.
    db.busy_timeout(Duration::ZERO)?;
    let outcome = (|| {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = write(&tx)?;
        tx.commit()?;
        Ok(result)
    })();
    db.busy_timeout(Duration::from_secs(3))?;
    outcome
}

type RawRegistration = (String, String, String, String, i64);

fn raw_registration(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawRegistration> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
    ))
}

fn parse_registration(
    (id, root, name, identity, at): RawRegistration,
) -> Result<ProjectRegistration, StoreError> {
    let at = crate::sql_uint(at)?;
    if !valid_name(&name) || at > 9_007_199_254_740_991 {
        return Err(StoreError::Invalid("project registration"));
    }
    Ok(ProjectRegistration {
        id: id.parse().map_err(|_| StoreError::Invalid("project ID"))?,
        name,
        at,
        root: Some(
            root.parse()
                .map_err(|_| StoreError::Invalid("project root digest"))?,
        ),
        identity: Some(
            identity
                .parse()
                .map_err(|_| StoreError::Invalid("repository identity"))?,
        ),
    })
}

fn valid_name(name: &str) -> bool {
    name.len() <= 80
        && name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(crate) fn registrations(
    db: &Connection,
    root: Option<Digest>,
) -> Result<Vec<ProjectRegistration>, StoreError> {
    let mut statement = db.prepare(
        "SELECT id,root,name,identity,at FROM project_registry
         WHERE (?1 IS NULL OR root=?1) ORDER BY name,id",
    )?;
    let rows = statement.query_map([root.map(|root| root.to_string())], raw_registration)?;
    rows.map(|row| parse_registration(row?)).collect()
}

pub(crate) fn validate_journals(db: &Connection) -> Result<usize, StoreError> {
    let mut count: usize = 0;
    for entry in registrations(db, None)? {
        count = count
            .checked_add(1)
            .ok_or(StoreError::Invalid("project count overflow"))?;
        let root = entry
            .root
            .ok_or(StoreError::Invalid("project root missing"))?;
        let (entry, events) = read_events(db, root, entry.id)?;
        replay(&entry, &events)?;
    }
    let mut keys = db.prepare("SELECT key FROM project_registry ORDER BY id")?;
    let mut keys = keys.query([])?;
    while let Some(row) = keys.next()? {
        row.get::<_, String>(0)?
            .parse::<OperationId>()
            .map_err(|_| StoreError::Invalid("project registration key"))?;
    }
    Ok(count)
}

fn replay(entry: &ProjectRegistration, events: &[ProjectEvent]) -> Result<ProjectView, StoreError> {
    project_state(entry, events).map_err(|_| StoreError::Invalid("project history"))
}

fn read_events(
    db: &Connection,
    root: Digest,
    id: ProjectId,
) -> Result<(ProjectRegistration, Vec<ProjectEvent>), StoreError> {
    let entry = db
        .query_row(
            "SELECT id,root,name,identity,at FROM project_registry WHERE id=?1 AND root=?2",
            params![id.to_string(), root.to_string()],
            raw_registration,
        )
        .optional()?
        .ok_or(StoreError::Conflict("project unavailable"))?;
    let entry = parse_registration(entry)?;
    let mut statement = db.prepare(
        "SELECT version,at,key,body FROM project_events WHERE project=?1 ORDER BY version",
    )?;
    let mut rows = statement.query([id.to_string()])?;
    let mut events = Vec::new();
    let mut preceding_version = 1;
    while let Some(row) = rows.next()? {
        let version = crate::sql_uint(row.get(0)?)?;
        let at = crate::sql_uint(row.get(1)?)?;
        let key: Option<String> = row.get(2)?;
        let body: String = row.get(3)?;
        let data: ProjectAction = serde_json::from_str(&body)?;
        if data.project() != id
            || key != data.key().map(|key| key.to_string())
            || version != positive_version(preceding_version)?
            || at > 9_007_199_254_740_991
        {
            return Err(StoreError::Invalid("project event envelope"));
        }
        preceding_version = version;
        events.push(ProjectEvent { version, at, data });
    }
    Ok((entry, events))
}

#[derive(serde::Deserialize)]
struct OutcomeReceipt<'a> {
    action: &'a str,
    run: Option<&'a str>,
    authorization: Option<&'a str>,
}

fn duplicate_outcome(db: &Connection, id: ProjectId, body: &str) -> Result<bool, StoreError> {
    let receipt: OutcomeReceipt<'_> = serde_json::from_str(body)?;
    if !matches!(receipt.action, "suggested" | "result") {
        return Ok(false);
    }
    let previous: Option<String> = db
        .query_row(
            "SELECT body FROM project_events WHERE project=?1
             AND json_extract(body, '$.action')=?2 AND json_extract(body, '$.run')=?3
             ORDER BY version DESC LIMIT 1",
            params![id.to_string(), receipt.action, receipt.run],
            |row| row.get(0),
        )
        .optional()?;
    let Some(previous) = previous else {
        return Ok(false);
    };
    // These are wire payloads, not domain objects. Compare JSON structurally so
    // legacy key order never changes receipt identity.
    if serde_json::from_str::<serde_json::Value>(&previous)?
        == serde_json::from_str::<serde_json::Value>(body)?
    {
        return Ok(true);
    }
    let prior: OutcomeReceipt<'_> = serde_json::from_str(&previous)?;
    if receipt.action == "suggested" || prior.authorization == receipt.authorization {
        return Err(StoreError::Conflict("different persisted worker receipt"));
    }
    Ok(false)
}

fn raw_path(db: &Connection, id: ProjectId) -> Result<Option<(String, Vec<u8>)>, StoreError> {
    Ok(db
        .query_row(
            "SELECT platform,path FROM forgecrade_desktop_project_directory WHERE project=?1",
            [id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

fn encode_path(path: &Path) -> Result<(String, Vec<u8>), StoreError> {
    if !path.is_absolute() {
        return Err(StoreError::Conflict("project path must be absolute"));
    }
    let (platform, bytes) = platform_path_bytes(path)?;
    Ok((platform.to_owned(), bytes))
}

#[cfg(unix)]
fn platform_path_bytes(path: &Path) -> Result<(&'static str, Vec<u8>), StoreError> {
    use std::os::unix::ffi::OsStrExt;

    let bytes = path.as_os_str().as_bytes();
    if bytes.contains(&0) {
        return Err(StoreError::Conflict("invalid project path"));
    }
    Ok(("unix", bytes.to_vec()))
}

#[cfg(windows)]
fn platform_path_bytes(path: &Path) -> Result<(&'static str, Vec<u8>), StoreError> {
    use std::os::windows::ffi::OsStrExt;

    let mut bytes = Vec::new();
    for unit in path.as_os_str().encode_wide() {
        if unit == 0 {
            return Err(StoreError::Conflict("invalid project path"));
        }
        bytes.extend(unit.to_le_bytes());
    }
    Ok(("windows", bytes))
}

#[cfg(unix)]
fn decode_path(platform: &str, bytes: Vec<u8>) -> Result<Option<PathBuf>, StoreError> {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};

    match platform {
        "unix" if !bytes.contains(&0) => {
            let path = PathBuf::from(OsString::from_vec(bytes));
            if !path.is_absolute() {
                return Err(StoreError::Invalid("relative native project path"));
            }
            Ok(Some(path))
        }
        "windows" => Ok(None),
        _ => Err(StoreError::Invalid("native project path")),
    }
}

#[cfg(windows)]
fn decode_path(platform: &str, bytes: Vec<u8>) -> Result<Option<PathBuf>, StoreError> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};

    match platform {
        "windows" if bytes.len().is_multiple_of(2) => {
            let units: Vec<_> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect();
            let path = PathBuf::from(OsString::from_wide(&units));
            if units.contains(&0) || !path.is_absolute() {
                return Err(StoreError::Invalid("native project path"));
            }
            Ok(Some(path))
        }
        "unix" => Ok(None),
        _ => Err(StoreError::Invalid("native project path")),
    }
}
