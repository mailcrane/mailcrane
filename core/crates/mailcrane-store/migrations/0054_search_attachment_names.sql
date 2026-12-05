-- Schema v54: search matches attachment file names (#1438, #1441). FTS5 can't add a column,
-- so messages_fts is rebuilt with a fifth one, `attachment_names`, last, so the column
-- filters (`subject : …`) keep their meaning. Every row keeps its rowid and its four
-- columns: FTS5 stores the values, so the body text is copied, not downloaded or parsed
-- again. A message whose body was downloaded gets the names of its non-inline attachments
-- from the attachment list, joined with a space and cut to 65,536 characters
-- (`repo::messages::ATTACHMENT_NAMES`, the same rule the store writes them with). A message
-- without a body gets its names at its next header sync.

-- A message's attachments by message: the copy below, the store's name rule and its
-- header-names check all look them up per message, and until now each was a full scan.
-- IF NOT EXISTS: an upgrade test that winds user_version back keeps its indexes.
CREATE INDEX IF NOT EXISTS attachments_by_message ON attachments(message_id);

-- The triggers go first: a table can't be renamed while a trigger names one that is gone.
DROP TRIGGER messages_fts_insert;
DROP TRIGGER messages_fts_update;
DROP TRIGGER messages_fts_delete;

CREATE VIRTUAL TABLE messages_fts_new USING fts5(
    subject,
    from_text,
    to_text,
    body_text,
    attachment_names,
    tokenize = 'unicode61 remove_diacritics 2'
);

INSERT INTO messages_fts_new (rowid, subject, from_text, to_text, body_text, attachment_names)
    SELECT f.rowid, f.subject, f.from_text, f.to_text, f.body_text,
           coalesce(substr((SELECT group_concat(filename, ' ') FROM (
               SELECT a.filename FROM attachments a
               WHERE a.message_id = f.rowid AND a.is_inline = 0
                   AND a.filename IS NOT NULL AND trim(a.filename) <> ''
               ORDER BY a.id)), 1, 65536), '')
    FROM messages_fts f;

DROP TABLE messages_fts;
ALTER TABLE messages_fts_new RENAME TO messages_fts;

-- As before, plus an empty name list for a new row (header sync then writes its names).
CREATE TRIGGER messages_fts_insert AFTER INSERT ON messages BEGIN
    INSERT INTO messages_fts (rowid, subject, from_text, to_text, body_text, attachment_names)
    VALUES (new.id, new.subject,
            coalesce(new.from_name, '') || ' ' || coalesce(new.from_addr, ''),
            new.to_json || ' ' || new.cc_json, '', '');
END;

-- Unchanged: a header change never touches the body text or the names.
CREATE TRIGGER messages_fts_update AFTER UPDATE OF subject, from_name, from_addr, to_json, cc_json
    ON messages BEGIN
    UPDATE messages_fts SET
        subject = new.subject,
        from_text = coalesce(new.from_name, '') || ' ' || coalesce(new.from_addr, ''),
        to_text = new.to_json || ' ' || new.cc_json
    WHERE rowid = new.id;
END;

CREATE TRIGGER messages_fts_delete AFTER DELETE ON messages BEGIN
    DELETE FROM messages_fts WHERE rowid = old.id;
END;
