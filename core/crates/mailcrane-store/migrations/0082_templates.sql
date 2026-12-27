-- Schema v82: templates and canned replies (#253).
--
-- Named text blocks the user keeps and inserts while writing. Global to the
-- app, not per account. `body_rich` is the same JSON `drafts.rich_json`
-- holds (mailcrane-core's rich_to_json), NULL when the body is plain;
-- `body_text` is always the plain form. Two templates may share a name: they
-- list by name, case-insensitively, then in the order they were made.
-- AUTOINCREMENT: an id is never given again, so Undo of a delete can put
-- the template back under its own id.
-- Nothing here is a message: no row in messages or outbox comes from it.
CREATE TABLE templates (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    subject TEXT NOT NULL DEFAULT '',
    body_text TEXT NOT NULL,
    body_rich TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX idx_templates_name ON templates (name COLLATE NOCASE, id);
