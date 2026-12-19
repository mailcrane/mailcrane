-- Schema v72: no user name or password in a JMAP session URL (#2560).
--
-- Account setup stored the session URL as typed, so one entered as
-- `https://alice:app-password@jmap.example.com/` kept the password here in
-- plain text, outside the keystore (AGENTS.md §4.3). Setup now refuses such
-- a URL; this drops the user name and password from the ones already
-- stored. The account signs in with its own credential, never these.
--
-- The URL was written by the `url` crate, so it starts `https://` and its
-- authority ends at the first `/`; an `@` inside the user name or password
-- is percent-encoded, so the authority holds at most one raw `@`, the one
-- after the userinfo. An `@` in the path is left alone.
UPDATE accounts
SET jmap_session_url = 'https://' || substr(
        jmap_session_url,
        9 + instr(substr(jmap_session_url, 9, instr(substr(jmap_session_url, 9), '/') - 1), '@')
    )
WHERE jmap_session_url LIKE 'https://%'
    AND instr(substr(jmap_session_url, 9), '/') > 0
    AND instr(substr(jmap_session_url, 9, instr(substr(jmap_session_url, 9), '/') - 1), '@') > 0;
