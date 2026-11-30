-- The connection that kept each colour on this device, per colour (#1129 item 2):
-- a JSON object from keyword (lowercase) to session id, on the shared copy
-- (local_colours) and on a row without a Message-ID (messages). One value per
-- copy, as 0038 kept it, let a second colour kept on another connection
-- overwrite the first's, so the first could be dropped while the connection
-- that kept it was still open, and lost when it ended.
--
-- A copy kept on this device is dropped only once the server proves it stores
-- the keyword for good, on a connection after the one that kept it has ended
-- (#1129). Copies from before 0038 have no session: they count as kept by an
-- earlier run of the app.
ALTER TABLE local_colours ADD COLUMN kept_sessions_json TEXT NOT NULL DEFAULT '{}';
ALTER TABLE messages ADD COLUMN local_kept_sessions_json TEXT NOT NULL DEFAULT '{}';

-- Each colour a copy holds gets the copy's one recorded session.
UPDATE local_colours SET kept_sessions_json = (
    SELECT json_group_object(lower(value), local_colours.kept_session)
    FROM json_each(local_colours.keywords_json)
)
WHERE kept_session IS NOT NULL AND json_valid(keywords_json);

UPDATE messages SET local_kept_sessions_json = (
    SELECT json_group_object(lower(value), messages.local_kept_session)
    FROM json_each(messages.local_keywords_json)
)
WHERE local_kept_session IS NOT NULL AND json_valid(local_keywords_json);

ALTER TABLE local_colours DROP COLUMN kept_session;
ALTER TABLE messages DROP COLUMN local_kept_session;
