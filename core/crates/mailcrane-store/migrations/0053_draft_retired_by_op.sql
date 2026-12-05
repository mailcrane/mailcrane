-- Schema v53: a draft whose server copy the user deletes, or moves out of the Drafts
-- folder, goes with that copy (#1476). When a move or expunge is queued, each draft
-- that owns one of its copies records the op here. When the op completes, those
-- drafts are deleted; until then none of them is uploaded. An Undo, a refusal or a
-- folder reset removes the op, and a draft that points at an op that no longer exists
-- is an ordinary draft again (op ids are never reused, 0027). A draft that gets its
-- copy back later (Undo send, #1042) is a new row without the mark.
ALTER TABLE drafts ADD COLUMN retired_by_op INTEGER;
