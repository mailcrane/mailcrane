-- Schema v29: accounts the server signed out (#766). When a server rejects
-- an account's credentials explicitly (IMAP [AUTHENTICATIONFAILED] or
-- [EXPIRED], SMTP 535, JMAP 401, a refused OAuth refresh), the core records
-- it here, per scope: receiving (sync, IDLE), sending (SMTP, the outbox) or
-- rules (ManageSieve). While a row exists, nothing tries that login again:
-- many servers lock an account after a few failed logins, and our retries
-- would be exactly that. Signing in again (a new password or OAuth sign-in
-- checked against the server) deletes the rows. Kept across restarts, so
-- every screen and the drawer read one state.
--
-- method: 'password' or 'oauth'. scope: 'receiving', 'sending' or 'rules'.
-- since: Unix seconds of the first rejection.
CREATE TABLE sign_in_needed (
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    scope      TEXT NOT NULL CHECK (scope IN ('receiving', 'sending', 'rules')),
    method     TEXT NOT NULL CHECK (method IN ('password', 'oauth')),
    since      INTEGER NOT NULL,
    PRIMARY KEY (account_id, scope)
);
