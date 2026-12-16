CREATE TABLE project_registry (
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
    BEGIN SELECT RAISE(ABORT,'project journal is append only'); END;
