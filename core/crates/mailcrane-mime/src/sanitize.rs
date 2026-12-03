//! The HTML sanitiser. Message HTML is never shown without going through
//! [`sanitize_html`].
//!
//! The output is safe to show in a WebView with JavaScript turned off: no
//! scripts, event handlers, forms, frames or dangerous URLs; CSS limited to
//! harmless properties; remote content blocked unless the user asked for it;
//! and tracking pixels removed in both modes. The allow-lists are in
//! `policy.rs`.
//!
//! It works in two stages. First `ammonia` parses the HTML and keeps only the
//! allow-listed tags and attributes, with the URL and CSS checks done in an
//! attribute filter. That output is canonical (every tag well formed, every
//! attribute double-quoted), so the second stage can walk it with a small
//! scanner to drop tracking pixels, block remote images and rewrite `cid:`
//! images, which need a look at a whole `<img>` tag at once.
//!
//! **Threat model for trackers** (#1003, the lead's decision): the goal is to
//! catch *tiny* tracking pixels, by size, visibility and known services, and
//! remove them in both modes. Hiding a *large* remote image is not a goal: once
//! the user allows remote content, any visible image reports an open just as
//! well, so moving one out of view gains a tracker nothing. The CSS rules still
//! drop what clips or pulls content out of reach cheaply (`overflow` only
//! `visible`, no negative margins or indents), but layout tricks that only move
//! a large image (`direction:rtl`, floats with huge widths, inherited spacing)
//! are out of scope.

mod colour;
mod css_number;
mod hidden;
mod policy;
mod visible;

/// Deepest tag nesting that is sanitised as HTML.
const MAX_NESTING: usize = 1024;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use ammonia::Builder;

use crate::trackers::{host_and_path, known_tracker, push_unique, TrackerHit, TrackerKind};
use crate::UnsanitisedHtml;

/// How to sanitise.
#[derive(Clone, Copy)]
pub struct SanitizeOptions {
    /// Keep remote (`http`/`https`) images. Off by default in the apps: the
    /// user has to ask. Tracking pixels are removed either way.
    pub allow_remote_content: bool,
    /// Maps the content id from a `cid:` reference to the app's internal URL,
    /// for example `mailcrane-cid://<message-id>/<content-id>`. It is called
    /// with the id only (no `cid:`, no angle brackets). Its result must start
    /// with a scheme that is not a web or script scheme; otherwise the image
    /// is dropped. The scheme handler must only serve parts of the message
    /// being shown.
    pub cid_url: fn(&str) -> String,
}

impl std::fmt::Debug for SanitizeOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SanitizeOptions")
            .field("allow_remote_content", &self.allow_remote_content)
            .finish_non_exhaustive()
    }
}

/// HTML that went through [`sanitize_html`]. Only this module can build one
/// (the struct is `#[non_exhaustive]`).
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SanitizedHtml {
    /// The safe HTML.
    pub html: String,
    /// Remote images whose `src` was removed because remote content is off.
    pub remote_resources_blocked: u32,
    /// Tracking images removed (every one, duplicates included).
    pub trackers_removed: u32,
    /// The trackers found, one per domain (M5-01), in order of appearance.
    pub trackers: Vec<TrackerHit>,
    /// Each kept `<a href>` with its visible text (M5-07), in order, at most
    /// [`MAX_LINKS`]. Read-only: collecting it changes nothing in `html`.
    pub links: Vec<LinkText>,
}

/// Most links collected from one message.
pub const MAX_LINKS: usize = 500;
/// Most characters kept of each part of a link's text.
pub const MAX_LINK_TEXT_CHARS: usize = 200;

/// Separates the parts of [`LinkText::text`] (#976): U+2063 INVISIBLE
/// SEPARATOR. Every invisible character is removed from both parts, so the
/// sender can't put one in.
pub const LINK_TEXT_PARTS: char = '\u{2063}';

/// A link in sanitised HTML and the text the reader sees for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkText {
    /// The `href`, as the web view will report it when tapped.
    pub href: String,
    /// For the link check: the text the reader sees (tags and hidden text
    /// removed, in drawn order, a space at each line break) and, when it's
    /// different, [`LINK_TEXT_PARTS`] and the full text as written (every
    /// character, logical order, as before #976). Invisible characters are
    /// removed and whitespace collapsed in both; each part is at most
    /// [`MAX_LINK_TEXT_CHARS`] characters. May be empty.
    pub text: String,
}

impl std::fmt::Debug for SanitizedHtml {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print message content (AGENTS.md §4.4).
        f.debug_struct("SanitizedHtml")
            .field("html_bytes", &self.html.len())
            .field("remote_resources_blocked", &self.remote_resources_blocked)
            .field("trackers_removed", &self.trackers_removed)
            .field("trackers", &self.trackers.len())
            .finish()
    }
}

/// Sanitises message HTML. Never panics.
pub fn sanitize_html(html: &UnsanitisedHtml, opts: &SanitizeOptions) -> SanitizedHtml {
    // `ammonia` slows down sharply on very deep nesting, so a hostile message
    // could freeze the app. Show such a message as plain text instead.
    if too_deep(html.as_unsanitised_str()) {
        // One line per block, as in `text_plain` (#391, #446).
        let text = crate::snippet::html_to_lines(html.as_unsanitised_str());
        return SanitizedHtml {
            html: format!("<pre>{}</pre>", escape(&text)),
            remote_resources_blocked: 0,
            trackers_removed: 0,
            trackers: Vec::new(),
            links: Vec::new(),
        };
    }
    // The internal URL prefix `cid:` references become. Used again below so a
    // second pass leaves already-rewritten images alone.
    let cid_prefix = cid_prefix(opts);
    let cid_scheme = cid_prefix.as_deref().and_then(scheme_of);

    let mut schemes: HashSet<&str> = HashSet::new();
    schemes.extend(policy::HREF_SCHEMES.iter().copied());
    schemes.extend(["cid", "data"]);
    if let Some(s) = &cid_scheme {
        schemes.insert(s.as_str());
    }

    let tags: HashSet<&str> = policy::TAGS.iter().copied().collect();
    let clean_content: HashSet<&str> = policy::CLEAN_CONTENT_TAGS.iter().copied().collect();
    let generic: HashSet<&str> = policy::GENERIC_ATTRIBUTES.iter().copied().collect();
    let tag_attrs: HashMap<&str, HashSet<&str>> = policy::TAG_ATTRIBUTES
        .iter()
        .map(|(tag, attrs)| (*tag, attrs.iter().copied().collect()))
        .collect();

    let prefix_for_filter = cid_prefix.clone();
    // Set when any style could undo `visibility:hidden` below it (#1188).
    let unhides = Arc::new(AtomicBool::new(false));
    let unhides_in_filter = Arc::clone(&unhides);
    let cleaned = Builder::empty()
        .tags(tags)
        .clean_content_tags(clean_content)
        .generic_attributes(generic)
        .tag_attributes(tag_attrs)
        .url_schemes(schemes)
        .url_relative(ammonia::UrlRelative::Deny)
        .link_rel(Some("noopener noreferrer"))
        .strip_comments(true)
        .attribute_filter(move |element, attribute, value| {
            if attribute == "style" && hidden::may_unhide(value) {
                unhides_in_filter.store(true, Ordering::Relaxed);
            }
            filter_attribute(element, attribute, value, prefix_for_filter.as_deref())
        })
        .clean(html.as_unsanitised_str())
        .to_string();

    // Hidden subtrees go before the image stage, so nothing in them loads (#1188).
    let cleaned = hidden::drop_hidden(&cleaned, !unhides.load(Ordering::Relaxed));
    let mut counts = Counts::default();
    let html = process_images(&cleaned, opts, cid_prefix.as_deref(), &mut counts);
    // The HTML parser drops a leading byte-order mark but can leave one behind
    // after removing something in front of it (a character, or a tracking
    // pixel here); drop it so a second pass gives the same result.
    let html = html.trim_start_matches('\u{feff}').to_owned();
    let links = collect_links(&html);
    SanitizedHtml {
        html,
        remote_resources_blocked: counts.blocked,
        trackers_removed: counts.trackers,
        trackers: counts.hits,
        links,
    }
}

/// Characters a reader can't see in link text, so they're removed from it
/// (#976): Unicode format characters (soft hyphen, zero-width spaces and
/// joiners, bidi controls, word joiner, BOM, tags), other invisible fillers
/// and the very narrow spaces (six-per-em, punctuation, thin, hair, narrow
/// no-break, medium mathematical). Removing one can only join the text either
/// side of it, which never hides a host from the check.
pub fn invisible_in_link_text(c: char) -> bool {
    matches!(
        u32::from(c),
        0xAD | 0x34F
            | 0x600..=0x605
            | 0x61C
            | 0x6DD
            | 0x70F
            | 0x890..=0x891
            | 0x8E2
            | 0x115F
            | 0x1160
            | 0x17B4
            | 0x17B5
            | 0x180B..=0x180F
            | 0x2006
            | 0x2008..=0x200F
            | 0x202A..=0x202F
            | 0x205F..=0x206F
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xFFA0
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
            | 0xE0100..=0xE01EF
    )
}

/// Blank characters as wide as a space that Unicode doesn't class as
/// whitespace: the blank Braille pattern (#1268). Link text reads one as a
/// space, so it splits words as the reader sees them; removing it would join
/// `at` and `paypal.com` into `atpaypal.com` (#1268 self-review).
pub fn blank_in_link_text(c: char) -> bool {
    c == '\u{2800}'
}

/// Whether `c` separates words in link text.
fn space_in_link_text(c: char) -> bool {
    c.is_whitespace() || blank_in_link_text(c)
}

/// `text` in the order it's drawn where a right-to-left override (U+202E)
/// reverses a run up to its pop (U+202C) or the end (#976):
/// `\u{202E}moc.lapyap` is drawn as `paypal.com`. A line break (`\n`, which
/// the collector puts at each block and `<br>`) ends the run too, as it
/// ends the paragraph. Overrides don't nest here; a second override just
/// continues the run. The two controls are dropped. If this gets an order
/// wrong, the full text (logical order) is still checked.
fn drawn_order(text: &str) -> Cow<'_, str> {
    const RLO: char = '\u{202E}';
    const PDF: char = '\u{202C}';
    if !text.contains(RLO) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut run: Vec<char> = Vec::new();
    let mut reversing = false;
    for c in text.chars() {
        match c {
            RLO => reversing = true,
            PDF | '\n' if reversing => {
                out.extend(run.drain(..).rev());
                reversing = false;
                if c == '\n' {
                    out.push(c);
                }
            }
            c if reversing => run.push(c),
            c => out.push(c),
        }
    }
    out.extend(run.drain(..).rev());
    Cow::Owned(out)
}

/// Collects `<a href>` and the text a reader sees for it up to the matching
/// `</a>`, from sanitised HTML (every tag is well formed there). Links don't
/// nest in the output, but if one opens before the last closes, the first
/// ends. [`LinkText::text`] holds the text the reader sees (#976,
/// [`visible`]; a block or line break separates the words either side) and,
/// when different, the full text, so a wrong guess about what's visible
/// can't drop a host from the check.
fn collect_links(html: &str) -> Vec<LinkText> {
    /// The open link.
    struct Open {
        href: String,
        /// What the reader sees, invisible characters already removed
        /// (except the override pair), `\n` at line breaks, spaces collapsed.
        seen: String,
        /// Every character, invisible ones removed, the same line breaks,
        /// spaces collapsed.
        full: String,
    }
    // Only the first part of long text is needed.
    const BUDGET: usize = MAX_LINK_TEXT_CHARS.saturating_mul(8);
    let collapse = |s: &str| -> String {
        let kept: String = s.chars().filter(|c| !invisible_in_link_text(*c)).collect();
        let words = kept
            .split(space_in_link_text)
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        words.chars().take(MAX_LINK_TEXT_CHARS).collect()
    };
    let mut links = Vec::new();
    let mut pos = 0;
    let mut seen = visible::Visibility::default();
    let mut open: Option<Open> = None;
    let finish = |links: &mut Vec<LinkText>, open: &mut Option<Open>| {
        if let Some(link) = open.take() {
            let visible = collapse(&drawn_order(&link.seen));
            let full = collapse(&link.full);
            let text = if full == visible {
                visible
            } else {
                format!("{visible}{LINK_TEXT_PARTS}{full}")
            };
            links.push(LinkText {
                href: link.href,
                text,
            });
        }
    };
    while links.len() < MAX_LINKS {
        let Some(rel) = html.get(pos..).and_then(|rest| rest.find('<')) else {
            break;
        };
        let lt = pos.saturating_add(rel);
        if let Some(link) = open.as_mut() {
            let chunk = unescape(html.get(pos..lt).unwrap_or_default());
            if link.seen.len() < BUDGET {
                seen.push_visible(&chunk, &mut link.seen);
            }
            if link.full.len() < BUDGET {
                for c in chunk.chars().filter(|c| !invisible_in_link_text(*c)) {
                    if space_in_link_text(c) {
                        visible::push_space(&mut link.full);
                    } else {
                        link.full.push(c);
                    }
                }
            }
        }
        let Some(tag) = parse_tag(html, lt) else {
            // Closing tags aren't parsed as tags (no letter after `<`): skip
            // to the `>`, close the element, and end the link at `</a>`.
            let rest = html.get(lt..).unwrap_or_default();
            if let Some(after) = rest.strip_prefix("</") {
                let name: String = after
                    .chars()
                    .take_while(char::is_ascii_alphanumeric)
                    .collect();
                if name.eq_ignore_ascii_case("a") {
                    finish(&mut links, &mut open);
                }
                if seen.close(&name) {
                    if let Some(link) = open.as_mut() {
                        visible::push_break(&mut link.seen);
                        visible::push_break(&mut link.full);
                    }
                }
                let close = rest.find('>').map_or(rest.len(), |i| i.saturating_add(1));
                pos = lt.saturating_add(close);
            } else {
                pos = lt.saturating_add(1);
            }
            continue;
        };
        pos = tag.end;
        let is_link = tag.name.eq_ignore_ascii_case("a");
        if is_link {
            finish(&mut links, &mut open);
        }
        let attrs: Vec<(&str, String)> = tag.attrs.iter().map(|(n, v)| (*n, unescape(v))).collect();
        let opened = seen.open(tag.name, &attrs);
        if let Some(link) = open.as_mut() {
            if opened.pulls_left {
                // It's drawn over the space before it; a line break stays (#990 review).
                link.seen.truncate(link.seen.trim_end_matches(' ').len());
            }
            if opened.breaks {
                visible::push_break(&mut link.seen);
                visible::push_break(&mut link.full);
            }
        }
        if is_link {
            if let Some((_, href)) = attrs.iter().find(|(n, _)| *n == "href") {
                open = Some(Open {
                    href: href.clone(),
                    seen: String::new(),
                    full: String::new(),
                });
            }
        }
    }
    finish(&mut links, &mut open);
    links.truncate(MAX_LINKS);
    links
}

/// Tags that don't stay open, so they don't add to the nesting depth.
const NON_NESTING: &[&str] = &[
    "br", "hr", "img", "col", "wbr", "input", "meta", "link", "base", "p", "li", "dt", "dd", "td",
    "th", "tr", "option", "area", "source", "track",
];

/// Elements a closing tag doesn't close past in the estimate: html5ever's
/// special elements, which stop `</span>` (and scope `</div>` at `<table>`,
/// `<object>` and the like), and its formatting elements, which it opens again
/// after an outer closing tag pops them (#1266 self-review).
const BLOCKING: &[&str] = &[
    "a",
    "address",
    "annotation-xml",
    "applet",
    "area",
    "article",
    "aside",
    "b",
    "base",
    "basefont",
    "bgsound",
    "big",
    "blockquote",
    "body",
    "br",
    "button",
    "caption",
    "center",
    "code",
    "col",
    "colgroup",
    "dd",
    "desc",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "em",
    "embed",
    "fieldset",
    "figcaption",
    "figure",
    "font",
    "footer",
    "foreignobject",
    "form",
    "frame",
    "frameset",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "header",
    "hgroup",
    "hr",
    "html",
    "i",
    "iframe",
    "img",
    "input",
    "keygen",
    "li",
    "link",
    "listing",
    "main",
    "marquee",
    "menu",
    "meta",
    "mi",
    "mn",
    "mo",
    "ms",
    "mtext",
    "nav",
    "nobr",
    "noembed",
    "noframes",
    "noscript",
    "object",
    "ol",
    "p",
    "param",
    "plaintext",
    "pre",
    "s",
    "script",
    "search",
    "section",
    "select",
    "small",
    "source",
    "strike",
    "strong",
    "style",
    "summary",
    "table",
    "tbody",
    "td",
    "template",
    "textarea",
    "tfoot",
    "th",
    "thead",
    "title",
    "tr",
    "track",
    "tt",
    "u",
    "ul",
    "wbr",
    "xmp",
];

/// Closing tags that close nothing in html5ever's body: `</body>`, `</html>`
/// and `</head>` change mode only, and `</form>` removes just the form.
const NEVER_CLOSED: &[&str] = &["body", "form", "head", "html"];

/// Elements whose content html5ever reads as text up to their own closing tag
/// (raw text and RCDATA, `<noscript>` since ammonia parses with scripting on),
/// and `<plaintext>`, whose content runs to the end.
const TEXT_CONTENT: &[&str] = &[
    "iframe",
    "noembed",
    "noframes",
    "noscript",
    "plaintext",
    "script",
    "style",
    "textarea",
    "title",
    "xmp",
];

/// Whether tags appear to nest deeper than [`MAX_NESTING`]. A cheap
/// over-estimate of html5ever's depth: the open tags, skipping
/// [`NON_NESTING`] ones, less those closing tags closed. The input is split
/// into tags the way html5ever's tokenizer splits it (comments, quoted
/// attribute values and full tag names, so `<div:x>` isn't a `div`). A
/// closing tag closes back to the most recent open tag of its name, but only
/// past elements that aren't [`BLOCKING`]; otherwise, or when nothing of its
/// name is open, it's ignored, so `<div></x>` still nests (#1266). Where the
/// parser might read markup as text (inside [`TEXT_CONTENT`] elements and
/// CDATA sections), opening tags still count, as tags that never close, and
/// closing tags are ignored.
fn too_deep(html: &str) -> bool {
    let mut depth = Depth::default();
    depth.scan(html).is_break()
}

/// The open elements [`too_deep`] counts. Every step is constant time
/// (amortised), so the scan stays linear in the input.
#[derive(Default)]
struct Depth {
    /// Open elements, by name; an empty name is markup that may be text, which
    /// nothing closes.
    open: Vec<String>,
    /// Where in `open` each name is, innermost last.
    at: HashMap<String, Vec<usize>>,
    /// Where in `open` the [`BLOCKING`] elements are, innermost last.
    blocking: Vec<usize>,
}

impl Depth {
    fn scan(&mut self, html: &str) -> ControlFlow<()> {
        let bytes = html.as_bytes();
        let lower = html.to_ascii_lowercase();
        let mut i = 0;
        while let Some(rel) = html.get(i..).and_then(|rest| rest.find('<')) {
            let lt = i.saturating_add(rel);
            let after = lt.saturating_add(1);
            let rest = lower.get(lt..).unwrap_or_default();
            if rest.starts_with("<!--") {
                // `<!-->` and `<!--->` end at once.
                let body = lt.saturating_add(4);
                let tail = lower.get(body..).unwrap_or_default();
                i = if tail.starts_with('>') {
                    body.saturating_add(1)
                } else if tail.starts_with("->") {
                    body.saturating_add(2)
                } else {
                    let end = [
                        tail.find("-->").map(|e| e.saturating_add(3)),
                        tail.find("--!>").map(|e| e.saturating_add(4)),
                    ]
                    .into_iter()
                    .flatten()
                    .min();
                    let Some(end) = end else {
                        return ControlFlow::Continue(());
                    };
                    body.saturating_add(end)
                };
                continue;
            }
            let opening = bytes.get(after).is_some_and(u8::is_ascii_alphabetic);
            let closing = bytes.get(after) == Some(&b'/')
                && bytes
                    .get(after.saturating_add(1))
                    .is_some_and(u8::is_ascii_alphabetic);
            if !opening && !closing {
                if html.get(lt..).is_some_and(|r| r.starts_with("</>")) {
                    i = lt.saturating_add(3);
                } else if matches!(bytes.get(after), Some(b'!' | b'?' | b'/')) {
                    // A bogus comment, to the next `>`. Markup in a CDATA
                    // section is text in SVG and MathML: it may be text up
                    // to `]]>`.
                    let Some(gt) = html.get(after..).and_then(|r| r.find('>')) else {
                        return ControlFlow::Continue(());
                    };
                    i = after.saturating_add(gt).saturating_add(1);
                    if html.get(lt..).is_some_and(|r| r.starts_with("<![CDATA[")) {
                        let end = html
                            .get(i..)
                            .and_then(|r| r.find("]]>"))
                            .map_or(html.len(), |e| i.saturating_add(e));
                        self.maybe_text(html, i, end)?;
                        i = end;
                    }
                } else {
                    i = after;
                }
                continue;
            }
            let name_start = if closing {
                after.saturating_add(1)
            } else {
                after
            };
            let mut name_end = name_start;
            while bytes
                .get(name_end)
                .is_some_and(|b| !b.is_ascii_whitespace() && !matches!(b, b'/' | b'>'))
            {
                name_end = name_end.saturating_add(1);
            }
            let name = lower.get(name_start..name_end).unwrap_or_default();
            // A tag cut off by the end of the input is dropped.
            let Some(end) = tag_end(bytes, name_end) else {
                return ControlFlow::Continue(());
            };
            i = end;
            if NON_NESTING.contains(&name) {
                continue;
            }
            if closing {
                if !NEVER_CLOSED.contains(&name) {
                    self.close(name);
                }
                continue;
            }
            self.push(name)?;
            if TEXT_CONTENT.contains(&name) {
                let text = lower.get(end..).unwrap_or_default();
                let mut close = None;
                if name != "plaintext" {
                    let closer = format!("</{name}");
                    let mut from = 0;
                    while let Some(at) = text.get(from..).and_then(|r| r.find(&closer)) {
                        let at = from.saturating_add(at);
                        let next = text.as_bytes().get(at.saturating_add(closer.len()));
                        if next.is_none_or(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'>'))
                        {
                            close = Some(at);
                            break;
                        }
                        from = at.saturating_add(1);
                    }
                    // In a script, `<!--` can make html5ever skip a
                    // `</script>`: the script may run to the end.
                    if name == "script"
                        && text
                            .get(..close.unwrap_or(text.len()))
                            .is_some_and(|t| t.contains("<!--"))
                    {
                        close = None;
                    }
                }
                let stop = close.map_or(html.len(), |c| end.saturating_add(c));
                self.maybe_text(html, end, stop)?;
                // The closing tag itself is read as usual.
                i = stop;
            }
        }
        ControlFlow::Continue(())
    }

    /// Markup in `html[from..to]` that html5ever may read as text: each
    /// opening tag counts, and nothing closes it or anything outside it.
    fn maybe_text(&mut self, html: &str, from: usize, to: usize) -> ControlFlow<()> {
        let bytes = html.get(from..to).unwrap_or_default().as_bytes();
        for pair in bytes.windows(2) {
            if let [b'<', next] = pair {
                if next.is_ascii_alphabetic() {
                    self.push("")?;
                }
            }
        }
        ControlFlow::Continue(())
    }

    fn push(&mut self, name: &str) -> ControlFlow<()> {
        let index = self.open.len();
        if name.is_empty() || BLOCKING.contains(&name) {
            self.blocking.push(index);
        }
        if !name.is_empty() {
            self.at.entry(name.to_owned()).or_default().push(index);
        }
        self.open.push(name.to_owned());
        if self.open.len() > MAX_NESTING {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }

    fn close(&mut self, name: &str) {
        let Some(&index) = self.at.get(name).and_then(|at| at.last()) else {
            return;
        };
        if self.blocking.last().is_some_and(|b| *b > index) {
            return;
        }
        while self.open.len() > index {
            let Some(top) = self.open.pop() else {
                break;
            };
            if let Some(at) = self.at.get_mut(&top) {
                at.pop();
            }
            if self.blocking.last() == Some(&self.open.len()) {
                self.blocking.pop();
            }
        }
    }
}

/// Where the tag whose name ends at `i` ends: just past its `>`, skipping
/// attributes the way html5ever's tokenizer does, quoted values whole. `None`
/// if the input ends first.
fn tag_end(bytes: &[u8], mut i: usize) -> Option<usize> {
    let space = |b: &u8| b.is_ascii_whitespace();
    loop {
        while bytes.get(i).is_some_and(|b| space(b) || *b == b'/') {
            i = i.saturating_add(1);
        }
        if *bytes.get(i)? == b'>' {
            return i.checked_add(1);
        }
        // An attribute name: its first character may be anything, `=` too.
        i = i.saturating_add(1);
        while bytes
            .get(i)
            .is_some_and(|b| !space(b) && !matches!(b, b'/' | b'>' | b'='))
        {
            i = i.saturating_add(1);
        }
        while bytes.get(i).is_some_and(space) {
            i = i.saturating_add(1);
        }
        if bytes.get(i) != Some(&b'=') {
            continue;
        }
        i = i.saturating_add(1);
        while bytes.get(i).is_some_and(space) {
            i = i.saturating_add(1);
        }
        match *bytes.get(i)? {
            q @ (b'"' | b'\'') => {
                let start = i.saturating_add(1);
                let len = bytes.get(start..)?.iter().position(|b| *b == q)?;
                i = start.saturating_add(len).saturating_add(1);
            }
            b'>' => {}
            _ => {
                while bytes.get(i).is_some_and(|b| !space(b) && *b != b'>') {
                    i = i.saturating_add(1);
                }
            }
        }
    }
}

#[derive(Default)]
struct Counts {
    blocked: u32,
    trackers: u32,
    hits: Vec<TrackerHit>,
}

/// The URL prefix `cid_url` produces, if its scheme is acceptable.
fn cid_prefix(opts: &SanitizeOptions) -> Option<String> {
    let prefix = (opts.cid_url)("");
    let probe = (opts.cid_url)("x");
    let scheme = scheme_of(&prefix)?;
    if policy::FORBIDDEN_CID_SCHEMES.contains(&scheme.as_str())
        || !probe.starts_with(&prefix)
        || prefix.chars().any(|c| c.is_control() || c == '"')
    {
        return None;
    }
    Some(prefix)
}

/// The lowercase scheme of a URL, or `None` for a relative URL. Whitespace and
/// control characters are ignored, as browsers do (`java\tscript:`).
fn scheme_of(url: &str) -> Option<String> {
    let mut scheme = String::new();
    for c in url
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && !c.is_control())
    {
        match c {
            ':' => {
                return if scheme.is_empty() {
                    None
                } else {
                    Some(scheme)
                };
            }
            c if c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.') => {
                scheme.push(c.to_ascii_lowercase());
            }
            _ => return None,
        }
    }
    None
}

/// Strips whitespace and control characters and lowercases, for checks.
fn squash(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && !c.is_control())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn is_safe_data_image(value: &str) -> bool {
    let v = squash(value);
    let Some(rest) = v.strip_prefix("data:image/") else {
        return false;
    };
    let kind = rest.split([';', ',']).next().unwrap_or_default();
    policy::DATA_IMAGE_TYPES.contains(&kind) && rest.contains(',')
}

fn filter_attribute<'a>(
    element: &str,
    attribute: &str,
    value: &'a str,
    cid_prefix: Option<&str>,
) -> Option<Cow<'a, str>> {
    match (element, attribute) {
        ("a", "href") => {
            let scheme = scheme_of(value)?;
            policy::HREF_SCHEMES
                .contains(&scheme.as_str())
                .then_some(Cow::Borrowed(value))
        }
        ("img", "src") => {
            let scheme = scheme_of(value)?;
            let ok = match scheme.as_str() {
                "http" | "https" | "cid" => true,
                "data" => is_safe_data_image(value),
                // Already rewritten by a previous pass.
                _ => cid_prefix.is_some_and(|p| value.starts_with(p)),
            };
            ok.then_some(Cow::Borrowed(value))
        }
        (_, "style") => {
            let filtered = filter_style(value, element == "img");
            // Content its sender hid is marked here and removed after
            // cleaning, never shown (#1188); the mark keeps the filtered
            // style in case it stays.
            let mark = match hidden::hides_element(element, value) {
                hidden::Hiding::No => "",
                hidden::Hiding::Yes => hidden::HIDDEN_MARK,
                hidden::Hiding::Visibility => hidden::VISIBILITY_MARK,
            };
            (!filtered.is_empty() || !mark.is_empty())
                .then(|| Cow::Owned(format!("{mark}{filtered}")))
        }
        _ => Some(Cow::Borrowed(value)),
    }
}

/// Keeps only allow-listed, harmless declarations. On an `img`, the
/// declarations that hide it are also kept so the second stage can see them
/// (the image is then removed).
fn filter_style(style: &str, is_img: bool) -> String {
    let mut out: Vec<String> = Vec::new();
    for declaration in style.split(';') {
        let Some((name, value)) = declaration.split_once(':') else {
            continue;
        };
        // Unicode `trim` here, not CSS whitespace only (#1096): it shapes the
        // output, which the browser then reads as written, so trimming a
        // U+00A0 at either end only makes a declaration the browser would drop
        // into one it keeps, as the checks below see it. Changing it would
        // change the output, apart from the visible check.
        let name = name.trim().to_ascii_lowercase();
        // One trailing `!important` is checked apart from the value and put
        // back (#958, the lead's decision): "important" holds "import",
        // which the safety check rejects, so every `!important` used to go.
        let (value, important) = split_important(value.trim());
        if value.is_empty() {
            continue;
        }
        let allowed = policy::CSS_PROPERTIES.contains(&name.as_str())
            || keyword_allowed(&name, value)
            || (policy::COLOUR_ONLY_CSS_PROPERTIES.contains(&name.as_str()) && is_colour(value))
            || (is_img && hides_image(&name, value));
        if allowed && !pulls_out_of_reach(&name, value) && css_value_is_safe(value) {
            let important = if important { " !important" } else { "" };
            out.push(format!("{name}:{value}{important}"));
        }
    }
    out.join(";")
}

/// Whether the declaration can move content where no scrolling reaches it
/// (#1003, #1114): a remote image there loads unseen without counting as a
/// tracker. Left of or above the page's start, or past `MAX_REACHABLE_PX`
/// right or down (an ordinary push right or down can be scrolled to). These go:
///
/// - any negative margin: small ones add up over nested boxes;
/// - any negative `text-indent`;
/// - a negative `letter-spacing` or `word-spacing`, except down to -0.2em,
///   which is less than a letter or a space is wide, so each still moves the
///   line forward and they can't add up to a backwards jump;
/// - any of these past `MAX_REACHABLE_PX` in pixels, in either direction.
fn pulls_out_of_reach(name: &str, value: &str) -> bool {
    let negative = || {
        css_number::dimensions(value)
            .into_iter()
            .filter(|d| d.value < 0.0)
    };
    // A positive offset past MAX_REACHABLE_PX is out of reach too (#1114): browsers
    // clamp layout far beyond any scroll a reader makes.
    let too_far = || {
        css_number::dimensions(value)
            .iter()
            .any(|d| dimension_px(d).is_some_and(|px| px > policy::MAX_REACHABLE_PX))
    };
    match name {
        _ if name.starts_with("margin") || name == "text-indent" => {
            negative().next().is_some() || too_far()
        }
        "letter-spacing" | "word-spacing" => {
            negative().any(|d| !(d.unit == "em" && d.value >= -0.2)) || too_far()
        }
        _ => false,
    }
}

/// Whether a `min-width`/`min-height` value can make an image larger than a
/// tracker (#1114, #1123): a length above the limit, a `min-width` percentage
/// above 0 (it depends on the container's width, so it may be large), or
/// `stretch`/`-webkit-fill-available`/`-moz-available` (the container's size).
/// `min-content`/`max-content`/`fit-content` don't: they're the image's own
/// size, 1 px for a tracker; `fit-content(<length>)` holds it open only above
/// the limit. A `min-height` percentage doesn't: against an auto-height
/// container it computes to 0 (CSS 2.1 §10.7), as `auto_height` treats a `%`
/// height (#1118 review). `auto` (0 for an image outside flex and grid),
/// `initial`, `inherit`, `unset`, `0`, a negative length (invalid) or anything
/// unknown doesn't hold a 1px image open either.
fn holds_open(value: &str, axis: &str) -> bool {
    #[allow(clippy::cast_precision_loss)]
    let max = policy::TRACKER_MAX_PX as f32;
    let v = value.trim().to_ascii_lowercase();
    // The container's size: it may be large (#1123, the lead's decision).
    if matches!(
        v.as_str(),
        "stretch" | "-webkit-fill-available" | "-moz-available"
    ) {
        return true;
    }
    // The image's own size: a 1×1 tracker's is 1 px, so these don't hold it open (#1123,
    // correcting #1114's spec). `fit-content(<length>)` holds it open only above the limit.
    if matches!(v.as_str(), "min-content" | "max-content" | "fit-content") {
        return false;
    }
    if let Some(inner) = v
        .strip_prefix("fit-content(")
        .and_then(|r| r.strip_suffix(')'))
    {
        return css_number::single(inner)
            .filter(|d| d.unit != "%")
            .and_then(|d| dimension_px(&d))
            .is_some_and(|px| px > max);
    }
    match css_number::single(&v) {
        Some(d) if d.unit == "%" => axis == "width" && d.value > 0.0,
        Some(d) => dimension_px(&d).is_some_and(|px| px > max),
        None => false,
    }
}

/// A value and whether it ended in one `!important` (`! important`, any
/// case). Only a trailing one: anywhere else it stays in the value, where the
/// safety check rejects it.
fn split_important(value: &str) -> (&str, bool) {
    const WORD: &str = "important";
    let trimmed = value.trim_end();
    let Some(cut) = trimmed.len().checked_sub(WORD.len()) else {
        return (value, false);
    };
    let (head, tail) = (trimmed.get(..cut), trimmed.get(cut..));
    match (head, tail) {
        (Some(head), Some(tail)) if tail.eq_ignore_ascii_case(WORD) => {
            match head.trim_end().strip_suffix('!') {
                Some(rest) => (rest.trim_end(), true),
                None => (value, false),
            }
        }
        _ => (value, false),
    }
}

/// A layout property from [`policy::KEYWORD_CSS_PROPERTIES`] with one of its
/// keyword values (`!important` allowed) (#958).
fn keyword_allowed(name: &str, value: &str) -> bool {
    let v = squash(value);
    let v = v.strip_suffix("!important").unwrap_or(&v);
    policy::KEYWORD_CSS_PROPERTIES
        .iter()
        .find(|(property, _)| *property == name)
        .is_some_and(|(_, keywords)| keywords.contains(&v))
}

/// One colour value: `#` and 3, 4, 6 or 8 hex digits, an allow-listed colour
/// function with only numbers and angle units inside, or one plain keyword
/// (a colour name, or a harmless one such as `none` or `inherit`) (#958).
/// Never an image, gradient, position or a second token.
fn is_colour(value: &str) -> bool {
    let v = squash(value);
    let v = v.strip_suffix("!important").unwrap_or(&v);
    if let Some(hex) = v.strip_prefix('#') {
        return matches!(hex.len(), 3 | 4 | 6 | 8) && hex.chars().all(|c| c.is_ascii_hexdigit());
    }
    if let Some((function, rest)) = v.split_once('(') {
        return policy::CSS_FUNCTIONS.contains(&function)
            && rest.strip_suffix(')').is_some_and(|args| {
                // Numbers, separators, and `hsl`'s angle units (deg, turn, rad, grad).
                args.chars().all(|c| {
                    c.is_ascii_digit()
                        || matches!(c, '.' | ',' | '%' | '/' | '-')
                        || "degturnrad".contains(c)
                })
            });
    }
    !v.is_empty() && v.len() <= 32 && v.chars().all(|c| c.is_ascii_alphabetic())
}

fn hides_image(name: &str, value: &str) -> bool {
    let v = squash(value);
    match name {
        "display" => v == "none",
        "visibility" => v == "hidden",
        // The one CSS number reader (#1096): `0.` isn't a number. A browser
        // takes a percentage and clamps below 0 to 0 (#1105): `0%`, `-1` and
        // `-0.5%` hide it too.
        "opacity" => css_number::single(&v)
            .is_some_and(|d| (d.unit.is_empty() || d.unit == "%") && d.value <= 0.0),
        _ => false,
    }
}

/// Rejects anything that could load a resource or run code: `url(`,
/// `expression(`, `@import`, escapes, comments, `behavior`, bindings, and
/// any function not in the allow-list.
fn css_value_is_safe(value: &str) -> bool {
    if value
        .chars()
        .any(|c| c.is_control() || matches!(c, '\\' | '<' | '>' | '&' | '@' | '{' | '}'))
        || value.contains("/*")
    {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    if [
        "javascript",
        "vbscript",
        "behavior",
        "binding",
        "import",
        "expression",
        "url",
        "image",
    ]
    .iter()
    .any(|bad| lower.contains(bad))
    {
        return false;
    }
    // Every `(` must follow an allow-listed function name.
    for (i, c) in lower.char_indices() {
        if c == '(' {
            let head = lower.get(..i).unwrap_or_default();
            let name: String = head
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            if !policy::CSS_FUNCTIONS.contains(&name.as_str()) {
                return false;
            }
        }
    }
    true
}

// ---- Second stage: a scan over ammonia's canonical output -----------------

struct Tag<'a> {
    name: &'a str,
    /// Attribute name and raw (still escaped) value.
    attrs: Vec<(&'a str, &'a str)>,
    /// Byte offset just past the closing `>`.
    end: usize,
}

/// Parses the tag starting at `start` (which holds `<`). Returns `None` if it
/// isn't a tag. Quoted values are skipped whole, so a `>` or `<` inside one
/// can't confuse the scan.
fn parse_tag(s: &str, start: usize) -> Option<Tag<'_>> {
    let bytes = s.as_bytes();
    let mut i = start.checked_add(1)?;
    if !bytes.get(i)?.is_ascii_alphabetic() {
        return None;
    }
    let name_start = i;
    while bytes
        .get(i)
        .is_some_and(|b| !b.is_ascii_whitespace() && !matches!(b, b'>' | b'/'))
    {
        i = i.checked_add(1)?;
    }
    let name = s.get(name_start..i)?;
    let mut attrs = Vec::new();
    loop {
        while bytes
            .get(i)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'/')
        {
            i = i.checked_add(1)?;
        }
        match bytes.get(i)? {
            b'>' => {
                return Some(Tag {
                    name,
                    attrs,
                    end: i.checked_add(1)?,
                })
            }
            _ => {
                let a_start = i;
                while bytes
                    .get(i)
                    .is_some_and(|b| !b.is_ascii_whitespace() && !matches!(b, b'>' | b'/' | b'='))
                {
                    i = i.checked_add(1)?;
                }
                let a_name = s.get(a_start..i)?;
                let mut value = "";
                if bytes.get(i) == Some(&b'=') {
                    i = i.checked_add(1)?;
                    if let Some(q @ (b'"' | b'\'')) = bytes.get(i).copied() {
                        let v_start = i.checked_add(1)?;
                        let rel = s.get(v_start..)?.find(q as char)?;
                        let v_end = v_start.checked_add(rel)?;
                        value = s.get(v_start..v_end)?;
                        i = v_end.checked_add(1)?;
                    } else {
                        let v_start = i;
                        while bytes
                            .get(i)
                            .is_some_and(|b| !b.is_ascii_whitespace() && *b != b'>')
                        {
                            i = i.checked_add(1)?;
                        }
                        value = s.get(v_start..i)?;
                    }
                }
                if a_name.is_empty() {
                    // Can't make progress; give up on this tag.
                    return None;
                }
                attrs.push((a_name, value));
            }
        }
    }
}

fn unescape(raw: &str) -> String {
    raw.replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", "\u{a0}")
        .replace("&amp;", "&")
}

fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
    out
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        let decoded = (b == b'%')
            .then(|| {
                let hex = s.get(i.checked_add(1)?..i.checked_add(3)?)?;
                u8::from_str_radix(hex, 16).ok()
            })
            .flatten();
        match decoded {
            Some(d) => {
                out.push(d);
                i = i.saturating_add(3);
            }
            None => {
                out.push(b);
                i = i.saturating_add(1);
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A CSS length of at most [`policy::TRACKER_MAX_PX`] pixels, in any unit
/// (#1003 self-review: `max-width:0`, `width:0em` and `0.1in` shrink an image
/// as surely as `width:1px`). Relative units use a 16px font and a 400px-wide
/// phone.
/// A style size in pixels (any CSS length unit, a viewport-sized `%`), or
/// `None` for anything else. Finite for a clamped number (#1105).
fn css_size_px(value: &str) -> Option<f32> {
    dimension_px(&css_number::single(value)?)
}

/// One number and unit in pixels, by the same table as `css_size_px`.
fn dimension_px(d: &css_number::Dimension) -> Option<f32> {
    let n = d.value;
    let px = match d.unit.as_str() {
        "" | "px" => n,
        "pt" => n * 4.0 / 3.0,
        "pc" => n * 16.0,
        "in" => n * 96.0,
        "cm" => n * 96.0 / 2.54,
        "mm" => n * 96.0 / 25.4,
        "q" => n * 96.0 / 101.6,
        "em" | "rem" => n * 16.0,
        "ex" | "ch" => n * 8.0,
        "%" | "vw" | "vh" | "vmin" | "vmax" => n * 4.0,
        _ => return None,
    };
    Some(css_number::saturate(px))
}

/// A style size at or below the tracker limit. A negative size is invalid in
/// CSS, so a browser ignores it and the image keeps its own size: not tiny
/// (#1109 review: `width:-1e39px` isn't a tracker).
fn tiny_length(value: &str) -> bool {
    #[allow(clippy::cast_precision_loss)]
    let max = policy::TRACKER_MAX_PX as f32;
    css_size_px(value).is_some_and(|px| (0.0..=max).contains(&px))
}

/// An HTML `width`/`height` attribute as pixels, by HTML's rules for parsing
/// dimension values (HTML §2.3.4.4; #1100 review): leading ASCII whitespace
/// skipped, an optional `+`, digits with an optional fraction, and whatever
/// follows ignored, so `0.5&nbsp;`, `1px` and `2pt` are 0.5, 1 and 2 pixels.
/// A percentage isn't a size in pixels: `None`, as is no leading number. The
/// CSS reader (`css_number`) is for style values, whose rules differ.
fn html_dimension_px(value: &str) -> Option<f32> {
    let v = value.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let v = v.strip_prefix('+').unwrap_or(v);
    let int_end = v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len());
    let mut end = int_end;
    if v.get(end..end + 1) == Some(".") {
        let frac = v.get(end + 1..).map_or(0, |rest| {
            rest.find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len())
        });
        if frac > 0 {
            end += 1 + frac;
        }
    }
    if int_end == 0 && end == 0 {
        return None;
    }
    if v.get(end..end + 1) == Some("%") {
        return None;
    }
    v.get(..end)?.parse::<f32>().ok().filter(|n| n.is_finite())
}

/// Why an `<img>` is a tracker, if it is one: a known service first, then
/// the size and visibility rules.
fn tracker_hit(attrs: &[(&str, &str)]) -> Option<TrackerHit> {
    let src = attrs
        .iter()
        .find(|(name, _)| *name == "src")
        .map(|(_, raw)| unescape(raw))
        .unwrap_or_default();
    if let Some(hit) = known_tracker(&src) {
        return Some(hit);
    }
    let kind = size_or_visibility(attrs)?;
    let domain = host_and_path(&src)
        .map(|(host, _)| host)
        .unwrap_or_default();
    Some(TrackerHit { domain, kind })
}

fn size_or_visibility(attrs: &[(&str, &str)]) -> Option<TrackerKind> {
    #[allow(clippy::cast_precision_loss)]
    let max = policy::TRACKER_MAX_PX as f32;
    let tiny = |v: &str| html_dimension_px(v).is_some_and(|px| px <= max);
    for (name, raw) in attrs {
        let value = unescape(raw);
        match *name {
            // `width="0.5"` too (#1013 review): an attribute's number is pixels, read by HTML's
            // rules, not CSS's (#1100 review: `0.5&nbsp;` is 0.5px to a browser).
            "width" | "height" if tiny(&value) => return Some(TrackerKind::Tiny),
            "style" => {
                // A `min-` holds it open only when it can really be larger than a tracker
                // (#1114: `min-width:auto` doesn't, nor a negative one, #1109 review). Read once
                // per style, not once per declaration: a long style stays linear (#1267).
                let held = |axis: &str| {
                    let min = format!("min-{axis}");
                    value.split(';').any(|d| {
                        d.split_once(':').is_some_and(|(p, v)| {
                            p.trim().eq_ignore_ascii_case(&min)
                                && holds_open(split_important(v.trim()).0, axis)
                        })
                    })
                };
                let (held_width, held_height) = (held("width"), held("height"));
                for declaration in value.split(';') {
                    let Some((prop, val)) = declaration.split_once(':') else {
                        continue;
                    };
                    let prop = prop.trim().to_ascii_lowercase();
                    // A kept `!important` mustn't hide a tracker (#967 self-review).
                    let (val, _) = split_important(val.trim());
                    // Its own size in any unit, `max-` ones too (#1003 self-review), unless a
                    // larger `min-` on that axis wins, or a `%` height that resolves to `auto` under an
                    // auto-height parent (#1013 review).
                    let axis = prop.trim_start_matches("max-");
                    let held_open = match axis {
                        "width" => held_width,
                        "height" => held_height,
                        _ => false,
                    };
                    let auto_height = axis == "height" && val.trim_end().ends_with('%');
                    if matches!(
                        prop.as_str(),
                        "width" | "height" | "max-width" | "max-height"
                    ) && tiny_length(val)
                        && !held_open
                        && !auto_height
                    {
                        return Some(TrackerKind::Tiny);
                    }
                    if hides_image(&prop, val) {
                        return Some(TrackerKind::Hidden);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn process_images(
    html: &str,
    opts: &SanitizeOptions,
    cid_prefix: Option<&str>,
    counts: &mut Counts,
) -> String {
    let mut out = String::with_capacity(html.len());
    let mut pos = 0;
    while let Some(rel) = html.get(pos..).and_then(|rest| rest.find('<')) {
        let lt = pos.saturating_add(rel);
        out.push_str(html.get(pos..lt).unwrap_or_default());
        let Some(tag) = parse_tag(html, lt) else {
            // Not a tag we understand; keep the `<` and move on.
            out.push('<');
            pos = lt.saturating_add(1);
            continue;
        };
        let whole = html.get(lt..tag.end).unwrap_or_default();
        pos = tag.end;
        if !tag.name.eq_ignore_ascii_case("img") {
            out.push_str(whole);
            continue;
        }
        if let Some(hit) = tracker_hit(&tag.attrs) {
            counts.trackers = counts.trackers.saturating_add(1);
            push_unique(&mut counts.hits, hit);
            continue;
        }
        out.push_str("<img");
        for (name, raw) in &tag.attrs {
            if *name == "src" {
                let src = unescape(raw);
                let scheme = scheme_of(&src);
                match scheme.as_deref() {
                    Some("http" | "https") if !opts.allow_remote_content => {
                        counts.blocked = counts.blocked.saturating_add(1);
                        continue;
                    }
                    Some("cid") => {
                        let id = squash_cid(&src);
                        let mapped = (opts.cid_url)(&id);
                        if cid_prefix.is_some_and(|p| mapped.starts_with(p)) && !id.is_empty() {
                            out.push_str(" src=\"");
                            out.push_str(&escape(&mapped));
                            out.push('"');
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            out.push(' ');
            out.push_str(name);
            out.push_str("=\"");
            out.push_str(raw);
            out.push('"');
        }
        out.push('>');
    }
    out.push_str(html.get(pos..).unwrap_or_default());
    out
}

/// The content id inside a `cid:` URL, without `cid:` or angle brackets.
fn squash_cid(src: &str) -> String {
    let trimmed = src.trim();
    let rest = trimmed.get(4..).unwrap_or_default();
    let decoded = percent_decode(rest);
    decoded
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_css_filter_still_strips_hiding_styles() {
        // #1188 removes hidden elements before this runs, so the integration
        // tests no longer reach it with these; pin it here (#958, #967).
        for style in [
            "display:none",
            "overflow:hidden",
            "visibility:hidden",
            "opacity:0",
            "mso-hide:all",
        ] {
            assert_eq!(filter_style(style, false), "", "{style}");
        }
    }
    use proptest::prelude::*;

    fn opts(allow_remote_content: bool) -> SanitizeOptions {
        SanitizeOptions {
            allow_remote_content,
            cid_url: |id| format!("mailcrane-cid://msg-1/{id}"),
        }
    }

    fn run(html: &str, allow: bool) -> SanitizedHtml {
        sanitize_html(&UnsanitisedHtml::new(html.to_owned()), &opts(allow))
    }

    #[test]
    fn sanitize_deep_nesting_falls_back_to_text_quickly() {
        let depth = 50_000;
        let html = format!("<b>{}x{}", "<div>".repeat(depth), "</div>".repeat(depth));
        let out = run(&html, false);
        assert!(out.html.starts_with("<pre>"));
        assert!(!out.html.contains("<div"));
        // And the fallback is stable.
        assert_eq!(run(&out.html, false).html, out.html);
    }

    /// #1267: the tracker check reads a long image style in linear time.
    #[test]
    fn a_long_image_style_checks_in_linear_time() {
        let style = "color:red;".repeat(20_000);
        let start = std::time::Instant::now();
        assert!(tracker_hit(&[("src", "cid:a"), ("style", &style)]).is_none());
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        // A held-open size still counts once, wherever the `min-` is.
        let style = format!("width:1px;{}min-width:200px", "color:red;".repeat(20_000));
        assert!(tracker_hit(&[("src", "https://t.example/p"), ("style", &style)]).is_none());
        let style = format!("{}width:1px", "color:red;".repeat(20_000));
        assert!(tracker_hit(&[("src", "https://t.example/p"), ("style", &style)]).is_some());
    }

    /// #1267: the issue's whole message opens quickly.
    #[test]
    fn a_two_megabyte_image_style_sanitises_quickly() {
        let html = format!(
            "<img src=\"cid:a\" style=\"{}\">",
            "color:red;".repeat(200_000)
        );
        let start = std::time::Instant::now();
        let _ = run(&html, false);
        assert!(start.elapsed() < std::time::Duration::from_secs(30));
    }

    /// #1266: a closing tag that matches nothing open doesn't lower the
    /// depth, since html5ever ignores it and the tags really nest.
    #[test]
    fn a_stray_closing_tag_keeps_the_deep_nesting_fallback() {
        for stray in ["</x>", "</span>", "</b>"] {
            let html = format!("{}x", format!("<div>{stray}").repeat(5_000));
            let out = run(&html, false);
            assert!(out.html.starts_with("<pre>"), "{stray}");
            assert!(!out.html.contains("<div"), "{stray}");
        }
    }

    /// #1266: tags that close in order still sanitise as HTML, whatever their
    /// count, and a closer pops back to its own name.
    #[test]
    fn matched_closing_tags_keep_the_html() {
        let html = "<div><span>a</span></div>".repeat(5_000);
        assert!(!run(&html, false).html.starts_with("<pre>"));
        let html = "<div><span>a</div>".repeat(5_000);
        assert!(!run(&html, false).html.starts_with("<pre>"));
    }

    /// #1266 self-review: a closing tag html5ever ignores, or reads as text,
    /// doesn't lower the depth either: `</span>` doesn't close past a `<div>`,
    /// nor `</div>` past a `<table>` or `<object>`; formatting elements an
    /// outer closer pops come back; `</body>` and `</form>` close nothing;
    /// closers in comments, attribute values, raw text and RCDATA are text;
    /// and `</div:x>` isn't `</div>`.
    #[test]
    fn a_closing_tag_the_parser_ignores_keeps_the_fallback() {
        // `N` is a different number each time, so the Noah's Ark limit
        // doesn't cap the reopened `<b>`s.
        let cases = [
            "<span><div></span>",
            "<div><object></div>",
            "<div><table></div>",
            "<div><b id=N></div>",
            "<body><span></body>",
            "<form><span></form>",
            "<div><!--</div>-->",
            "<div title=\"</div>\">",
            "<div x='</div>'>",
            "<div><script></div></script>",
            "<div><style></div></style>",
            "<div><textarea></div></textarea>",
            "<div><title></div></title>",
            "<div><noscript></div></noscript>",
            "<div></div:x>",
        ];
        for case in cases {
            let mut html: String = (0..5_000)
                .map(|n| case.replace('N', &n.to_string()))
                .collect();
            html.push('x');
            let out = run(&html, false);
            assert!(out.html.starts_with("<pre>"), "{case}");
        }
    }

    /// #1266 self-review: well-formed comments, raw text and attributes, and
    /// a closer that pops plain elements, still sanitise as HTML.
    #[test]
    fn closed_comments_and_raw_text_keep_the_html() {
        for case in [
            "<div><!-- <div> --></div>",
            "<div title=\"<div>\">a</div>",
            "<div><style>p{}</style></div>",
            "<div><span><label>a</div>",
            "<div><span>a</SPAN></DIV>",
        ] {
            let html = case.repeat(5_000);
            assert!(!run(&html, false).html.starts_with("<pre>"), "{case}");
        }
    }

    /// #391: the too-deep fallback separates adjacent blocks too.
    #[test]
    fn the_deep_nesting_fallback_separates_blocks() {
        let depth = 50_000;
        let html = format!(
            "{}<h1>Heading</h1><p>Body</p>{}",
            "<div>".repeat(depth),
            "</div>".repeat(depth)
        );
        let out = run(&html, false);
        assert!(out.html.starts_with("<pre>"));
        assert!(
            !out.html.contains("HeadingBody"),
            "{}",
            out.html.get(..200).unwrap_or_default()
        );
        assert!(
            out.html.contains("Heading\nBody"),
            "one line per block (#446)"
        );
    }

    #[test]
    fn sanitize_moderate_nesting_is_kept() {
        let depth = 500;
        let html = format!("{}x{}", "<div>".repeat(depth), "</div>".repeat(depth));
        let out = run(&html, false);
        assert_eq!(out.html.matches("<div>").count(), depth);
    }

    #[test]
    fn sanitize_leading_byte_order_mark_is_stable() {
        for html in [
            "\0\u{feff}",
            "\u{feff}\u{feff}",
            "<img src=\"data:image/png;base64,AAAA\" style=\"opacity:0\">\u{feff}",
        ] {
            let first = run(html, false);
            assert_eq!(run(&first.html, false).html, first.html);
        }
    }

    fn html_soup() -> impl Strategy<Value = String> {
        let piece = prop_oneof![
            Just("<".to_owned()),
            Just(">".to_owned()),
            Just("\"".to_owned()),
            Just("'".to_owned()),
            Just("=".to_owned()),
            Just("&".to_owned()),
            Just("&#106;".to_owned()),
            Just("<img src=\"cid:a@example.org\">".to_owned()),
            Just("<img src=\"https://example.org/a.png\" width=\"1\">".to_owned()),
            Just("<img src=https://example.org/b.png onerror=x>".to_owned()),
            Just("<img src=\"data:image/png;base64,AAAA\" style=\"opacity:0\">".to_owned()),
            Just("<a href=\"javascript:x\">".to_owned()),
            Just("<a href=\"https://example.org\" target=_blank>".to_owned()),
            Just("<p style=\"color:red;background:url(x)\">".to_owned()),
            Just("<script>".to_owned()),
            Just("<svg><style>".to_owned()),
            Just("<!--".to_owned()),
            Just("-->".to_owned()),
            Just("<table><td>".to_owned()),
            Just("</p>".to_owned()),
            Just("<div>".to_owned()),
            "[a-z ]{0,8}",
            ".{0,12}",
        ];
        prop::collection::vec(piece, 0..24).prop_map(|v| v.concat())
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: proptest::test_runner::Config::default().cases.max(512),
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// No panic on arbitrary input, and sanitising twice changes nothing.
        #[test]
        fn sanitize_never_panics_and_is_idempotent(
            html in prop_oneof![html_soup(), ".{0,300}"],
            allow in any::<bool>(),
        ) {
            let first = run(&html, allow);
            let second = run(&first.html, allow);
            prop_assert_eq!(&second.html, &first.html);
            prop_assert_eq!(second.trackers_removed, 0);
            prop_assert_eq!(second.remote_resources_blocked, 0);
            let lower = first.html.to_ascii_lowercase();
            prop_assert!(!lower.contains("<script"));
            prop_assert!(!lower.contains("<iframe"));
        }

        /// #976: link text never panics on arbitrary inline styles and never
        /// passes the length cap, and has no invisible characters left.
        #[test]
        fn link_text_never_panics_or_overflows(
            styles in prop::collection::vec(
                prop_oneof![
                    "[a-z-]{1,16}:[ -~]{0,24}",
                    Just("font:0/0 a".to_owned()),
                    Just("margin:-1em 0 -3px".to_owned()),
                    Just("color:hsla(1turn,0%,0%,0)".to_owned()),
                    Just("font-size:-1e39px".to_owned()),
                ],
                0..6,
            ),
            text in ".{0,400}",
        ) {
            let mut html = String::from("<a href=\"https://example.org/\">");
            for (i, style) in styles.iter().enumerate() {
                let tag = ["span", "div", "font", "td", "b"].get(i % 5).copied().unwrap_or("span");
                html.push_str(&format!("<{tag} style=\"{}\">", escape(style)));
            }
            html.push_str(&escape(&text));
            html.push_str("</a>");
            let out = run(&html, false);
            for link in &out.links {
                let parts: Vec<&str> = link.text.split(LINK_TEXT_PARTS).collect();
                prop_assert!(parts.len() <= 2);
                for part in parts {
                    prop_assert!(part.chars().count() <= MAX_LINK_TEXT_CHARS);
                    prop_assert!(!part.chars().any(invisible_in_link_text));
                }
            }
        }
    }
}
