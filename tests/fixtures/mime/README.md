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
