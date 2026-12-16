CREATE TRIGGER preview_immutable_delete BEFORE DELETE ON preview_events
    BEGIN SELECT RAISE(ABORT,'preview journal is append only'); END