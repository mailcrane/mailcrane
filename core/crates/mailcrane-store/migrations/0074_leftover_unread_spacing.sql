-- Schema v74: when a draft leftover's copies last counted as an unread pass
-- (#2517).
--
-- Upload passes run on every sync and after every action replay, so a
-- server that refuses a FETCH for a few minutes used up all of #2478's
-- passes at once. A pass now counts only when the spacing since the last
-- counted one has passed; this is that time (unix seconds). Rows from
-- before this, and new ones, start at 0, so their next pass counts at once.
ALTER TABLE draft_upload_leftovers ADD COLUMN unread_last_at INTEGER NOT NULL DEFAULT 0;
