-- Schema v85: when a once-only step last failed (#2916).
--
-- The whole-file rewrite of #2569 fails on a nearly full disk, or while
-- another connection holds the write lock, and used to be tried again at
-- every open: heavy I/O on a large mailbox. A failure writes its time here,
-- and the step waits some days before it tries again. A success deletes the
-- row. Kept apart from `one_time_fixups`, whose rows mean "done".
CREATE TABLE one_time_fixup_failures (
    name      TEXT PRIMARY KEY NOT NULL,
    failed_at INTEGER NOT NULL
) STRICT;
