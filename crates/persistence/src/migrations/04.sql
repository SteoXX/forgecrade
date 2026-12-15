CREATE TABLE plan_events (
    sequence INTEGER PRIMARY KEY CHECK(sequence>0),
    body TEXT NOT NULL CHECK(json_valid(body))
  ) STRICT;
  CREATE TRIGGER plan_immutable_update BEFORE UPDATE ON plan_events
    BEGIN SELECT RAISE(ABORT,'plan journal is append only'); END;
  CREATE TRIGGER plan_immutable_delete BEFORE DELETE ON plan_events
    BEGIN SELECT RAISE(ABORT,'plan journal is append only'); END;
