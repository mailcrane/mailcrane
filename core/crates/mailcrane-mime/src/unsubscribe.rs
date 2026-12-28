//! `List-Unsubscribe` (RFC 2369), `List-Unsubscribe-Post` (RFC 8058) and
//! the DKIM results in `Authentication-Results` (RFC 8601) that decide
//! whether one-click unsubscribe may be offered (M4-10). The trust check
//! itself is in [`crate::auth`].
//!
//! Senders write the header loosely (#3160), so it is read leniently but
//! never guessed at: `http:` pages are kept (for the browser only, never
//! posted to), bare URIs are read when the header line has no angle
//! brackets at all, and a `mailto:` with several addresses keeps its first valid one.

/// Longest URI accepted from the header.
const MAX_URI: usize = 2048;

/// The schemes a bare (unbracketed) token may start with, lower-case.
const BARE_SCHEMES: [&str; 3] = ["https://", "http://", "mailto:"];

/// A `mailto:` unsubscribe target (RFC 6068).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailtoTarget {
    /// The one address to write to.
    pub address: String,
    /// `subject=`, if given.
    pub subject: Option<String>,
    /// `body=`, if given.
    pub body: Option<String>,
}

/// What a message's unsubscribe headers offer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListUnsubscribe {
    /// `https:` URIs, in header order.
    pub https: Vec<String>,
    /// `http:` URIs, in header order: web pages to open in the browser after
    /// a confirmation, never posted to (RFC 8058 §3.1 needs `https:`).
    pub http: Vec<String>,
    /// `mailto:` targets, in header order.
    pub mailto: Vec<MailtoTarget>,
    /// `List-Unsubscribe-Post: List-Unsubscribe=One-Click` is present and
    /// there is an `https:` URI to post to (RFC 8058 §3.1). Never set for
    /// `http:` alone.
    pub one_click: bool,
}

impl ListUnsubscribe {
    /// Whether there is anything to offer.
    pub fn is_empty(&self) -> bool {
        self.https.is_empty() && self.http.is_empty() && self.mailto.is_empty()
    }
}

/// Parses `List-Unsubscribe` and `List-Unsubscribe-Post`. Never fails:
/// anything that isn't a usable `https:`, `http:` or `mailto:` URI is
/// skipped. `header` is one `List-Unsubscribe` line: a message with several
/// has each parsed on its own, so that bracket or bare mode, and an unclosed
/// `<`, stay within their line (#3160). `post` may hold several
/// `List-Unsubscribe-Post` lines joined with `, `: one-click is offered when
/// any comma-separated value is `List-Unsubscribe=One-Click`. A
/// non-ASCII (IDN) domain in a `mailto:` is dropped, since this crate has no
/// IDNA; [`parse_list_unsubscribe_with`] takes a conversion.
pub fn parse_list_unsubscribe(header: &str, post: Option<&str>) -> ListUnsubscribe {
    parse_list_unsubscribe_with(header, post, |d| d.is_ascii().then(|| d.to_owned()))
}

/// [`parse_list_unsubscribe`], with `to_ascii` turning a `mailto:` domain
/// into its ASCII form (IDNA A-labels, RFC 5891); `None` drops the target.
/// Every [`MailtoTarget::address`] returned passes the same check the compose
/// screen uses ([`crate::address::check_addr_spec`], #1057), so an
/// unsubscribe email never opens with an address marked invalid.
pub fn parse_list_unsubscribe_with(
    header: &str,
    post: Option<&str>,
    to_ascii: impl Fn(&str) -> Option<String>,
) -> ListUnsubscribe {
    let mut out = ListUnsubscribe::default();
    let mut take = |uri: &str| {
        if uri.is_empty() || uri.len() > MAX_URI || uri.chars().any(char::is_control) {
            return;
        }
        let lower = uri.to_ascii_lowercase();
        if lower.starts_with("https://") {
            if is_plausible_web(uri, 8) {
                out.https.push(uri.to_owned());
            }
        } else if lower.starts_with("http://") {
            if is_plausible_web(uri, 7) {
                out.http.push(uri.to_owned());
            }
        } else if lower.starts_with("mailto:") {
            if let Some(target) = parse_mailto(&uri[7..], &to_ascii) {
                out.mailto.push(target);
            }
        }
    };
    if header.contains('<') {
        // RFC 2369 §2: angle-bracketed URIs, comma-separated; whitespace
        // (including folding) inside the brackets is ignored. Bare tokens
        // beside them are not read.
        let mut rest = header;
        while let Some(start) = rest.find('<') {
            let after = &rest[start + 1..];
            let Some(end) = after.find('>') else { break };
            let uri: String = after[..end]
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            rest = &after[end + 1..];
            take(&uri);
        }
    } else {
        // No brackets at all, a common sender error (#3160): each
        // comma-separated token that is one URI. A piece right after a comma
        // that doesn't start with a known scheme belongs to the URI before it
        // (a comma in its query or path, or more `mailto:` addresses) and is
        // glued back on. One after `, ` or with no URI before it is not part
        // of a URI and is skipped. Prose, or a URI followed by a comment, has
        // whitespace and is skipped.
        let mut token: Option<String> = None;
        let mut flush = |token: Option<String>| {
            if let Some(t) = token {
                let t = t.trim();
                if !t.contains(char::is_whitespace) {
                    take(t);
                }
            }
        };
        for piece in header.split(',') {
            let start = piece.trim_start();
            let lower = start.get(..8).unwrap_or(start).to_ascii_lowercase();
            if BARE_SCHEMES.iter().any(|s| lower.starts_with(s)) {
                flush(token.replace(start.to_owned()));
            } else if piece.is_empty() || piece.starts_with(char::is_whitespace) {
                flush(token.take());
            } else if let Some(t) = token.as_mut() {
                t.push(',');
                t.push_str(piece);
            }
        }
        flush(token);
    }
    let post_ok = post.is_some_and(|p| {
        p.split(',').any(|value| {
            value
                .split_whitespace()
                .collect::<String>()
                .eq_ignore_ascii_case("List-Unsubscribe=One-Click")
        })
    });
    out.one_click = post_ok && !out.https.is_empty();
    out
}

/// An `https:` or `http:` URI (`prefix` is the scheme's length with `://`)
/// with a host and no userinfo or characters that don't belong in a URI.
fn is_plausible_web(uri: &str, prefix: usize) -> bool {
    let rest = &uri[prefix..];
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..host_end];
    !authority.is_empty() && !authority.contains('@') && !uri.contains(['"', '<', '>', '\\'])
}

fn parse_mailto(rest: &str, to_ascii: &impl Fn(&str) -> Option<String>) -> Option<MailtoTarget> {
    let (addr, query) = match rest.split_once('?') {
        Some((a, q)) => (a, Some(q)),
        // A real-world sender bug: `&` where RFC 6068 needs `?`
        // (`mailto:unsub@example.org&subject=x`, #1057). Read so only when what
        // comes before the `&` is a valid address on its own.
        None => match rest.split_once('&') {
            Some((a, q))
                if percent_decode(a)
                    .and_then(|a| first_address(&a, to_ascii))
                    .is_some() =>
            {
                (a, Some(q))
            }
            _ => (rest, None),
        },
    };
    let mut path = percent_decode(addr)?;
    // The display-name form (`mailto:Unsub <unsub@example.org>`, or percent-encoded
    // `%22List%22%20%3Cunsub@…%3E`): the address in the angle brackets. The
    // header's own `>` may have cut the URI just before ours (#1057).
    if let Some(open) = path.rfind('<') {
        path = path[open + 1..].trim_end_matches('>').to_owned();
    }
    let mut subject = None;
    let mut body = None;
    for pair in query.unwrap_or_default().split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let value = percent_decode(value).map(|v| clean(&v));
        match key.to_ascii_lowercase().as_str() {
            "subject" => subject = value.filter(|v| !v.is_empty()),
            "body" => body = value.filter(|v| !v.is_empty()),
            // RFC 6068 §2: the address may come in a `to=` hfield instead of
            // the path (#1057).
            "to" if path.trim().is_empty() => path = value.unwrap_or_default(),
            _ => {}
        }
    }
    let address = first_address(&path, to_ascii)?;
    Some(MailtoTarget {
        address,
        subject,
        body,
    })
}

/// RFC 6068 §2: the path (or `to=`) may list several addresses, separated by
/// commas. Only the first that [`normalize_address`] accepts is kept (#3160):
/// the confirmation shows it before anything is sent, and the others are never
/// written to.
fn first_address(path: &str, to_ascii: &impl Fn(&str) -> Option<String>) -> Option<String> {
    path.split(',')
        .find_map(|a| normalize_address(a.trim(), to_ascii))
}

/// One plain address, as the compose screen will accept it (#1057): the
/// domain in ASCII (`to_ascii`), without a trailing dot, and the whole
/// address passing [`crate::address::check_addr_spec`]. `None` otherwise (a
/// list, a display name, an empty atom, a domain literal, a non-ASCII local
/// part with nothing to send it with): the caller then offers the other ways.
fn normalize_address(address: &str, to_ascii: &impl Fn(&str) -> Option<String>) -> Option<String> {
    let (local, domain) = address.rsplit_once('@')?;
    // Already percent-decoded once: a `%` left in the domain is refused, never
    // decoded a second time by the conversion (#1061 review).
    if domain.contains('%') {
        return None;
    }
    // One trailing dot (the root), not several, taken off after the conversion:
    // IDNA maps other dots (`。`) to `.` (#1061 review).
    let domain = to_ascii(domain)?;
    let domain = domain.strip_suffix('.').unwrap_or(&domain);
    let address = format!("{local}@{}", domain.to_ascii_lowercase());
    crate::address::check_addr_spec(&address).ok()?;
    Some(address)
}

/// Drops control characters other than line breaks, and caps the length.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .take(1000)
        .collect()
}

/// Percent-decodes (RFC 3986 §2.1). `None` for bytes that aren't UTF-8.
fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok());
            if let Some(b) = hex {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

// The trust helpers live in `auth` now, shared with the sender check (M5-07).
pub use crate::auth::{
    dkim_aligned, dkim_pass_domains, dkim_signs, org_domain, received_by, trusted_results,
    trusted_results_with,
};

#[cfg(test)]
mod tests;
