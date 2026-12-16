CREATE TRIGGER preview_immutable_update BEFORE UPDATE ON preview_events
    BEGIN SELECT RAISE(ABORT,'preview journal is append only'); END