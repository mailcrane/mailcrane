-- Schema v50: a JMAP first sync resumes and gives up (#1347), and folders cut
-- off before #1335 run it again (#1348).
--
-- `first_sync_failures`: how many first syncs in a row of a folder that
-- already holds mail failed for a reason that is the batch's fault (#1347).
-- Three of them count the folder as synced with what it has. A completed
-- first sync, and a folder forgotten for a refill, set it back to 0.
ALTER TABLE folders ADD COLUMN first_sync_failures INTEGER NOT NULL DEFAULT 0;

-- Before #1335 the first stored email marked a JMAP folder synced, so one cut
-- off after a batch kept its gap for good. Clearing it runs the first sync
-- once more for every JMAP folder; that run fetches only the ids of the
-- newest `initial_count` the folder doesn't hold, so a folder with no gap
-- costs one `Email/query`.
UPDATE folders SET uidvalidity = NULL
WHERE id IN (SELECT folder_id FROM jmap_mailboxes);
