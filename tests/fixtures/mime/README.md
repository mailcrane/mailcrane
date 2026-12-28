# MIME fixtures

Every file here is synthetic. They use only `example.org`, `example.com` and
`example.net`, and contain no real people, accounts or messages. They are
shared by the `mailcrane-mime` tests and the fuzz targets.

The one exception is the `auth-dkim-*-tenant` fixtures, which test shared
hosting and dynamic-DNS suffixes (`herokuapp.com`, `eu.org`, `ddns.me`) and
so must sit under them. Their tenant labels start with `example-`
(`example-alice.ddns.me`) and stand for no real site.

`bare-lf-headers.eml` ends its lines in a bare LF, not CRLF, on purpose
(#1469). Like every `.eml` here it is byte-exact (`*.eml -text`), so keep
an editor from converting it.

`attachment-filename-flood.eml` gives one attachment 5,000 empty
`filename=""` parameters in a folded `Content-Disposition` (#1884). The
MIME test checks it keeps no name, as IMAP's BODYSTRUCTURE scan does for the
same part (that side is tested in `mailcrane-imap`'s parser tests).

`draft-as-appended.eml` is a draft copy as this app APPENDs it, and
`draft-as-stored-rewritten.eml` the same draft as a server that rewrites what
it stores keeps it (#2227): headers added, `Date` replaced, `To` in lower
case, the encoded-word `Subject` and `Content-Type` folded anew, bare LF line
ends and empty lines after the body. The drafts tests check both hash alike.

`composed-smime-signed.eml` and `composed-smime-enveloped.eml` are what the
S/MIME builders write (#668) for the same draft as the `composed-pgp-*`
files: `multipart/signed` with an `application/pkcs7-signature` part, and
`application/pkcs7-mime; smime-type=enveloped-data`. The CMS inside is a real
one from `tests/fixtures/smime/` but not over this text, so the signature
doesn't verify. The parse tests check that smime.p7s is a protocol part,
never listed, and that the enveloped one reads as S/MIME enveloped.
`smime_wrappers_match_golden_fixtures` rewrites them with
`MAILCRANE_BLESS=1`.

`invite-organiser-mismatch.eml` is an invitation from `mallory@example.com`
whose ORGANIZER is `"CEO" <ceo@example.net>` (#2667), to the dev-mail user
`test@example.org`: the invite card warns that it was sent by Mallory's
address, not by the organiser, and still offers the buttons.

`invite-organiser-same-provider.eml` is an invitation from
`mallory@example.com` whose ORGANIZER is `"CEO" <ceo.company@example.com>`,
another account at the same provider (#2670): the invite card names Mallory's
address in a neutral "Sent by" line, without #2667's warning.

`rtl-hard-wrapped.eml` is an Arabic paragraph hard-wrapped at the sender, its
second line starting with a Latin word and its third with a number, then an
English paragraph whose second line starts with an Arabic word (#1867). The
reader shows every line of each paragraph in that paragraph's direction.

`rtl-wrapped-qa/` holds the other device cases of #1867's QA recipe, one
plain-text message each, to `test@example.org`, for QA to deliver as a
folder with `scripts/fleet/qa/deliver.ps1`. Each line
keeps its own direction:

- `case3-ordinary-english.eml`, "1867 case 3: ordinary English": a short
  English note, laid out exactly as before.
- `case4-two-short-lines.eml`, "1867 case 4: two short lines": a short
  English sentence, then its Arabic translation.
- `case5-sentence-and-translation.eml`, "1867 case 5: sentence and
  translation": the same with sentences long enough to look wrapped.
- `case6-long-unwrapped-line.eml`, "1867 case 6: long unwrapped English
  line": an Arabic line, then one unwrapped English line of 437 characters
  that names an Arabic word.

Three invitations to `test@example.org` for #2675:

| Fixture | From | ORGANIZER | The card's line |
| --- | --- | --- | --- |
| `invite-organiser-sent-by.eml` | `assistant@corp.example` | `boss@company.example`, `SENT-BY` `assistant@corp.example` | "Sent by assistant@corp.example for the organiser (the sender says so)", neutral |
| `invite-organiser-calendar-id.eml` | `colleague@company.example` | `abc123@group.calendar.google.com`, a shared Google calendar | "Sent by colleague@company.example; the organiser is a shared calendar (the sender says so)", neutral |
| `invite-organiser-same-org-failed.eml` | `ceo@company.example` | `ceo@company.example` | "Sent by ceo@company.example. The sender check failed for this address", a warning |

The last has the provider's `Authentication-Results` (`mx1.example.org`,
`dmarc=fail`) above its `Received` header, as `auth-fail.eml`: it is read as the provider's while the
account has no other authserv-id set.

`long-link-plain.eml` holds a 20,020-character plain-text link and
`long-link-html.eml` a 10,020-character `href`, each beside a short one
(#3127): over the app's 8,192-character link cap, for QA to tap on a device.
Both are quoted-printable, so no line is over 76 characters, and the decoded
link is one line.

`unsubscribe-oneclick.eml` and `unsubscribe-oneclick-only.eml` offer
one-click unsubscribe (#3161), with a DKIM pass for the From domain above
their own `Received`, so the app trusts it once they are APPENDed, and a
`DKIM-Signature` for that domain whose `h=` covers `List-Unsubscribe` and
`List-Unsubscribe-Post` (RFC 8058 §4, #3185). Their link's
host is under `.invalid` (RFC 6761 §6.4), so every one-click request fails to
connect: QA uses them for the network-failure cases on a device. The first
also offers a mailto to fall back to; the second offers nothing else.

`unsubscribe-oneclick-unsigned-fields.eml` is the first with a signature
whose `h=` leaves out both unsubscribe fields (#3185): the DKIM pass is
aligned with From, but the app offers the mailto and the page, never
one-click.

`unsubscribe-http-only.eml` offers only a plain `http:` unsubscribe page,
`<http://lists.example.org/u?id=1>`, with `List-Unsubscribe-Post:
List-Unsubscribe=One-Click` (#3160). The app offers the page in the browser
after a confirmation with the "Not secure" warning, and never one-click: RFC
8058 §3.1 posts only to `https:`.

The `link-*.eml` files are plain-text messages, subjects "3168 link 1" to
"3168 link 7", whose links hold bidi controls or invisible characters
(#3168): an override before the scheme, an override inside the link, a link
in an LRI isolate, a closed override then an open one, a ZWNJ in a Persian
path, a ZWJ emoji sequence, and the word joiner, soft hyphen, combining
grapheme joiner, Hangul filler and a tag character. Each body says what QA
should see; the characters are written as quoted-printable escapes. QA
delivers them one file at a time with `scripts/fleet/qa/deliver.ps1`
(this folder holds more than its 20-file limit).
