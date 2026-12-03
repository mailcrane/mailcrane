-- Schema v43: answers to calendar invites (#263).
--
-- One row per event (or per changed occurrence: `recurrence_id`, '' for
-- the whole event) the user answered from an invite, so the invite shows
-- the answer and no buttons until the organizer sends an update (a higher
-- SEQUENCE). Nothing of the event is kept but its UID.
--
-- `state` follows the outbox message carrying the reply (`outbox_id`):
-- 'pending' while it waits or is sent, 'sent' once the server took it,
-- 'failed' if it failed for good (the invite can be answered again). The
-- triggers below keep it in step, whichever code path moves the message.
--
-- `prev_sequence`, `prev_partstat` and `prev_replied_at` keep the answer
-- already sent for an earlier version while the answer to a newer one
-- hasn't gone yet: taking the newer one back (undo) brings the earlier one
-- back, instead of forgetting both, and while the newer one has failed the
-- earlier one is the answer that holds.
CREATE TABLE invite_replies (
    account_id    INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    ical_uid      TEXT NOT NULL CHECK (length(ical_uid) BETWEEN 1 AND 1024),
    recurrence_id TEXT NOT NULL DEFAULT '' CHECK (length(recurrence_id) <= 1024),
    sequence      INTEGER NOT NULL CHECK (sequence >= 0),
    partstat      TEXT NOT NULL CHECK (partstat IN ('accepted', 'tentative', 'declined')),
    state         TEXT NOT NULL CHECK (state IN ('pending', 'sent', 'failed')),
    outbox_id     INTEGER,
    replied_at    INTEGER NOT NULL,
    prev_sequence INTEGER CHECK (prev_sequence >= 0),
    prev_partstat TEXT CHECK (prev_partstat IN ('accepted', 'tentative', 'declined')),
    prev_replied_at INTEGER,
    CHECK ((prev_sequence IS NULL) = (prev_partstat IS NULL)
       AND (prev_sequence IS NULL) = (prev_replied_at IS NULL)),
    PRIMARY KEY (account_id, ical_uid, recurrence_id)
);
CREATE INDEX idx_invite_replies_outbox ON invite_replies(outbox_id);

CREATE TRIGGER outbox_invite_reply_state AFTER UPDATE OF state ON outbox
WHEN new.state IN ('sent', 'failed', 'queued') AND new.state <> old.state
BEGIN
    UPDATE invite_replies
    SET state = CASE new.state WHEN 'sent' THEN 'sent' WHEN 'failed' THEN 'failed' ELSE 'pending' END,
        prev_sequence = CASE new.state WHEN 'sent' THEN NULL ELSE prev_sequence END,
        prev_partstat = CASE new.state WHEN 'sent' THEN NULL ELSE prev_partstat END,
        prev_replied_at = CASE new.state WHEN 'sent' THEN NULL ELSE prev_replied_at END
    WHERE outbox_id = new.id AND state <> 'sent';
END;

-- A reply deleted from the outbox before it went brings back the answer
-- sent for an earlier version, if there was one, and otherwise leaves the
-- invite unanswered.
CREATE TRIGGER outbox_invite_reply_deleted AFTER DELETE ON outbox
BEGIN
    UPDATE invite_replies
    SET sequence = prev_sequence, partstat = prev_partstat, replied_at = prev_replied_at,
        state = 'sent', outbox_id = NULL,
        prev_sequence = NULL, prev_partstat = NULL, prev_replied_at = NULL
    WHERE outbox_id = old.id AND state <> 'sent' AND prev_sequence IS NOT NULL;
    DELETE FROM invite_replies WHERE outbox_id = old.id AND state <> 'sent';
END;
