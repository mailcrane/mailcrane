-- The sender's priority (#264), from X-Priority, Importance or Priority in the
-- header lines fetched with the list (IMAP HEADER.FIELDS, JMAP header:…), so
-- the list can mark urgent mail without downloading bodies.
ALTER TABLE messages ADD COLUMN priority TEXT NOT NULL DEFAULT 'normal'
    CHECK (priority IN ('high', 'normal', 'low'));
