-- Schema v81: Compose's "Keep photo details" (#3013).
--
-- Sending removes location, camera and owner details from attached photos
-- unless the draft says to keep them. Kept with the draft and the outbox
-- message, so Undo and Edit bring the choice back. Every draft before this
-- removes them, as a new one does.
ALTER TABLE drafts ADD COLUMN keep_photo_details INTEGER NOT NULL DEFAULT 0
    CHECK (keep_photo_details IN (0, 1));
ALTER TABLE outbox ADD COLUMN keep_photo_details INTEGER NOT NULL DEFAULT 0
    CHECK (keep_photo_details IN (0, 1));

-- outbox_deleted holds every column of outbox (#1364).
ALTER TABLE outbox_deleted ADD COLUMN keep_photo_details INTEGER NOT NULL DEFAULT 0
    CHECK (keep_photo_details IN (0, 1));
