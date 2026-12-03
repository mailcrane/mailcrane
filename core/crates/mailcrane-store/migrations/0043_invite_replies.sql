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
CREATE TABLE invite_replies (
    account_id    INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    ical_uid      TEXT NOT NULL CHECK (length(ical_uid) BETWEEN 1 AND 1024),
    recurrence_id TEXT NOT NULL DEFAULT '' CHECK (length(recurrence_id) <= 1024),
    sequence      INTEGER NOT NULL CHECK (sequence >= 0),
    partstat      TEXT NOT NULL CHECK (partstat IN ('accepted', 'tentative', 'declined')),
    state         TEXT NOT NULL CHECK (state IN ('pending', 'sent', 'failed')),
    outbox_id     INTEGER,
    replied_at    INTEGER NOT NULL,
    PRIMARY KEY (account_id, ical_uid, recurrence_id)
);
CREATE INDEX idx_invite_replies_outbox ON invite_replies(outbox_id);

CREATE TRIGGER outbox_invite_reply_state AFTER UPDATE OF state ON outbox
WHEN new.state IN ('sent', 'failed', 'queued') AND new.state <> old.state
BEGIN
    UPDATE invite_replies
    SET state = CASE new.state WHEN 'sent' THEN 'sent' WHEN 'failed' THEN 'failed' ELSE 'pending' END
    WHERE outbox_id = new.id AND state <> 'sent';
END;

-- A reply deleted from the outbox before it went leaves the invite
-- unanswered.
CREATE TRIGGER outbox_invite_reply_deleted AFTER DELETE ON outbox
BEGIN
    DELETE FROM invite_replies WHERE outbox_id = old.id AND state <> 'sent';
END;
