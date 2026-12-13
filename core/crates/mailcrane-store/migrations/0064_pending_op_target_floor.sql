-- Schema v64: where a move without MOVE may already have put its copy (#2197).
--
-- target_uidvalidity, target_uidnext: the destination's UIDVALIDITY and UIDNEXT (RFC 9051
-- §2.3.1.1), recorded before the move's first UID COPY. A COPY whose OK never arrived may still
-- have run on the server; the replay then searches the destination, at or above this UIDNEXT, for
-- each message's Message-ID before it copies again. Both NULL until recorded (every op queued
-- before this, and every op but a move without MOVE).
ALTER TABLE pending_ops ADD COLUMN target_uidvalidity INTEGER;
ALTER TABLE pending_ops ADD COLUMN target_uidnext INTEGER;
