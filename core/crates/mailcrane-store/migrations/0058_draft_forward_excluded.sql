-- Schema v58: the forwarded files the user removed from a forward (#1349). A forward keeps
-- only a reference to its original (forward_of); the original's files are read from its
-- body when the message is sent. This holds the positions, in the order the reader lists
-- the original's files, that are left out: a JSON array of integers such as [0,2]. NULL,
-- and every draft before this one, leaves nothing out.
ALTER TABLE drafts ADD COLUMN forward_excluded TEXT;
