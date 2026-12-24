-- Schema v75: a digest of the decoded fields of each message an unfinished
-- draft upload sent (#2515).
--
-- A server without UIDPLUS that rewrites a stored draft (re-encoding,
-- rewrapping, new boundaries) leaves a copy that misses every byte hash in
-- upload_hashes, so the next upload would keep the user's own old version
-- as a conflict draft. The digest is of what the copy decodes to, 32 bytes
-- per try, newest last, like upload_hashes: no text of the draft is stored.
-- Cleared wherever upload_hashes is.
ALTER TABLE drafts ADD COLUMN upload_field_hashes BLOB;
