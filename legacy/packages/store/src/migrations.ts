import type { DatabaseSync } from 'node:sqlite'

const migrations = [
  `
  CREATE TABLE runs (
    project TEXT NOT NULL, id TEXT NOT NULL, version INTEGER NOT NULL CHECK(version>0),
    body TEXT NOT NULL CHECK(json_valid(body)),
    PRIMARY KEY(project,id),
    CHECK(json_extract(body,'$.projectId')=project AND json_extract(body,'$.runId')=id
      AND json_extract(body,'$.version')=version)
  ) STRICT;
  CREATE TABLE operations (
    project TEXT NOT NULL, key TEXT NOT NULL, run TEXT NOT NULL,
    hash TEXT NOT NULL CHECK(length(hash)=64),
    PRIMARY KEY(project,key), FOREIGN KEY(project,run) REFERENCES runs(project,id)
  ) STRICT;
  CREATE TABLE audit (
    sequence INTEGER PRIMARY KEY, project TEXT NOT NULL, run TEXT NOT NULL,
    version INTEGER NOT NULL, at INTEGER NOT NULL, kind TEXT NOT NULL, status TEXT NOT NULL,
    sha TEXT NOT NULL, actor TEXT NOT NULL, approval TEXT,
    UNIQUE(project,run,version), FOREIGN KEY(project,run) REFERENCES runs(project,id)
  ) STRICT;
  CREATE TRIGGER immutable_update BEFORE UPDATE ON audit
    BEGIN SELECT RAISE(ABORT,'audit is append only'); END;
  CREATE TRIGGER immutable_delete BEFORE DELETE ON audit
    BEGIN SELECT RAISE(ABORT,'audit is append only'); END;
  `,
  `CREATE INDEX audit_by_project ON audit(project,sequence DESC);`,
  `CREATE TABLE task_events (
    sequence INTEGER PRIMARY KEY CHECK(sequence>0),
    body TEXT NOT NULL CHECK(json_valid(body)),
    key TEXT UNIQUE, hash TEXT,
    CHECK((key IS NULL AND hash IS NULL) OR (key IS NOT NULL AND hash IS NOT NULL AND length(hash)=64))
  ) STRICT;
  CREATE TRIGGER task_immutable_update BEFORE UPDATE ON task_events
    BEGIN SELECT RAISE(ABORT,'task journal is append only'); END;
  CREATE TRIGGER task_immutable_delete BEFORE DELETE ON task_events
    BEGIN SELECT RAISE(ABORT,'task journal is append only'); END;`,
  `CREATE TABLE plan_events (
    sequence INTEGER PRIMARY KEY CHECK(sequence>0),
    body TEXT NOT NULL CHECK(json_valid(body))
  ) STRICT;
  CREATE TRIGGER plan_immutable_update BEFORE UPDATE ON plan_events
    BEGIN SELECT RAISE(ABORT,'plan journal is append only'); END;
  CREATE TRIGGER plan_immutable_delete BEFORE DELETE ON plan_events
    BEGIN SELECT RAISE(ABORT,'plan journal is append only'); END;`,
  `CREATE TABLE project_registry (
    id TEXT PRIMARY KEY, root TEXT NOT NULL, name TEXT NOT NULL, identity TEXT NOT NULL,
    at INTEGER NOT NULL, key TEXT UNIQUE NOT NULL, UNIQUE(root,name), UNIQUE(root,identity)
  ) STRICT;
  CREATE TRIGGER registry_immutable_update BEFORE UPDATE ON project_registry
    BEGIN SELECT RAISE(ABORT,'project registration is immutable'); END;
  CREATE TRIGGER registry_immutable_delete BEFORE DELETE ON project_registry
    BEGIN SELECT RAISE(ABORT,'project registration is immutable'); END;
  CREATE TABLE project_events (
    project TEXT NOT NULL REFERENCES project_registry(id),
    version INTEGER NOT NULL CHECK(version>1), at INTEGER NOT NULL,
    key TEXT UNIQUE, body TEXT NOT NULL CHECK(json_valid(body)),
    PRIMARY KEY(project,version), CHECK(json_extract(body,'$.project')=project)
  ) STRICT;
  CREATE TRIGGER project_immutable_update BEFORE UPDATE ON project_events
    BEGIN SELECT RAISE(ABORT,'project journal is append only'); END;
  CREATE TRIGGER project_immutable_delete BEFORE DELETE ON project_events
    BEGIN SELECT RAISE(ABORT,'project journal is append only'); END;`,
]

export function transaction<T>(db: DatabaseSync, mode: 'IMMEDIATE' | 'DEFERRED', fn: () => T): T {
  db.exec('BEGIN ' + mode)
  try {
    const result = fn()
    db.exec('COMMIT')
    return result
  } catch (error) {
    db.exec('ROLLBACK')
    throw error
  }
}

export function schemaVersion(db: DatabaseSync) {
  const version = db.prepare('PRAGMA user_version').get()?.user_version
  if (typeof version !== 'number' || version < 0 || version > migrations.length)
    throw new Error('Unsupported schema')
  return version
}

export function migrate(db: DatabaseSync) {
  return transaction(db, 'IMMEDIATE', () => {
    const version = schemaVersion(db)
    for (const sql of migrations.slice(version)) db.exec(sql)
    if (version !== migrations.length) db.exec('PRAGMA user_version=' + migrations.length)
    return migrations.length
  })
}
