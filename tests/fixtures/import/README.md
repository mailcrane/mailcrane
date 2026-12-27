# Import fixtures

Synthetic mail files for the import tests (#3026), using only
`example.org`, `example.com` and `example.net`. Every file here is
byte-exact (`tests/fixtures/** -text`): keep an editor from converting it.
`expected.tsv` lists, by hand, every message an import of these files
uploads, with the flags and date it gets.

- `three.mbox`: three messages laid out as the export of #3022 is to
  write them (RFC 4155, `From MAILER-DAEMON` separators, LF line ends).
  Every mbox is read as mboxo (#3131 review, #3135). The first has
  `Status: RO` and `X-Status: A` (read, answered) and two quoted body
  lines, `>From` and `>>From`, which stay as they are.
  The second is flagged (`X-Status: F`) and has a body line starting
  `From ` that is no separator (no date). The third is unread and has an
  `X-Status` letter nothing knows, which is ignored.
- `mboxo-crlf.mbox`: five messages, mboxo with CRLF line ends and no
  newline at the end. The body line `>From` stays as it is. The second
  message has the first one's Message-ID and is skipped as a duplicate; the
  third has no Message-ID (imported, and counted); the fourth is marked
  deleted (`X-Status: D`) and skipped; the fifth has a Latin-1 subject
  (not UTF-8) and a separator dated before 1970, so it is sent without a
  date.
- `uw-imap.mbox`: a UW-IMAP (Pine, Alpine) folder: its first message is
  the folder's internal data (`X-IMAP`), left out; then one message, a
  bounce from `MAILER-DAEMON` with a `>From` body line that stays.
- `eml-1.eml` to `eml-4.eml`: one message each, dated by their first
  `Received:` field (5 to 8 January 2024), not their `Date:`. With
  `../pgp/encrypted.eml` (dated by its `Date:`, having no `Received:`)
  they are the five files of the `.eml` test; the encrypted one must arrive
  byte for byte.
