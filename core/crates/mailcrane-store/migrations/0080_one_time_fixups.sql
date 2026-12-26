-- Schema v80: the once-only clean-ups of stored values that SQL can't do
-- (#2577, shared with #2569).
--
-- A step that has to read a value with Rust (a URL parser, say) runs once
-- per database, when its name is not in this table, and writes its name in
-- the transaction that did its work. A second open finds the name and
-- reads nothing.
CREATE TABLE one_time_fixups (
    name TEXT PRIMARY KEY NOT NULL
) STRICT;
