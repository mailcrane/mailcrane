# 14. Colour flags use Thunderbird's tag keywords

- Status: accepted (the lead accepted the spec's choices on #262, 2026-11-28)
- Issue: #262

## Context

Users want to mark messages with a few colours (Important, Work, ...) and see the same marks in their
desktop client. IMAP and JMAP have no colour attribute, but both carry arbitrary keywords on a message
(RFC 9051 §2.3.2, RFC 8621 §4.1.1). Thunderbird, the most common desktop client that shows such marks,
stores its five default tags as the keywords `$label1` to `$label5`.

## Decision

- **Five fixed labels**, on Thunderbird's keywords:

  | Label | Keyword | Colour |
  |---|---|---|
  | Important | `$label1` | red |
  | Work | `$label2` | orange |
  | Personal | `$label3` | green |
  | To do | `$label4` | blue |
  | Later | `$label5` | purple |

- **Names are the app's own** (localised strings), as in Thunderbird, where tag names aren't synced either.
  There is no account-level label table and no renaming for the alpha.
- **Separate from the star** (`\Flagged`): setting a colour doesn't star a message, and the reverse.
- **Keywords are matched without case** (`$Label2` is Work), and written in lower case. JMAP keywords are
  case-insensitive (RFC 8621 §4.1.1), and the same lower-case atoms are sent there as `keywords/$labelN`.
- **Only these five atoms are ever written.** A queued action carries a `ColourLabel`, never keyword text,
  so nothing from outside reaches a server command. Every other keyword (`$Junk`, `$snoozed-until-…`,
  another client's own) is kept as it is.
- **Reading is bounded**: at most 256 keywords of at most 256 bytes are looked at, duplicates count once,
  and unreadable `keywords_json` counts as none. Keywords come from the account's own server and are only
  displayed, never acted on.
- **Servers that can't store new keywords** (no `\*` in `PERMANENTFLAGS`, RFC 9051 §7.1): the colour is
  kept on this device only, with a one-time notice. Nothing fails silently (#262 part A2 decides where
  the local-only flags live).
- **A message in several folders** (Gmail labels): the colour applies per message row, as the star does.

## Consequences

- Marks match Thunderbird with no setup, in both directions, after one sync.
- Other clients' tags beyond the five don't show here. Custom names and more labels would need a later
  change (an account-level table) and a new decision.
- The action queue gained two kinds (`keyword_add`, `keyword_remove`) and a `keyword` column (migration
  0031).
