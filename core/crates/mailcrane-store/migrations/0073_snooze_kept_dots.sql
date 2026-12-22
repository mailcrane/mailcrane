-- Schema v73: forget a kept snooze sender that reads as a domain (#2690).
--
-- A snooze keeps its message's sender for the "back from snooze" notice,
-- which can outlive the row (#1386). Since #1466 a name holding a dot is
-- kept as its address instead, as the look-alike check can't run later;
-- but the rule only knew four dots until #2685, and before #1466 any name
-- was kept. So a name such as `security@yourbank｡example` (U+FF61), saved
-- then, can still be named by a notice with no row left to check it.
--
-- Such a kept sender is blanked, in the snoozes and in the notices not yet
-- shown (an acknowledged notice is deleted): the wake then picks the
-- sender from the row again, as the rule now does, and a notice with no
-- row is named by its subject alone. `has_a_dot` is the store's look-alike
-- dot list (`repo/snooze.rs`), registered before any migration runs.
--
-- A kept address holds a dot too and is blanked with them: a name saved
-- before #1466 can be shaped exactly as an address, so the two can't be
-- told apart here (#2690 self-review). The wake reads the address from the
-- row again; with the row gone, the subject names the notice.
UPDATE snoozes SET sender = '' WHERE has_a_dot(sender);

UPDATE snooze_notices SET sender = '' WHERE has_a_dot(sender);
