CREATE TABLE execution_events (
    run TEXT NOT NULL, revision INTEGER NOT NULL,
    sequence INTEGER NOT NULL CHECK(sequence BETWEEN 1 AND 512),
    body TEXT NOT NULL CHECK(json_valid(body)),
    hash TEXT NOT NULL CHECK(length(hash)=64),
    PRIMARY KEY(run,revision,sequence)
  ) STRICT