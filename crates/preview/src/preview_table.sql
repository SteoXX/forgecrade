CREATE TABLE preview_events (
    run TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>0),
    sequence INTEGER NOT NULL CHECK(sequence BETWEEN 1 AND 9007199254740991),
    phase TEXT NOT NULL CHECK(phase IN ('intent','outcome','confirmation')),
    body TEXT NOT NULL CHECK(json_valid(body)),
    hash TEXT NOT NULL CHECK(length(hash)=64),
    PRIMARY KEY(run,sequence), UNIQUE(run,revision,phase)
  ) STRICT