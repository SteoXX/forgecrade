CREATE TRIGGER execution_immutable_update BEFORE UPDATE ON execution_events
    BEGIN SELECT RAISE(ABORT,'execution journal is append only'); END