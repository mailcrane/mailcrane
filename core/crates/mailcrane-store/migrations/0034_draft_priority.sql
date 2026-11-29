-- The priority chosen in compose (#949, #264): kept with a saved draft and with an
-- outbox message, so Undo send and reopening a draft bring it back.
ALTER TABLE drafts ADD COLUMN priority TEXT NOT NULL DEFAULT 'normal'
    CHECK (priority IN ('high', 'normal', 'low'));
ALTER TABLE outbox ADD COLUMN priority TEXT NOT NULL DEFAULT 'normal'
    CHECK (priority IN ('high', 'normal', 'low'));
