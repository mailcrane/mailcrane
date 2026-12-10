-- Schema v57: how a JMAP account signs in (#1194). 0: its password, sent
-- as HTTP Basic (RFC 7617); 1: an API token, sent as a Bearer token
-- (RFC 6750 §2.1), as Fastmail requires. The secret itself stays in the
-- keystore with the other passwords; only its kind is here. Every account
-- before this one signs in with its password.
ALTER TABLE accounts ADD COLUMN jmap_bearer INTEGER NOT NULL DEFAULT 0 CHECK (jmap_bearer IN (0, 1));
