# Calendar fixtures

Every file here is synthetic (#263). They use only `example.org`,
`example.com` and `example.net`, and contain no real people, accounts or
events. They're shaped like what the main calendar programs send (RFC 5545,
RFC 5546), and are read by the `mailcrane-mime` calendar tests and the
`ics_parse` fuzz target. The invite messages that carry some of them are in
`../mime/invite-*.eml`.

The local times below were worked out by hand from each file's own
VTIMEZONE rules (or, for an IANA TZID, from the zone's published rules), so
the tests check the reader against something other than itself. In 2026
the EU changes clocks on 29 March and 25 October, the US on 8 March and
1 November.

| File | Shaped like | Start as read | Offset | Start in UTC |
|------|-------------|---------------|--------|--------------|
| `google-iana.ics` | Google Calendar, IANA TZID, weekly | Zoned 2026-12-10 09:00 `Europe/Berlin` | (app: +01:00) | 08:00 |
| `outlook-windows.ics` | Exchange, Windows TZID with VTIMEZONE, summer | Offset 2026-07-15 14:00 | +02:00 (120) | 12:00 |
| `outlook-winter.ics` | the same zone in winter | Offset 2026-12-15 10:00 | +01:00 (60) | 09:00 |
| `outlook-dst-gap.ics` | Exchange, US Eastern, in the weeks the US is on summer time and the EU isn't | Offset 2026-03-20 09:00 | −04:00 (−240) | 13:00 |
| `thunderbird.ics` | Thunderbird, IANA TZID with VTIMEZONE, DURATION | Zoned 2027-01-06 19:00 `Europe/London`, ends 21:00 | (app: +00:00) | 19:00 |
| `utc.ics` | a UTC time and DURATION | Utc 2026-12-04 15:00, ends 16:30 | — | 15:00 |
| `floating.ics` | no zone at all, METHOD:PUBLISH | Floating 2026-12-24 18:00 | — | — |
| `all-day.ics` | a whole day (`VALUE=DATE`) | AllDay 2026-12-31, DTEND 2027-01-01 | — | — |
| `cancel.ics` | Google's cancellation of `google-iana.ics` (SEQUENCE 1) | Zoned 2026-12-10 09:00 | — | — |
| `occurrence.ics` | Exchange, one moved occurrence (RECURRENCE-ID only) | Offset 2026-07-16 11:30 | +02:00 (120) | 09:30 |
| `hostile-bidi.ics` | bidi controls in SUMMARY, LOCATION and CN | Utc 2026-12-04 15:00 | — | 15:00 |
| `hostile-bare-cr.ics` | bare CRs (no LF) in TZOFFSETFROM and RECURRENCE-ID that try to add an ATTENDEE to the reply | Offset 2026-12-04 09:00 | +01:00 (60) | 08:00 |
| `stopped-dst.ics` | a zone whose DST stopped for good in February 2019 (both RRULEs end with UNTIL) | Offset 2026-01-15 10:00 | −03:00 (−180) | 13:00 |
