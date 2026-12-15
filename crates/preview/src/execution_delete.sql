CREATE TRIGGER execution_immutable_delete BEFORE DELETE ON execution_events
    BEGIN SELECT RAISE(ABORT,'execution journal is append only'); END