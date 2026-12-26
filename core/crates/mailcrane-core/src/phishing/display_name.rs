//! Display-name spoofing (M5-07, rule C): a From name that shows an
//! address, or a bare domain, from another organisation than the address
//! the message really came from, such as `"ceo@example.com"
//! <x@example.net>`.

use mailcrane_mime::auth::org_domain;

/// Only this much of a display name is looked at.
const MAX_NAME_CHARS: usize = 4096;

/// The longest claimed or real address put in a warning.
const MAX_SHOWN_CHARS: usize = 320;

/// A From name that claims to be someone the message isn't from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayNameWarning {
    /// The address or domain the name shows, as normalised for comparison.
    pub claimed: String,
    /// The address the message is really from.
    pub actual: String,
    /// The claim is in the From address itself, before its last `@`, not in
    /// the name (#2672 review): `security@yourbank.example@x`.
    pub in_address: bool,
}

/// Rule C for one From address: `name` decoded, `email` the real address.
pub fn display_name_warning(name: &str, email: &str) -> Option<DisplayNameWarning> {
    let real = Real {
        org: real_org(email)?,
        shown: shown_domain(email),
    };
    let claimed = claimed_in(name, Some(&real))?;
    Some(DisplayNameWarning {
        claimed,
        actual: email.chars().take(MAX_SHOWN_CHARS).collect(),
        in_address: false,
    })
}

/// Rule C for a From address that claims another organisation by itself
/// through a second `@` (#2672 review): `security@yourbank.example@x` shows
/// the bank's address but comes from `x`, whatever its name says. `None`
/// without an organisation after the last `@` (nothing to set the claim
/// against: clients then show no sender, [`self_claim`]) or without a claim.
pub fn address_claim_warning(email: &str) -> Option<DisplayNameWarning> {
    real_org(email)?;
    let claimed = self_claim(email)?;
    Some(DisplayNameWarning {
        claimed,
        actual: email.chars().take(MAX_SHOWN_CHARS).collect(),
        in_address: true,
    })
}

/// The organisation an address belongs to (#2667), by the rule
/// [`display_name_warning`] compares with: the registrable domain of the
/// part after the last `@`, in its ASCII (punycode) form and any case, so
/// `bob@company.example` and `calendar@Corp.Company.Example` give the same.
/// `None` without an `@`, or with nothing after it to compare.
pub fn address_organisation(email: &str) -> Option<String> {
    real_org(email)
}

/// The address or bare domain a From `name` shows when `email` gives it
/// nothing to be checked against (#2665): no `@`, as with a missing or
/// unparseable address, or no organisation after it. Any address or domain
/// is then a claim, since nothing backs it: `"security@yourbank.example"`
/// with no address must not show as the sender. `None` when `email` has an
/// organisation ([`display_name_warning`] decides then) or `name` shows
/// neither. The same detection as [`display_name_warning`].
pub fn unbacked_claim(name: &str, email: &str) -> Option<String> {
    if real_org(email).is_some() {
        return None;
    }
    claimed_in(name, None)
}

/// Whether `name`, beside the real address `email`, claims another
/// organisation (#2723): a look-alike of one ([`display_name_warning`]) or an
/// address or domain with no usable address to back it ([`unbacked_claim`]).
/// The one rule for a name shown where the From banner can't stand beside it,
/// the reader's To and Cc rows and the sender rows of the lists among them
/// (`sender::shown_sender_name`), and for the names a reply carries into a new
/// message's To and Cc (`compose::reply`). `email` is read as it is shown, each
/// hidden character a U+FFFD ([`mailcrane_mime::address_chars`]), so a forged
/// domain is another organisation's.
pub fn name_claims_other(name: &str, email: &str) -> bool {
    let email = mailcrane_mime::address_chars(email);
    let claims = |name: &str| {
        display_name_warning(name, &email).is_some() || unbacked_claim(name, &email).is_some()
    };
    // Also the name as it reads once padding is gone (#2723 review): `normalise` counts spaces, NBSP and combining
    // marks towards its cap, so 5,000 of them in front of `ceo@example.com` fill it before the claim, which the
    // entry a reply writes (parsed back trimmed and collapsed) and the reader's cut line both show.
    claims(name) || claims(&without_padding(name))
}

/// `name` with its non-spacing marks and default-ignorable characters (Hangul fillers, braille blank) dropped (not the joiners ZWNJ and ZWJ) and each run of whitespace (NBSP and the other spaces too) made one
/// space, trimmed: what is left of a name padded to fill [`MAX_NAME_CHARS`].
fn without_padding(name: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for c in name.chars().filter(|&c| {
        // ZWNJ and ZWJ stay: a name that is the sender's own IDN address
        // carries the joiners its script needs, and padding is not made of
        // them (the claim check itself drops them from a Latin label, #2614).
        !mailcrane_mime::is_non_spacing_mark(c)
            && (c == '\u{200c}' || c == '\u{200d}' || !mailcrane_mime::is_default_ignorable(c))
    }) {
        if c.is_whitespace() {
            gap = !out.is_empty();
            continue;
        }
        if gap {
            out.push(' ');
            gap = false;
        }
        out.push(c);
    }
    out
}

/// The address a message is really from, as the claims are compared with.
struct Real {
    /// Its organisation ([`real_org`]).
    org: String,
    /// Its domain read as the name is ([`normalise`]): a name that shows
    /// exactly this domain shows the real one, as written, though the
    /// dots `normalise` reads in it give another organisation
    /// (`info@col·legi.cat`, #2700 review).
    shown: Option<String>,
}

/// The domain after the last `@` of `email` (in Unicode, from punycode)
/// read as a name is, without a trailing dot; `None` without one. The
/// domain [`real_domain`] checks (blanks trimmed, hidden characters marked).
fn shown_domain(email: &str) -> Option<String> {
    let domain = &real_domain(email)?;
    // A punycode From (`info@xn--collegi-xma.cat`) as the name writes it
    // (#2700 review round 2); a domain that doesn't convert as it is.
    let unicode = url::quirks::domain_to_unicode(domain);
    let shown = normalise(if unicode.is_empty() { domain } else { &unicode });
    let shown = shown.trim_end_matches('.');
    (!shown.is_empty()).then(|| shown.to_owned())
}

/// The address or bare domain an address with no organisation shows by
/// itself (#2672): `yourbank.example` or `security@yourbank.example@`, which
/// a mail parser can return for `<yourbank.example>`. Shown as the sender,
/// it would claim that organisation with nothing to check it against, so
/// it must not show. With an organisation, an address claims one only
/// through a second `@` (#2672 self-review): `security@yourbank.example@x`
/// shows the bank's address before its last `@`, which is checked as a
/// name would be against the address. `None` for an address that shows no
/// other organisation's (`john.smith@example.com`: a local part without an
/// `@` is never read as a domain).
pub fn self_claim(addr: &str) -> Option<String> {
    // Each hidden character a U+FFFD, as the name check reads the address
    // (#2672 review): IDNA would drop one after the last `@`, making
    // `security@yourbank.example@yourbank.example\u{AD}` the bank's own.
    // Blanks around the address name nothing (self-review): kept, they
    // would make `ann@example.org ` another organisation than its own.
    let addr = &mailcrane_mime::address_chars(addr.trim());
    // `yourbank.example@` (or `@@`, or with blanks after) has no
    // organisation (blanks may read as one) and no address token either, so
    // the bare domain is read with those trailing characters trimmed, and
    // checked as a name would be (#2672 review).
    let trimmed = addr.trim_end_matches(|c: char| c == '@' || c.is_whitespace());
    let trimmed_claim = || {
        if trimmed == addr {
            return None;
        }
        unbacked_claim(trimmed, addr)
            .or_else(|| display_name_warning(trimmed, addr).map(|w| w.claimed))
    };
    unbacked_claim(addr, addr)
        .or_else(trimmed_claim)
        .or_else(|| {
            let (local, _) = addr.rsplit_once('@')?;
            // Any `@` the name check reads as one, fullwidth and small
            // included (self-review), as `normalise` maps them.
            if !local.contains(['@', '\u{FF20}', '\u{FE6B}']) {
                return None;
            }
            display_name_warning(local, addr).map(|w| w.claimed)
        })
}

/// The domain after the last `@` of `email` as the checks read it, `None`
/// when it names no organisation (#2672 self-review): the address with the
/// blanks around it trimmed and each hidden character a U+FFFD, as
/// [`self_claim`] reads it, so `x@yourbank.example\u{AD}` is never the
/// bank's (IDNA would drop the soft hyphen) and the domain shown is the one
/// checked. A domain of blanks and hidden characters only names nothing.
pub fn real_domain(email: &str) -> Option<String> {
    let email = mailcrane_mime::address_chars(email.trim());
    let (_, domain) = email.rsplit_once('@')?;
    if domain.chars().all(|c| c.is_whitespace() || c == '\u{FFFD}') {
        return None;
    }
    let domain = domain.to_owned();
    (!org_domain(&ascii_domain(&domain)).is_empty()).then_some(domain)
}

/// `email` as a reader may be shown it (#2672, #3054): unchanged, but for an
/// address that shows another organisation's by itself ([`self_claim`]) only
/// the domain after its last `@`, the real organisation, as the checks read
/// it ([`real_domain`]), and `""` for such an address with no organisation:
/// nothing could challenge the claim, so it doesn't show. The one rule the
/// reader, its printout and a forward's quoted headers all show addresses by.
pub fn shown_address(email: &str) -> String {
    if self_claim(email).is_none() {
        return email.to_owned();
    }
    if address_claim_warning(email).is_none() {
        return String::new();
    }
    real_domain(email).unwrap_or_default()
}

/// The organisation of the domain after the last `@` of `email`, or `None`
/// without one ([`real_domain`]).
fn real_org(email: &str) -> Option<String> {
    real_domain(email).map(|d| org_domain(&ascii_domain(&d)))
}

/// What `name` claims from outside `real_org` (`None`: from anywhere), cut
/// for showing. The name as stored and, when a right-to-left override
/// reverses part of it, as it displays: `"\u{202E}moc.elpmaxe@oec"` shows
/// as `ceo@example.com` (#314). Bidi controls themselves are dropped by
/// `normalise`, so a claimed address never carries one.
fn claimed_in(name: &str, real: Option<&Real>) -> Option<String> {
    let shown = displayed_order(name);
    let claimed = claimed_elsewhere(&normalise(name), real)
        .or_else(|| shown.and_then(|shown| claimed_elsewhere(&normalise(&shown), real)))?;
    Some(claimed.chars().take(MAX_SHOWN_CHARS).collect())
}

/// The address or bare domain from outside `real` (`None`: any) that the
/// normalised `name` shows, if any: one of another organisation, unless it
/// is the real domain exactly as the name would show it.
fn claimed_elsewhere(name: &str, real: Option<&Real>) -> Option<String> {
    let elsewhere = |domain: &str| {
        real.is_none_or(|r| {
            org_domain(&ascii_domain(domain)) != r.org
                && r.shown.as_deref() != Some(domain.trim_end_matches('.'))
        })
    };
    for (local, domain) in address_tokens(name) {
        if elsewhere(&domain) {
            return Some(format!("{local}@{domain}"));
        }
    }
    let bare = bare_domain_part(name);
    if is_bare_domain(bare) && elsewhere(bare) {
        return Some(bare.to_owned());
    }
    None
}

/// The normalised `name` without the wrapping a bare domain may show in:
/// whatever a domain can't hold, around it, in any mix and on both ends
/// (#2665, #2678). Space, ASCII and typographic quotes, guillemets, brackets
/// of any script, symbols, emoji and punctuation: `" yourbank.example "`,
/// `“yourbank.example”`, `«yourbank.example»`, `（yourbank.example）`,
/// `yourbank.example™`. Trimmed by what a domain holds, not by a list, so
/// no wrapper is missed. Dots and hyphens at the ends go too, as
/// `address_tokens` trims its domain: a trailing dot (the root) names the
/// same domain. `normalise` has run, so what shows as nothing is gone and
/// the look-alike `@` forms are ASCII.
///
/// A leading `@` stays: `@example.com` is no bare domain (#312). A trailing
/// one goes, as it adds no local part (`yourbank.example @`, #2678
/// self-review). A non-spacing mark belongs to the character before it
/// (#2678 self-review): it goes with a wrapper, but one on the domain's
/// last letter stops the trim, so `ก.ไก่` (a Thai tone mark) or a
/// decomposed `cafe\u{301}` is never cut down to a domain it doesn't show.
fn bare_domain_part(name: &str) -> &str {
    let wrapper = |c: char| {
        (!is_domain_char(c) && !mailcrane_mime::is_non_spacing_mark(c)) || matches!(c, '.' | '-')
    };
    // A mark at the start sits on a wrapper already trimmed, or on nothing.
    let name = name.trim_start_matches(|c: char| {
        (wrapper(c) && c != '@') || mailcrane_mime::is_non_spacing_mark(c)
    });
    // From the end, one character with the marks after it at a time: a
    // wrapper goes with its marks, anything else ends the trim.
    let mut end = name.len();
    for (i, c) in name.char_indices().rev() {
        if mailcrane_mime::is_non_spacing_mark(c) {
            continue;
        }
        if !wrapper(c) {
            break;
        }
        end = i;
    }
    name.get(..end).unwrap_or_default()
}

/// `name` in the order it displays when it has a right-to-left override
/// (U+202E, RLO): the text under it is shown reversed, up to the matching
/// PDF (U+202C) or the end. Bidi controls are left out. `None` without an
/// override. Isolates and embeddings don't reverse Latin text, so they only
/// need removing (which `normalise` does).
fn displayed_order(name: &str) -> Option<String> {
    const RLO: char = '\u{202E}';
    const LRO: char = '\u{202D}';
    const PDF: char = '\u{202C}';
    if !name.contains(RLO) {
        return None;
    }
    let mut out = String::new();
    let mut run = String::new();
    // The overrides in force, innermost last: true for right-to-left.
    let mut overrides: Vec<bool> = Vec::new();
    let flush = |run: &mut String, out: &mut String, rtl: bool| {
        if rtl {
            out.extend(run.chars().rev());
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    // Only shown characters count toward the cap, as in `normalise`, so
    // controls and invisible padding can't push the address out of it.
    let mut shown = 0usize;
    for c in name.chars() {
        let rtl = overrides.last() == Some(&true);
        match c {
            RLO | LRO => {
                flush(&mut run, &mut out, rtl);
                overrides.push(c == RLO);
            }
            PDF => {
                flush(&mut run, &mut out, rtl);
                overrides.pop();
            }
            // A joiner goes on for `normalise` to keep or drop (#2614),
            // uncounted; one right after another never could be kept.
            c if mailcrane_mime::is_idn_joiner(c) => {
                if !run.ends_with(mailcrane_mime::is_idn_joiner) {
                    run.push(c);
                }
            }
            c if shows_as_nothing(c) => {}
            c => {
                if shown >= MAX_NAME_CHARS {
                    break;
                }
                shown = shown.saturating_add(1);
                run.push(c);
            }
        }
    }
    let rtl = overrides.last() == Some(&true);
    flush(&mut run, &mut out, rtl);
    Some(out)
}

/// NFKC-lite (rule C5): lowercase, characters that show as nothing removed
/// (zero-width and bidi controls, #314; the soft hyphen, invisible operators,
/// fillers and variation selectors, #1466 review), and the fullwidth and
/// small forms of `@` mapped to ASCII, a digit with a full stop (`⒌`)
/// written as its digit and `.` ([`mailcrane_mime::digit_full_stop`],
/// #2689), and every character that reads as a dot where it is mapped to
/// `.` ([`mailcrane_mime::map_dots`], #2673, #2689): its neighbours are
/// read after what shows as nothing is gone.
///
/// `kept_sender_sql` in `mailcrane-store`'s `repo/snooze.rs` asks the same
/// function, and relies on no other character becoming a dot.
///
/// They are removed before the [`MAX_NAME_CHARS`] cap, so padding made of
/// them can't push an address out of what is looked at.
///
/// Except a ZWNJ or ZWJ where an internationalised domain may hold it
/// (#2614): the address side keeps it ([`mailcrane_mime::address_chars`],
/// #2583), so the name keeps it too, and `bank@<label with ZWNJ>.ir` is
/// another domain than `<the label without it>.ir`. A joiner doesn't count
/// towards the cap; one right after another is dropped at once (CONTEXTJ
/// never allows two in a row), so they can't pad the text either.
fn normalise(name: &str) -> String {
    // Decided before the controls go: the stored order isn't the order
    // shown (#2700 review).
    let reordered = mailcrane_mime::reorders_text(name);
    let mut text = String::new();
    let mut counted = 0usize;
    let mut last_joiner = false;
    for c in name.chars() {
        let joiner = mailcrane_mime::is_idn_joiner(c);
        if joiner {
            if !last_joiner && !text.is_empty() {
                text.push(c);
            }
            last_joiner = true;
            continue;
        }
        if shows_as_nothing(c) {
            continue;
        }
        if counted >= MAX_NAME_CHARS {
            break;
        }
        counted = counted.saturating_add(1);
        last_joiner = false;
        // `office36⒌com` reads as `office365.com` (#2689).
        if let Some(form) = mailcrane_mime::digit_full_stop(c) {
            text.push_str(form);
            continue;
        }
        text.push(match c {
            '\u{FF20}' | '\u{FE6B}' => '@',
            c => c,
        });
    }
    // Every dot IDNA separates labels at, and every look-alike where it
    // reads as one (#2673, #2689): `yourbank\u{FF61}example` and
    // `yourbank\u{06F0}example` read as the domain.
    let text = mailcrane_mime::map_dots_as(&text, reordered);
    let kept = kept_joiners(&text);
    text.char_indices()
        .filter(|&(i, c)| !mailcrane_mime::is_idn_joiner(c) || kept.binary_search(&i).is_ok())
        .flat_map(|(_, c)| c.to_lowercase())
        .collect()
}

/// The byte offsets of the joiners in `text` that a domain may hold where
/// they are: each run of domain characters and joiners is read as a domain
/// ([`mailcrane_mime::idn_joiners_kept`]). One in a local part, a Latin
/// label or anywhere else is dropped, as before #2614.
fn kept_joiners(text: &str) -> Vec<usize> {
    let mut kept = Vec::new();
    let mut run_start = None;
    let in_run = |c: char| is_domain_char(c) || mailcrane_mime::is_idn_joiner(c);
    for (i, c) in text
        .char_indices()
        .chain(std::iter::once((text.len(), ' ')))
    {
        match (in_run(c), run_start) {
            (true, None) => run_start = Some(i),
            (false, Some(start)) => {
                let run = text.get(start..i).unwrap_or_default();
                kept.extend(
                    mailcrane_mime::idn_joiners_kept(run)
                        .into_iter()
                        .map(|j| start + j),
                );
                run_start = None;
            }
            _ => {}
        }
    }
    kept
}

/// A character that renders as nothing, so it can split an address without
/// showing: [`mailcrane_mime::is_invisible`] (every default-ignorable code
/// point, the variation selectors, Mongolian free variation selectors and
/// Khmer inherent vowels among them since #1498, format characters and
/// fillers) and the bidi controls.
fn shows_as_nothing(c: char) -> bool {
    mailcrane_mime::is_invisible(c) || mailcrane_mime::is_bidi_control(c)
}

fn is_local_char(c: char) -> bool {
    c.is_alphanumeric()
        || matches!(
            c,
            '.' | '_'
                | '%'
                | '+'
                | '-'
                | '\''
                | '!'
                | '#'
                | '$'
                | '&'
                | '*'
                | '/'
                | '='
                | '?'
                | '^'
                | '`'
                | '{'
                | '|'
                | '}'
                | '~'
        )
}

/// After [`normalise`], a joiner left in the text is one a domain may hold
/// there (#2614), so it is part of the domain.
fn is_domain_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | '-') || mailcrane_mime::is_idn_joiner(c)
}

/// Every `local@domain` in `text` (rule C2): around each `@`, the run of
/// address characters before it and domain characters after it. Quotes,
/// brackets, spaces and the like end a token, so an address inside `<…>`,
/// `(…)` or quotes is found. The domain needs a dot; any TLD counts.
fn address_tokens(text: &str) -> Vec<(String, String)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    for (at, _) in chars.iter().enumerate().filter(|(_, c)| **c == '@') {
        let before = chars.get(..at).unwrap_or_default();
        let start = before
            .iter()
            .rposition(|c| !is_local_char(*c))
            .map_or(0, |p| p.saturating_add(1));
        let local: String = before.get(start..).unwrap_or_default().iter().collect();
        let after = chars.get(at.saturating_add(1)..).unwrap_or_default();
        let domain: String = after.iter().take_while(|c| is_domain_char(**c)).collect();
        let local = local.trim_matches('.');
        let domain = domain.trim_matches(|c| c == '.' || c == '-');
        if !local.is_empty() && is_bare_domain(domain) {
            out.push((local.to_owned(), domain.to_owned()));
        }
    }
    out
}

/// `label.label…`: domain characters only, at least two labels, none empty,
/// and a last label of two or more characters that isn't all digits (so
/// `1.5` and `j.r` aren't domains). A non-spacing mark on a label's letter
/// is part of the label (#2728 review): `yourbank.example` with a dot below
/// its last letter, or a Thai tone mark, shows as that domain, so it is one,
/// and `ascii_domain` composes it. A mark counts as no letter of its own.
fn is_bare_domain(text: &str) -> bool {
    let labels: Vec<&str> = text.split('.').collect();
    let letters = |l: &str| {
        l.chars()
            .filter(|c| !mailcrane_mime::is_non_spacing_mark(*c))
            .count()
    };
    labels.len() >= 2
        && labels.iter().all(|l| is_domain_label(l))
        && labels.last().is_some_and(|tld| {
            letters(tld) >= 2
                && !tld
                    .chars()
                    .filter(|c| !mailcrane_mime::is_non_spacing_mark(*c))
                    .all(|c| c.is_ascii_digit())
        })
}

/// One label of [`is_bare_domain`]: domain characters, each maybe followed
/// by non-spacing marks; a label can't start with a mark.
fn is_domain_label(label: &str) -> bool {
    let mut after_letter = false;
    !label.is_empty()
        && label.chars().all(|c| {
            after_letter = if mailcrane_mime::is_non_spacing_mark(c) {
                after_letter
            } else {
                is_domain_char(c)
            };
            after_letter
        })
}

/// The ASCII (punycode) form of a domain, lowercase, so `пример.рф` and
/// `xn--e1afmkfd.xn--p1ai` compare equal. Unchanged (lowercased) if it isn't
/// a valid name.
fn ascii_domain(domain: &str) -> String {
    let d = domain.trim_end_matches('.');
    match url::Host::parse(d) {
        Ok(url::Host::Domain(ascii)) => ascii,
        _ => d.to_lowercase(),
    }
}

#[cfg(test)]
mod tests;
