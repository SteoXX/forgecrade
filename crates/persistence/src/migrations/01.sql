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
