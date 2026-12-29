-- Schema v92: a placeholder read at last counts its sender as a correspondent (#3229).
--
-- A placeholder row (0090's `unreadable`) is inserted with no sender, so
-- correspondents_received (0027, AFTER INSERT) counts nothing for it. Its sender comes later,
-- when a header read writes over the row (the upsert's ON CONFLICT DO UPDATE, which sets
-- unreadable back to 0), and no trigger counted that. correspondents_received_gone (0027,
-- AFTER DELETE) still took one off when the row went, so deleting a placeholder read at last
-- took the count of its sender's other messages down, and the sender could drop out of
-- list_correspondents while their mail was still there.
--
-- This counts the row as the insert trigger would have, once, as it stops being a placeholder:
-- the same conditions and the same upsert of correspondents as correspondents_received. A later
-- ordinary re-read of the row isn't a placeholder turning real (OLD.unreadable is 0), so it
-- adds nothing. A placeholder has no sender (OLD.from_addr IS NULL); one that somehow had one
-- was counted by the insert trigger already, so it isn't counted again.
--
-- Placeholders already read at last before this migration stay uncounted: nothing tells them
-- apart from other rows now, and recounting every sender could undo counts made on purpose.
-- A later migration that rebuilds messages drops this trigger with the old table and must
-- create it again, as 0027 did for the triggers before it.
CREATE TRIGGER correspondents_received_placeholder AFTER UPDATE OF unreadable ON messages
WHEN OLD.unreadable = 1 AND NEW.unreadable = 0 AND OLD.from_addr IS NULL
    AND NEW.from_addr IS NOT NULL AND trim(NEW.from_addr) <> ''
    AND instr(NEW.from_addr, '@') > 0
    AND COALESCE((SELECT role FROM folders WHERE id = NEW.folder_id), '')
        NOT IN ('sent', 'drafts', 'trash', 'spam', 'all')
    AND lower(NEW.from_addr) NOT LIKE '%noreply%'
    AND lower(NEW.from_addr) NOT LIKE '%no-reply%'
    AND lower(NEW.from_addr) NOT LIKE '%no!_reply%' ESCAPE '!'
    AND lower(NEW.from_addr) NOT LIKE '%donotreply%'
    AND lower(NEW.from_addr) NOT LIKE '%do-not-reply%'
    AND lower(NEW.from_addr) NOT LIKE 'mailer-daemon@%'
BEGIN
    INSERT INTO correspondents (account_id, email, name, received_from_count, last_seen_at)
    VALUES (
        (SELECT account_id FROM folders WHERE id = NEW.folder_id),
        lower(trim(NEW.from_addr)),
        COALESCE(trim(NEW.from_name), ''),
        1,
        NEW.date
    )
    ON CONFLICT (account_id, email) DO UPDATE SET
        received_from_count = received_from_count + 1,
        last_seen_at = max(last_seen_at, excluded.last_seen_at),
        name = CASE WHEN excluded.name <> '' THEN excluded.name ELSE name END;
END;
