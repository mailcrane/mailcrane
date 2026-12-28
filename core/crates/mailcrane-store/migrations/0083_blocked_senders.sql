-- Blocked senders (#3017): per account, an exact address or a domain (with
-- its subdomains), chosen by the user. Their new inbox mail goes to the
-- Trash, by the server's Sieve script where the account has one and by the
-- local rules otherwise. Values are normalised by mailcrane-core
-- (lower-case, IDN as A-labels) before they get here.
CREATE TABLE blocked_senders (
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    kind       TEXT NOT NULL CHECK (kind IN ('address', 'domain')),
    value      TEXT NOT NULL CHECK (length(value) BETWEEN 1 AND 254),
    created_at INTEGER NOT NULL,
    UNIQUE (account_id, kind, value)
);

-- Rule conditions gain an exact From address and a From domain. SQLite can't
-- change a CHECK in place, so the table is rebuilt; no other table refers to it.
CREATE TABLE rule_conditions_new (
    rule_id  INTEGER NOT NULL REFERENCES rules(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    kind     TEXT NOT NULL CHECK (kind IN
             ('from', 'to_cc', 'subject', 'has_attachment', 'list_id', 'older_than_days',
              'from_address', 'from_domain')),
    value    TEXT NOT NULL DEFAULT ''
);
INSERT INTO rule_conditions_new (rule_id, position, kind, value)
    SELECT rule_id, position, kind, value FROM rule_conditions;
DROP TABLE rule_conditions;
ALTER TABLE rule_conditions_new RENAME TO rule_conditions;
CREATE INDEX idx_rule_conditions_rule ON rule_conditions (rule_id);
