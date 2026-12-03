-- Schema v41: a colour kept on this device for a message (local_colours,
-- shared by Message-ID) hidden on one folder's copy (#1156). One shared copy
-- can't say "on, but not on this row": a clear on the Inbox copy while the
-- Archive copy still shows it, and an Undo of one copy's clear after the
-- other's, need it.
--
-- A row here means: in this folder, the message's rows don't show `label`
-- from the shared copy (their server mirror still counts). Keyed by folder
-- and Message-ID, not row id, so it survives what replaces the row in that
-- folder, as the shared copy does. `label` is the keyword, in lower case.
CREATE TABLE local_colour_hidden (
    account_id        INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    folder_id         INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    message_id_header TEXT NOT NULL,
    label             TEXT NOT NULL,
    PRIMARY KEY (account_id, folder_id, message_id_header, label)
);

-- A row that arrives for a message with kept colours gets them, less what
-- is hidden in its folder (0032's trigger, which copied them all).
DROP TRIGGER IF EXISTS messages_local_colours;
CREATE TRIGGER messages_local_colours AFTER INSERT ON messages
WHEN new.message_id_header IS NOT NULL
BEGIN
    UPDATE messages SET local_keywords_json = coalesce((
        SELECT json_group_array(j.value)
        FROM local_colours lc
        JOIN folders f ON f.account_id = lc.account_id
        JOIN json_each(CASE WHEN json_valid(lc.keywords_json) THEN lc.keywords_json ELSE '[]' END) j
        WHERE f.id = new.folder_id AND lc.message_id_header = new.message_id_header
          AND NOT EXISTS (
              SELECT 1 FROM local_colour_hidden x
              WHERE x.account_id = lc.account_id AND x.folder_id = new.folder_id
                AND x.message_id_header = new.message_id_header
                AND x.label = lower(j.value))
    ), '[]')
    WHERE id = new.id AND EXISTS (
        SELECT 1 FROM local_colours lc
        JOIN folders f ON f.account_id = lc.account_id
        WHERE f.id = new.folder_id AND lc.message_id_header = new.message_id_header
    );
END;
