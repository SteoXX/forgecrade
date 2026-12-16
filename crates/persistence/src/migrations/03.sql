CREATE TABLE task_events (
    sequence INTEGER PRIMARY KEY CHECK(sequence>0),
    body TEXT NOT NULL CHECK(json_valid(body)),
    key TEXT UNIQUE, hash TEXT,
    CHECK((key IS NULL AND hash IS NULL) OR (key IS NOT NULL AND hash IS NOT NULL AND length(hash)=64))
  ) STRICT;
  CREATE TRIGGER task_immutable_update BEFORE UPDATE ON task_events
    BEGIN SELECT RAISE(ABORT,'task journal is append only'); END;
  CREATE TRIGGER task_immutable_delete BEFORE DELETE ON task_events
    BEGIN SELECT RAISE(ABORT,'task journal is append only'); END;
