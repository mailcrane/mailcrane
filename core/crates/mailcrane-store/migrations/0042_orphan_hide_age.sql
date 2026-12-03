-- Schema v42: colour hides left without their folder's rows age out (#1261).
--
-- A server expunge keeps a folder's hides (0041), since it can't be told
-- from another client's move. A message really deleted on the server, or
-- archived on Gmail, left them for good, and a much later copy in another
-- folder took them over.
--
-- `orphaned_at`: when the folder lost its last row of the message (Unix
-- seconds); NULL while it has one. `reset_orphan`: 1 when a folder reset
-- (UIDVALIDITY, JMAP `cannotCalculateChanges`) left it, whose message may
-- only not be loaded again yet: such a hide is never taken over by another
-- folder, and goes only after the time limit. `synced_at`: when the
-- folder's last sync started that finished. A sync drops an orphan hide
-- once every loaded folder of the account synced after it was orphaned, or
-- after the time limit.
ALTER TABLE local_colour_hidden ADD COLUMN orphaned_at INTEGER;
ALTER TABLE local_colour_hidden ADD COLUMN reset_orphan INTEGER NOT NULL DEFAULT 0;
ALTER TABLE folders ADD COLUMN synced_at INTEGER;
CREATE INDEX idx_local_colour_hidden_folder
    ON local_colour_hidden(folder_id, message_id_header);

-- Hides already left without a row start their wait now. One of a folder not
-- loaded (forgotten for a refill) is a reset's: it waits only for the limit.
-- A folder reset for a new UIDVALIDITY and not refilled yet can't be told
-- from a real delete here.
UPDATE local_colour_hidden SET orphaned_at = CAST(strftime('%s', 'now') AS INTEGER),
    reset_orphan = NOT EXISTS (
        SELECT 1 FROM folders f
        WHERE f.id = local_colour_hidden.folder_id AND f.uidvalidity IS NOT NULL)
WHERE NOT EXISTS (
    SELECT 1 FROM messages m
    WHERE m.folder_id = local_colour_hidden.folder_id
      AND m.message_id_header = local_colour_hidden.message_id_header);

CREATE TRIGGER messages_hidden_orphaned AFTER DELETE ON messages
WHEN old.message_id_header IS NOT NULL
BEGIN
    UPDATE local_colour_hidden SET orphaned_at = CAST(strftime('%s', 'now') AS INTEGER)
    WHERE folder_id = old.folder_id
      AND message_id_header = old.message_id_header
      AND orphaned_at IS NULL
      AND NOT EXISTS (
          SELECT 1 FROM messages m
          WHERE m.folder_id = old.folder_id
            AND m.message_id_header = old.message_id_header);
END;

-- 0041's trigger, except that a row takes over only hides a folder was left
-- with when it lost its last row (orphaned_at set; not a reset folder's,
-- reset_orphan, whose message may only not be loaded yet), the most recent first: that is the
-- folder another client's move took the message from. The folder's own
-- hides wait no more.
DROP TRIGGER IF EXISTS messages_local_colours;
CREATE TRIGGER messages_local_colours AFTER INSERT ON messages
WHEN new.message_id_header IS NOT NULL
BEGIN
    UPDATE OR IGNORE local_colour_hidden SET folder_id = new.folder_id
    WHERE message_id_header = new.message_id_header
      AND orphaned_at IS NOT NULL
      AND reset_orphan = 0
      AND folder_id = (
          SELECT x.folder_id FROM local_colour_hidden x
          JOIN folders f ON f.id = new.folder_id AND f.account_id = x.account_id
          WHERE x.message_id_header = new.message_id_header
            AND x.folder_id <> new.folder_id
            AND x.orphaned_at IS NOT NULL
            AND x.reset_orphan = 0
            AND NOT EXISTS (
                SELECT 1 FROM messages m
                WHERE m.folder_id = x.folder_id
                  AND m.message_id_header = new.message_id_header)
            AND NOT EXISTS (
                SELECT 1 FROM messages m
                WHERE m.folder_id = new.folder_id
                  AND m.message_id_header = new.message_id_header
                  AND m.id <> new.id)
            AND NOT EXISTS (
                SELECT 1 FROM local_colour_hidden y
                WHERE y.folder_id = new.folder_id
                  AND y.message_id_header = new.message_id_header)
          ORDER BY x.orphaned_at DESC, x.folder_id LIMIT 1);
    UPDATE local_colour_hidden SET orphaned_at = NULL, reset_orphan = 0
    WHERE folder_id = new.folder_id
      AND message_id_header = new.message_id_header
      AND orphaned_at IS NOT NULL;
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
