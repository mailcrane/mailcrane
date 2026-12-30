//! Where a link really goes (M5-07, part A). Every result is a hint: the
//! user can always open the link. Nothing here touches the network.

use mailcrane_mime::auth::org_domain;
use mailcrane_mime::{
    blank_in_link_text, invisible_in_link_text, LINK_TEXT_CUT, LINK_TEXT_PARTS, MAX_LINKS,
};
use url::{Host, Url};

use crate::lookalike::latin_for;

/// Longest link examined in full (bytes).
const MAX_LINK_BYTES: usize = 2048;

/// Why a link deserves a second look.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkWarning {
    /// Not an `http` or `https` link; never opened by the preview dialog.
    UnsupportedScheme,
    /// The host mixes scripts inside one label (a lookalike); it is shown
    /// in punycode.
    MixedScript,
    /// A label is written wholly in another alphabet with letters that look
    /// like Latin ones (all-Cyrillic `аррӏе.com`), under a Latin top-level
    /// domain; it is shown in punycode.
    LookalikeHost,
    /// The visible text names a different site than the link goes to.
    TextHostMismatch {
        /// The host the text shows (Unicode form, without `www.`).
        text_host: String,
    },
    /// The host is an IP address.
    IpAddress,
    /// The URL has `user@` before the host.
    UserInfo,
    /// The link is `http`, not `https` ("Not secure").
    Http,
    /// Longer than 2,048 bytes; the text was not compared.
    TooLong,
    /// The text of the tapped link may not have been compared with where it
    /// goes (#2270): the message's link list is full ([`MAX_LINKS`]), so the
    /// tapped link, or a copy of its href with other text, may be one the
    /// list could not hold; or some of the link's text was not kept
    /// ([`LINK_TEXT_CUT`]), so a site it names may never have been read; or
    /// the tapped URL is too long to look its text up.
    TextNotChecked,
}

/// What a link points at.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LinkCheck {
    /// The host to show: Unicode when every label is in one script,
    /// otherwise the punycode form. Empty when the link has no host.
    pub display_host: String,
    /// The host in ASCII (punycode) form. Empty when the link has no host.
    pub ascii_host: String,
    /// The scheme is `http`.
    pub is_http: bool,
    /// Everything worth a warning, in a fixed order.
    pub warnings: Vec<LinkWarning>,
}

/// Checks a link. `text` is what the reader sees for it, when known.
/// Never panics.
pub fn check_link(href: &str, text: Option<&str>) -> LinkCheck {
    let mut out = LinkCheck::default();
    let too_long = href.len() > MAX_LINK_BYTES;
    if too_long {
        out.warnings.push(LinkWarning::TooLong);
    }
    let Ok(url) = Url::parse(href.trim()) else {
        out.warnings.push(LinkWarning::UnsupportedScheme);
        return out;
    };
    if !matches!(url.scheme(), "http" | "https") {
        out.warnings.push(LinkWarning::UnsupportedScheme);
        return out;
    }
    out.is_http = url.scheme() == "http";
    let host = url.host();
    let mut ip = false;
    if let Some(h) = &host {
        out.ascii_host = h.to_string();
        out.display_host = out.ascii_host.clone();
        ip = !matches!(h, Host::Domain(_));
    }
    if let Some(Host::Domain(d)) = &host {
        let unicode = url::quirks::domain_to_unicode(d);
        if !one_script_per_label(&unicode) {
            out.warnings.push(LinkWarning::MixedScript);
        } else if imitates_latin(&unicode) {
            out.warnings.push(LinkWarning::LookalikeHost);
        } else {
            out.display_host = unicode;
        }
    }
    if ip {
        out.warnings.push(LinkWarning::IpAddress);
    }
    if !url.username().is_empty() || url.password().is_some() {
        out.warnings.push(LinkWarning::UserInfo);
    }
    if out.is_http {
        out.warnings.push(LinkWarning::Http);
    }
    if !too_long {
        let link_site = org_domain(&out.ascii_host);
        // The link's own host as its text would read it: text that shows
        // exactly that host, as written, names the link's own site though
        // the dots read in it give another organisation (`col·legi.cat`,
        // #2700 review).
        let own = mailcrane_mime::map_dots(&url::quirks::domain_to_unicode(&out.ascii_host));
        let own = url::Host::parse(&own).ok().map(|h| h.to_string());
        let other = text.into_iter().flat_map(text_sites).find(|site| {
            org_domain(&site.ascii) != link_site && own.as_deref() != Some(&site.ascii)
        });
        if let Some(text_host) = other {
            out.warnings.push(LinkWarning::TextHostMismatch {
                text_host: text_host.display,
            });
        }
    }
    out
}

/// Characters around a word that aren't part of a host: `(example.com)`,
/// `example.com,` and the like.
const WRAPPING: &[char] = &[
    '(', ')', '[', ']', '{', '}', '<', '>', '"', '\'', ',', ';', ':', '!', '?', '.', '\u{AB}',
    '\u{BB}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}',
];

/// Two-letter endings that are file or code extensions in prose far more
/// often than sites (`README.md`, `main.rs`, `setup.py`, `run.sh`, `Node.js`):
/// in a sentence, a word ending in one isn't counted (#990 self-review).
const CODE_EXTENSIONS: &[&str] = &[
    "md", "rs", "py", "sh", "js", "ts", "cs", "rb", "go", "kt", "so", "gz", "db",
];

/// Longer top-level domains a word in a sentence may end in to count as a
/// site (#990 self-review), besides every two-letter country code not in
/// [`CODE_EXTENSIONS`]: the common generic ones. So `Click here.Thanks` isn't
/// a site. Text that is one word, a URL or a `www.` host counts whatever its
/// domain.
const PROSE_TLDS: &[&str] = &[
    "com", "net", "org", "info", "biz", "edu", "gov", "mil", "int", "app", "dev", "xyz", "online",
    "site", "shop", "store", "top", "club", "live", "news", "blog", "cloud", "tech", "email",
    "bank", "pro", "mobi", "asia", "page", "link", "click", "help", "support", "services",
    "website", "space", "world", "today", "company", "digital", "media", "agency", "group",
    "global", "finance", "money", "pay", "secure", "login", "account",
];

/// Every site the link text names (#976). Each part of the text (what the
/// reader sees, and the full text when different; see
/// [`mailcrane_mime::LinkText`]) is checked on its own, so a wrong guess about
/// what's hidden can't drop a host. Invisible characters are removed and dot
/// lookalikes read as dots.
///
/// A part that is one word counts when it looks like a URL or host, as
/// before; failing that, when it does once punctuation is removed from its
/// host (`paypal!.com`, with the `!` hidden), unless it holds an `@` (an
/// address isn't a host); failing that, from a scheme or `www.` inside it
/// ([`word_site`]). In a part of several words, each word counts the
/// same way (with the punctuation fallback too) when it also has a scheme,
/// starts with `www.`, or ends in one of [`PROSE_TLDS`].
fn text_sites(text: &str) -> Vec<TextSite> {
    if text.len() > MAX_LINK_BYTES {
        return Vec::new();
    }
    let mut sites = Vec::new();
    for part in text.split(LINK_TEXT_PARTS) {
        // A digit with a full stop shows as its digit and a dot, and a dot
        // look-alike reads as one where it is (#2689 self-review): the same
        // reading as the sender-name check's.
        let shown: String = part.chars().filter(|c| !invisible_in_link_text(*c)).fold(
            String::new(),
            |mut shown, c| {
                match mailcrane_mime::digit_full_stop(c) {
                    Some(form) => shown.push_str(form),
                    None => shown.push(c),
                }
                shown
            },
        );
        // Whether the text was reordered is read before its controls go
        // (#2700 review).
        let cleaned: String =
            mailcrane_mime::map_dots_as(&shown, mailcrane_mime::reorders_text(part))
                .chars()
                .map(|c| {
                    if DOT_LOOKALIKES.contains(&c) {
                        '.'
                    } else if blank_in_link_text(c) {
                        ' '
                    } else {
                        c
                    }
                })
                .collect();
        let words: Vec<&str> = cleaned
            .split_whitespace()
            .map(|w| w.trim_matches(WRAPPING))
            .filter(|w| !w.is_empty())
            .collect();
        if let [word] = words.as_slice() {
            sites.extend(word_site(word).map(|(site, _)| site));
            continue;
        }
        for word in words {
            // As for one word, a host hidden by punctuation counts (#990 review), with the same ending rule.
            let Some((site, used)) = word_site(word) else {
                continue;
            };
            let lower = used.to_lowercase();
            let marked = lower.starts_with("http://")
                || lower.starts_with("https://")
                || lower.starts_with("www.");
            let tld = site.ascii.rsplit('.').next().unwrap_or_default();
            // Every two-letter country code but the ones that double as file or code extensions (#990 review:
            // `swedbank.lt`), the common longer ones, and internationalised ones.
            let country = tld.len() == 2 && !CODE_EXTENSIONS.contains(&tld);
            if marked || country || tld.starts_with("xn--") || PROSE_TLDS.contains(&tld) {
                sites.push(site);
            }
        }
    }
    sites
}

/// The site one word of link text names, and the part of the word that names it: the
/// whole word as a URL or host, or once punctuation is removed from its host (not for
/// an address); failing that, the same from each scheme or `www.` inside the word in
/// turn, since something glued in front of it (`Verify:https://bank.example/`) hides
/// nothing (#1268). A `www.` after an `@` doesn't count: `help@www.bank.example` is an
/// address; a scheme after one does (#1268 self-review).
fn word_site(word: &str) -> Option<(TextSite, &str)> {
    let site_of = |w: &str| {
        text_site(w).or_else(|| {
            (!w.contains('@'))
                .then(|| text_site(&without_punctuation(w)))
                .flatten()
        })
    };
    if let Some(site) = site_of(word) {
        return Some((site, word));
    }
    // ASCII lowercase keeps the byte offsets.
    let lower = word.to_ascii_lowercase();
    for (start, _) in lower.char_indices().skip(1) {
        let tail = lower.get(start..).unwrap_or_default();
        let www = tail.starts_with("www.");
        if !www && !tail.starts_with("http://") && !tail.starts_with("https://") {
            continue;
        }
        if www && word.get(..start).is_some_and(|before| before.contains('@')) {
            continue;
        }
        let rest = word.get(start..).unwrap_or_default();
        if let Some(site) = site_of(rest) {
            return Some((site, rest));
        }
    }
    None
}

/// `word` with every character in its host part that can't be in a host
/// removed, and the rest (path, query) as it is.
fn without_punctuation(word: &str) -> String {
    let (scheme, rest) = match word.find("://") {
        Some(i) => word.split_at(i.saturating_add(3)),
        None => ("", word),
    };
    let cut = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (head, tail) = rest.split_at(cut);
    let head: String = head
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '.' | '-'))
        .collect();
    format!("{scheme}{head}{tail}")
}

struct TextSite {
    ascii: String,
    display: String,
}

/// File extensions that look like a top-level domain in link text.
const FILE_EXTENSIONS: &[&str] = &[
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "zip", "png", "jpg", "jpeg", "gif",
    "html", "htm", "csv", "rtf",
];

/// The text of the link the reader tapped, found by its href. The web view
/// reports a canonical URL (lowercase host, punycode, percent-escapes), so
/// both sides are compared in that form: the WHATWG URL serialisation, which
/// is what Chromium produces for `http` and `https`.
///
/// An href isn't unique in a message (#2266): several links can point at
/// it, and the reader may have tapped any of them. So when more than one
/// matches, any mismatch wins: the first text that makes
/// [`check_link`]`(url, text)` warn [`LinkWarning::TextHostMismatch`], else
/// the first non-empty text, else the first (empty) one. An honest copy
/// first, or an empty one (as nested links leave, #2265), can't hide a
/// spoofed copy. `None` when no link matches. The probe uses the tapped
/// `url`; the app checks the cleaned link, which differs only in its query
/// ([`super::clean_url`]), so the host compared is the same. Linear: one
/// `canonical_href` per link, and [`check_link`] only when two or more
/// match.
pub fn link_text_for<'a, I>(url: &str, links: I) -> Option<&'a str>
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    pick(url, &matching(url, links))
}

/// The text [`link_text_for`] picks from `matching`, the texts of the links
/// whose href is `url`.
fn pick<'a>(url: &str, matching: &[&'a str]) -> Option<&'a str> {
    if let [only] = matching {
        return Some(*only);
    }
    let lies = |text: &&str| {
        check_link(url, Some(text))
            .warnings
            .iter()
            .any(|w| matches!(w, LinkWarning::TextHostMismatch { .. }))
    };
    matching
        .iter()
        .find(|text| !text.is_empty() && lies(text))
        .or_else(|| matching.iter().find(|text| !text.is_empty()))
        .or_else(|| matching.first())
        .copied()
}

/// Checks the link the reader tapped (#2270): finds its text in `links`
/// with [`link_text_for`]`(tapped, ..)` and checks `target` (the link about
/// to open, already cleaned) with [`check_link`]. `links` is
/// `MessageBody::Html.links`, empty for a body that isn't HTML.
///
/// A limit on what was stored must not read as "nothing to warn about". So
/// an `http` or `https` link also gets [`LinkWarning::TextNotChecked`] when
/// `links` holds [`MAX_LINKS`] entries (the list may have been cut, and a
/// spoof past the cap can share its href with an honest link inside it, so
/// no lookup can tell: every tap warns), when the text of any link with the
/// tapped href ends in [`LINK_TEXT_CUT`] (some of it was not kept, maybe a
/// site it names), or when `tapped` is longer than 2,048 bytes and `links`
/// isn't empty (its text isn't looked up; the cleaned `target` may be short
/// enough not to warn [`LinkWarning::TooLong`]), or when any href in `links`
/// is longer than 2,048 bytes (it isn't parsed, so it can't be matched, yet
/// it may name the tapped site: `./` segments shrink when the web view
/// resolves it, #2283 review). Never panics.
pub fn check_tapped_link(tapped: &str, target: &str, links: &[(&str, &str)]) -> LinkCheck {
    let matching = matching(tapped, links.iter().copied());
    let mut out = check_link(target, pick(tapped, &matching));
    if out.warnings.contains(&LinkWarning::UnsupportedScheme) {
        return out;
    }
    let full = links.len() >= MAX_LINKS;
    let cut = matching.iter().any(|text| text.ends_with(LINK_TEXT_CUT));
    let unlooked = tapped.len() > MAX_LINK_BYTES && !links.is_empty();
    let unparsed = links.iter().any(|(href, _)| href.len() > MAX_LINK_BYTES);
    if full || cut || unlooked || unparsed {
        out.warnings.push(LinkWarning::TextNotChecked);
    }
    out
}

/// The texts of the links in `links` whose href is `url` in canonical form,
/// in order. Empty when `url` is longer than [`MAX_LINK_BYTES`].
fn matching<'a, I>(url: &str, links: I) -> Vec<&'a str>
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    if url.len() > MAX_LINK_BYTES {
        return Vec::new();
    }
    let wanted = canonical_href(url);
    links
        .into_iter()
        .filter(|(href, _)| href.len() <= MAX_LINK_BYTES && canonical_href(href) == wanted)
        .map(|(_, text)| text)
        .collect()
}

/// `href` in canonical form when it parses, otherwise as it is.
fn canonical_href(href: &str) -> String {
    match Url::parse(href.trim()) {
        Ok(u) => u.into(),
        Err(_) => href.to_owned(),
    }
}

use mailcrane_mime::{DOT_LOOKALIKES, IDNA_DOTS};

/// The site link text names, if it looks like a URL or a bare domain.
fn text_site(text: &str) -> Option<TextSite> {
    let t = text.trim();
    if t.is_empty() || t.len() > MAX_LINK_BYTES || t.contains(char::is_whitespace) {
        return None;
    }
    // `example\u{FF0E}com` reads as `example.com`, so treat it that way.
    let t = t.replace(IDNA_DOTS, ".");
    let t = t.as_str();
    let lower = t.to_lowercase();
    let candidate = if lower.starts_with("http://") || lower.starts_with("https://") {
        t.to_owned()
    } else {
        // `www.…` or `label.tld`, optionally with a path.
        let head = t.split(['/', '?', '#']).next().unwrap_or_default();
        let labels: Vec<&str> = head.split('.').collect();
        let tld = labels.last().copied().unwrap_or_default().to_lowercase();
        let looks_like_host = labels.len() >= 2
            && labels
                .iter()
                .all(|l| !l.is_empty() && l.chars().all(|c| c.is_alphanumeric() || c == '-'))
            && tld.chars().count() >= 2
            && tld.chars().all(char::is_alphabetic)
            && !FILE_EXTENSIONS.contains(&tld.as_str());
        if !looks_like_host {
            return None;
        }
        format!("https://{t}")
    };
    let url = Url::parse(&candidate).ok()?;
    let Some(Host::Domain(d)) = url.host() else {
        // An IP in the text: compare it as it is.
        let ip = url.host()?.to_string();
        return Some(TextSite {
            display: ip.clone(),
            ascii: ip,
        });
    };
    let ascii = d.strip_prefix("www.").unwrap_or(d).to_owned();
    let display = url::quirks::domain_to_unicode(&ascii);
    Some(TextSite { ascii, display })
}

/// The scripts we tell apart. Japanese and Korean text mixes several
/// writing systems in one word, so those share a group.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Script {
    Latin,
    Cyrillic,
    Greek,
    Cjk,
    Arabic,
    Hebrew,
    Thai,
    Devanagari,
    Other,
}

fn script_of(c: char) -> Script {
    match u32::from(c) {
        0x41..=0x5A | 0x61..=0x7A | 0xAA | 0xBA | 0xC0..=0x24F | 0x1E00..=0x1EFF => Script::Latin,
        0x370..=0x3FF | 0x1F00..=0x1FFF => Script::Greek,
        0x400..=0x52F | 0x1C80..=0x1C8F | 0x2DE0..=0x2DFF | 0xA640..=0xA69F => Script::Cyrillic,
        0x590..=0x5FF => Script::Hebrew,
        0x600..=0x6FF | 0x750..=0x77F => Script::Arabic,
        0x900..=0x97F => Script::Devanagari,
        0xE00..=0xE7F => Script::Thai,
        0x3040..=0x30FF
        | 0x3100..=0x312F
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xAC00..=0xD7AF
        | 0x20000..=0x2A6DF => Script::Cjk,
        _ => Script::Other,
    }
}

/// Whether `host` (Unicode form) has a label that imitates a Latin word:
/// non-ASCII, and made only of lower-case look-alike letters
/// ([`crate::lookalike`], as IDNA lowercases first; plus digits and `-`),
/// under an ASCII top-level domain. A host under its own script's domain
/// (`пример.рф`) or in a script without Latin lookalikes (`例え.jp`) is not
/// one.
pub(crate) fn imitates_latin(host: &str) -> bool {
    let mut labels: Vec<&str> = host.split('.').filter(|l| !l.is_empty()).collect();
    let Some(tld) = labels.pop() else {
        return false;
    };
    if !tld.is_ascii() {
        return false;
    }
    labels.iter().any(|label| {
        !label.is_ascii()
            && label
                .chars()
                .filter(|c| !c.is_ascii_digit() && *c != '-')
                .all(|c| latin_for(c).is_some_and(|l| l.is_ascii_lowercase()))
    })
}

/// Whether every label of `host` is written in a single script. ASCII
/// digits and `-` go with any script; an unknown script counts as mixed.
pub(crate) fn one_script_per_label(host: &str) -> bool {
    host.split('.').all(|label| {
        let mut seen: Option<Script> = None;
        for c in label.chars().filter(|c| !c.is_ascii_digit() && *c != '-') {
            let s = script_of(c);
            if s == Script::Other || seen.is_some_and(|prev| prev != s) {
                return false;
            }
            seen = Some(s);
        }
        true
    })
}

#[cfg(test)]
mod tests;
