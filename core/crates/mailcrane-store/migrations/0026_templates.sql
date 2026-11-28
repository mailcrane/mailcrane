-- Schema v26: templates and canned replies (M4-17, #253). A template is a
-- saved piece of text to insert while composing: a name, an optional
-- subject, the text and optionally its rich text, as the editor's own
-- document (JSON), never HTML: HTML is only made from it, escaped, when the
-- template is used, so a restored backup can't bring raw HTML in. A template with no
-- account is offered for every account; one tied to an account is offered
-- only there, and goes when the account is removed. The core limits the
-- name and the body before anything is saved (mailcrane-core's
-- compose::templates).
CREATE TABLE templates (
    id         INTEGER PRIMARY KEY,
    name       TEXT    NOT NULL,
    subject    TEXT,
    body_text  TEXT    NOT NULL,
    body_rich  TEXT,
    account_id INTEGER REFERENCES accounts(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX idx_templates_account ON templates(account_id);
