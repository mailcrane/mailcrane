# ManageSieve responses

Synthetic ManageSieve (RFC 5804) server responses, CRLF line endings. They seed
the `sieve_response` fuzz target (`cargo xtask fuzz sieve_response`).

- `greeting.sieve`: a capability greeting with STARTTLS.
- `listscripts.sieve`: `LISTSCRIPTS` with an active script and escapes.
- `getscript-quota.sieve`: a literal script, a quota refusal and a `BYE`.
- `listscripts-max.sieve`: `LISTSCRIPTS` at the default `max_lines` (10,000
  lines, one `ACTIVE`), within the default token cap (#1513).
