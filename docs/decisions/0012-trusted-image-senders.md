# 12. Remote images for trusted senders: per sender or domain, authenticated only

- Status: accepted (the lead's decision on #555, specified by review and spec, 2026-11-29)
- Issue: #555

## Context

Remote images load only when the user taps "Load remote images", one message at a time (AGENTS.md §4.6).
Loading them tells the sender's server that the message was opened, and when and from where. Users who get
newsletters or receipts from the same senders every day have asked to stop tapping each time.

Two things make a plain "always load" risky. A global switch gives every sender, spammers included, a read
receipt. And the From header is free text: anyone can write `From: news@yourbank.example`, so trusting a From
value alone lets a forger who knows (or guesses) the list get the same treatment.

## Decision

- **Opt-in per sender or per domain, and no global setting.** From a message, the user chooses "Always for
  `<address>`" or "Always for `<domain>`". A domain entry covers every address at exactly that domain, not
  its subdomains (`example.com` doesn't cover `mail.example.com` or `example.com.evil.example`). Entries
  are per account (`trusted_image_senders`, unique on account, kind and value), and Settings lists and
  removes them. A removal takes effect on the next message opened. Since #2024 the list has its own page,
  "Pictures from senders you trust", opened from the account's page (that account only) or from Privacy &
  security (a section per account, a view over the same per-account lists, never one shared list). A removal
  there offers Undo, which adds the same account, kind and value back; the page can't add a new entry.
- **An entry counts only for an authenticated From.** Images load without asking only when the message has
  exactly one From address, the address or its domain is on the account's list, **and** the user's own
  provider's Authentication-Results say DKIM or DMARC passed for exactly that From domain. These are the
  results the sender check already trusts (`trusted_results_with`, with the account's
  `provider_authserv_id`, M5-07 and M5-08): a header the sender wrote is never read. A failing or missing
  check, a third-party DKIM signature (`header.d` of another domain) or a forged header asks first, as
  every other message does. The "Always for" choices are offered only for such an authenticated From
  (`image_trust_offer`), so the list never fills with values a forger chose.
- **Values are normalised in the core, never by the app**: lower-case, trimmed, a trailing dot dropped, IDN
  domains as A-labels (punycode, so a lookalike in another script is a different value), at most 254
  characters, and CR, LF, NUL, whitespace or address punctuation refused (`TrustedImagesFailure::Invalid`).
- **The fetch stays as private as the one-off load.** The trusted path is the same `allow_remote` page:
  `https:` images only, no cookies (the web view accepts none), no referrer (`<meta name="referrer"
  content="no-referrer">`), no credentials, no cache, the same request filter, and known tracking pixels
  removed as always. Trust changes *when* images load, not *how*.
- **Nothing about the list is logged**, neither values nor counts per sender.

## Why

- **Per sender, not global:** a read receipt is the sender's to earn, one sender at a time. A global switch
  is what every tracking-pixel vendor would want users to turn on.
- **Authenticated From, not From text:** without it, trust is a key anyone can copy. DKIM or DMARC for the
  exact From domain is the strongest signal a mail client has without verifying signatures itself, and the
  provider has already done that work. Requiring one of the two (not both) is close to the sender check's
  "Verified" chip (DMARC pass, or an aligned DKIM pass), but stricter for DKIM: the signature must be for
  exactly the From domain, not just aligned with it. SPF alone isn't enough: it covers the envelope
  sender, not the From the user sees.
- **Exact domains:** "and every subdomain" would let anyone who can send from any host under the domain,
  such as a shared marketing platform's `bounce.example.com`, inherit the trust. A user who wants a
  subdomain adds it too. This is about which *entry* matches the From: a trusted `example.com` covers only
  mail whose From domain is exactly `example.com`. How that From is authenticated is a separate question:
  a DKIM pass must be for exactly that domain, while a DMARC pass for it is accepted as the domain's owner
  configured it, relaxed alignment included (RFC 7489 §3.1). With DMARC, the owner of `example.com` has
  published which hosts may send as it, so mail that passes was sent with its approval.
- **Options we didn't pick:** a global "always load" (rejected by the lead); trusting contacts automatically
  (contacts are often addresses typed once, and the address book isn't authenticated); loading through a
  proxy (a network call ADR 0006 doesn't allow, and it would see every image).

## Consequences

- Senders whose provider doesn't sign their mail, and accounts whose provider adds no trusted
  Authentication-Results, can't be trusted this way: the one-off load is still there.
- A sender who changes provider or breaks their DKIM set-up silently drops back to asking. That's the safe
  direction.
- A trusted sender's ordinary images tell it when a message is opened, as the user chose. Known tracking
  pixels are still removed, as in every mode (`mailcrane-mime`'s sanitiser, M5-01).
- The list is per account. Trusting a sender in one account doesn't carry over to another.
