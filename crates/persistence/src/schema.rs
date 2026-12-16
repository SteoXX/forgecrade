//! The shared schema is the original five SQLite migrations. A separate
//! version marker covers the additive desktop-only tables.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

use crate::{SCHEMA_VERSION, StoreError};

const MIGRATIONS: [&str; SCHEMA_VERSION as usize] = [
    include_str!("migrations/01.sql"),
    include_str!("migrations/02.sql"),
    include_str!("migrations/03.sql"),
    include_str!("migrations/04.sql"),
    include_str!("migrations/05.sql"),
];
const DESKTOP_SCHEMA: &str = "
    CREATE TABLE forgecrade_desktop_schema (
        singleton INTEGER PRIMARY KEY CHECK(singleton=1),
        version INTEGER NOT NULL CHECK(version>0)
    ) STRICT;
    INSERT INTO forgecrade_desktop_schema VALUES (1,1);
    CREATE TABLE forgecrade_desktop_project_directory (
        project TEXT PRIMARY KEY NOT NULL REFERENCES project_registry(id),
        platform TEXT NOT NULL CHECK(platform IN ('unix','windows')),
        path BLOB NOT NULL CHECK(length(path)>0)
    ) STRICT;
    CREATE TRIGGER forgecrade_desktop_directory_immutable_update
        BEFORE UPDATE ON forgecrade_desktop_project_directory
        BEGIN SELECT RAISE(ABORT,'project directory binding is immutable'); END;
    CREATE TRIGGER forgecrade_desktop_directory_immutable_delete
        BEFORE DELETE ON forgecrade_desktop_project_directory
        BEGIN SELECT RAISE(ABORT,'project directory binding is immutable'); END;
";

pub(crate) fn version(db: &Connection) -> Result<u32, StoreError> {
    let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    u32::try_from(version)
        .ok()
        .filter(|version| *version <= SCHEMA_VERSION)
        .ok_or(StoreError::UnsupportedSchema(version))
}

pub(crate) fn desktop_version(db: &Connection) -> Result<Option<u32>, StoreError> {
    let table = db
        .query_row(
            "SELECT name FROM sqlite_schema WHERE name='forgecrade_desktop_schema' AND type='table'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    if table.is_none() {
        return Ok(None);
    }
    let version: i64 = db.query_row(
        "SELECT version FROM forgecrade_desktop_schema WHERE singleton=1",
        [],
        |row| row.get(0),
    )?;
    if version != 1 {
        return Err(StoreError::UnsupportedDesktopSchema(version));
    }
    Ok(Some(1))
}

pub(crate) fn migrate(db: &mut Connection) -> Result<(), StoreError> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let previous = version(&tx)?;
    let desktop = desktop_version(&tx)?;
    for sql in &MIGRATIONS[previous as usize..] {
        tx.execute_batch(sql)?;
    }
    if previous != SCHEMA_VERSION {
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    if desktop.is_none() {
        tx.execute_batch(DESKTOP_SCHEMA)?;
    }
    tx.commit()?;
    Ok(())
}
