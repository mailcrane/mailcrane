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

mod ancestors;
mod colour;
mod css_number;
mod hidden;
mod markers;
mod message_dir;
mod nesting;
mod policy;
mod visible;

pub use message_dir::Dir;

/// Deepest tag nesting that is sanitised as HTML.
const MAX_NESTING: usize = 1024;

/// Most copies of formatting elements that are sanitised as HTML (#1530,
/// #2162): [`nesting::Work::copies`], each copy html5ever makes when it
/// opens a formatting element again weighted as 64 steps. Until #2162 this
/// was one budget for all the work, and every class was charged to it.
///
/// A copy is only made off the plain path, where every tag is also charged
/// to [`MAX_WALK_WORK`], so in every shape measured the walk cap stops the
/// input first: 100 `<b x=N>` reopened at each `<p>` come to 12,800 at the
/// walk cap (38 ms in a release build on a desktop), the font case 320.
/// No fixture passes 128; an unclosed `<font>` and `<b>` opened again in
/// each of 30,000 paragraphs stays HTML.
const MAX_NESTING_WORK: usize = 30_000_000;

/// Most walk that is sanitised as HTML (#1530, #2162): the estimated open
/// depth summed over every tag at which html5ever, ammonia or the link pass
/// walk the stack ([`nesting::Work::walk`]): a tag that closes or looks for
/// an element in scope (`</p>`, `<li>`, `<table>`, `<hr>`, a tag the scan
/// doesn't know), any tag with a formatting element open, in a table, in
/// SVG or with a copy pending, and each text in an open link. Without it a
/// message just under [`MAX_NESTING`] followed by millions of such tags
/// took seconds, every time it was opened.
///
/// One unit is about 5 to 7 ns. At the cap, 1,000 levels then as many of
/// one walker as it allows take 23 to 36 ms in a release build on a
/// desktop (`</p>` 23, `<li>` 24, `<table>` 34, `<hr>` 36; text in an open
/// link 14), about 0.25 s before #2162. Real mail is far below it: no
/// fixture passes 13,000, the layout fixtures repeated to 1 MB come to
/// 250,000, and 30,000 paragraphs at depth 20 stay HTML.
const MAX_WALK_WORK: usize = 5_000_000;

/// Most attribute work that is sanitised as HTML (#1533, #2162):
/// [`nesting::Work::attr_pairs`], a tag of `n` attributes charged
/// `n(n-1)/2` pairs, 8 to a step. 24 tags of [`MAX_ATTRS_PER_TAG`]
/// attributes stay HTML (38 to 45 ms in a release build on a desktop,
/// about 0.2 s for the 120 the old budget let through); the 25th falls
/// back. No fixture passes 1,800; 30,000 tags of 20 attributes come to
/// 712,500 and stay HTML.
const MAX_ATTR_PAIR_WORK: usize = 6_000_000;

/// Most tags that are sanitised as HTML (#2162): [`nesting::Work::tags`],
/// every start and end tag, those in CDATA or raw text in SVG included.
/// ammonia and the passes after it do a little at each tag however shallow
/// it is, 0.2 to 1.3 us depending on the tag, so this bounds the time of
/// the cheap tags the walk doesn't charge. Before #2166 the cap was 400,000
/// tags, where `<br>` took 0.33 s, `</b>` 0.09 s and `<table>` 0.61 s in a
/// release build on a desktop, at any depth: over the 50 ms the other caps
/// keep to, but under a flat 4 MB of `<br>` before #2162 (0.64 s). The
/// layout fixtures repeated to 1 MB have 37,000 tags, and the fixtures keep
/// ten times that in hand.
///
/// #2166: the cap is in units of a `<br>`, about 0.8 us in a release build
/// on a desktop, and is 600,000, so the flat table of 70,000 rows (3 MB,
/// 560,000 tags) stays HTML (about 0.4 s) as it did before #2162. A
/// `<table>` start tag and any tag in an open link are charged one unit more
/// each (1.5 and 1.2 us; a table in a link is three), so 300,000 `<table>`s
/// take about 0.45 s, and 600,000 `<br>` about 0.5 s, `</b>` 0.13 s. The
/// dearest shape measured is 290,000 `<p>x</p>` after a `<font>` (0.52 to
/// 0.61 s, which html5ever reconstructs for and the charge doesn't weight):
/// the worst case at the cap is about what it was before (0.61 s), not
/// lower. That is
/// over the 50 ms the other caps keep to: the time of a tag is ammonia's, so
/// 50 ms would allow 60,000 tags and send a 35,000-row table (1.5 MB, 0.2 s,
/// HTML today) to plain text.
const MAX_NESTING_TAGS: usize = 600_000;

/// Most attributes on one tag that is sanitised as HTML (#1533).
/// html5ever's tokenizer compares each new attribute's name with every
/// earlier one on the tag, so one tag of 100,000 attributes took 3.1 s in
/// a release build on a desktop, and the time grows with the square of the
/// count. Real mail has a few attributes a tag, about 20 at most; no
/// fixture has more than 8. At this cap one tag costs about 1.5 ms
/// (#2160), and [`MAX_ATTR_PAIR_WORK`] charges each tag for its attributes, so more than
/// 24 tags at it fall back too (#2162).
const MAX_ATTRS_PER_TAG: usize = 2_000;

/// Most escape work that is sanitised as HTML (#1534): for each text node
/// and attribute value, the `&`s and the bytes `0xC2` (U+0080 to U+00BF,
/// `&nbsp;` among them) in it, times its length. At each of those,
/// html5ever's serialiser looks over all the rest of the text for the next
/// `<` or `>` (`write_escaped` in html5ever 0.40's `serialize/mod.rs`), so
/// one long text node full of references took time growing with the
/// square of its size: `&amp;` 1,000,000 times in one `<p>` (5 MB) took
/// 13 s in a release build on a desktop. A reference, a bare `&` and a
/// literal U+00A0 cost the same, so all count.
///
/// One unit is about 2.6 ps on a desktop for `&amp;` (the scan counts its
/// five input bytes, the serialiser walks one), up to about 13 ps when
/// every input byte stays in the text, so the worst input under the cap
/// costs about 13 ms per call in a release build on a desktop, and about
/// 130 ms on a phone core 5 to 10 times slower. The reader sanitises up to
/// 3 strings of a message (the body, then its `rest` and `quote`), and the
/// cap applies to each call on its own.
///
/// It was 20,000,000,000 (about 0.26 s on a desktop) until #2160: the
/// fuzzer found a 138 KB text node of 138,000 `&` that came to 1.9e10,
/// just under it, so it was sanitised as HTML and took about 1 to 2.5 s
/// per call on a phone, from any sender. Real mail is far below the cap:
/// short text nodes between tags, each with a few references: no fixture
/// passes 80,000, the layout fixtures repeated to 1 MB included, which
/// leaves about 12,000 times headroom. One text node of 100 KB with an `&`
/// every 100 bytes comes to 100,000,000 and stays HTML; the same at 1 MB
/// (10,000,000,000) is shown as plain text.
const MAX_CHAR_REF_WORK: u64 = 1_000_000_000;

/// Largest ammonia output that goes on to the passes after it (#1531): a
/// backstop for any growth the pre-scan's budgets miss, so `drop_hidden`,
/// `process_images` and `collect_links` never walk, and copy, more than
/// this. Twice the largest input.
const MAX_SANITIZED_BYTES: usize = 2 * crate::limits::MAX_INPUT_BYTES;

/// Most times larger than its input ammonia's output may be (#1531): under
/// [`MAX_SANITIZED_BYTES`], the backstop for a small message that grows.
/// Real mail comes out of ammonia smaller than it went in (styles and
/// scripts go) or a little larger: `&amp;` for a bare `&` is 5 times, `rel`
/// on a bare `<a>` 11 (3 bytes to 33), and an unclosed `<font>` opened
/// again in short paragraphs about 8. The #1531 case grew 400 times
/// (164 KB to 70 MB). This and [`MAX_SANITIZED_BYTES`] bound the output's
/// size, not the time: the pre-scan's budgets bound that (#2160).
const MAX_SANITIZED_GROWTH: usize = 16;

/// Output that is always allowed, whatever the growth: small messages never
/// fall back for it.
const SANITIZED_FLOOR: usize = 1 << 20;

/// What [`sanitize_html`] may spend on a message before it shows it as
/// plain text.
struct Limits {
    budget: nesting::Budget,
    /// The most bytes of ammonia output.
    output: usize,
    /// Ammonia output up to this is allowed, whatever the input.
    floor: usize,
    /// Past the floor, the most times larger than the input it may be.
    growth: usize,
}

impl Limits {
    /// The most bytes of ammonia output for an input of `len` bytes.
    fn output_for(&self, len: usize) -> usize {
        self.output
            .min(self.floor.max(len.saturating_mul(self.growth)))
    }
}

const LIMITS: Limits = Limits {
    budget: nesting::Budget {
        depth: MAX_NESTING,
        work: nesting::Work {
            walk: MAX_WALK_WORK,
            copies: MAX_NESTING_WORK,
            attr_pairs: MAX_ATTR_PAIR_WORK,
            tags: MAX_NESTING_TAGS,
        },
        attrs_per_tag: MAX_ATTRS_PER_TAG,
        escapes: MAX_CHAR_REF_WORK,
    },
    output: MAX_SANITIZED_BYTES,
    floor: SANITIZED_FLOOR,
    growth: MAX_SANITIZED_GROWTH,
};

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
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
    /// [`MAX_LINKS`]. A list of exactly [`MAX_LINKS`] may have been cut: the
    /// links after it aren't in it, so a lookup there can't tell what a
    /// tapped link's text was (#2270). Read-only: collecting it changes
    /// nothing in `html`.
    pub links: Vec<LinkText>,
    /// The sender's direction for the whole message (#1861): a valid `dir`
    /// on the document's `<body>`, else on its `<html>`. Neither tag is in
    /// `html`, so the reader puts it on its own `<body>`; never written into
    /// `html` itself. A `dir` inside the message still wins where it is.
    pub message_dir: Option<Dir>,
}

/// Most links collected from one message.
pub const MAX_LINKS: usize = 500;
/// Most characters kept of each part of a link's text.
pub const MAX_LINK_TEXT_CHARS: usize = 200;

/// Separates the parts of [`LinkText::text`] (#976): U+2063 INVISIBLE
/// SEPARATOR. Every invisible character is removed from both parts, so the
/// sender can't put one in.
pub const LINK_TEXT_PARTS: char = '\u{2063}';

/// Ends [`LinkText::text`] when some of the link's text was not kept
/// (#2270): a part was cut at [`MAX_LINK_TEXT_CHARS`], or the collector
/// stopped reading the link's text at its read limit, so a site the text
/// names may be missing from it; or (#2279) the link holds an image's alt
/// beside other text, so how the two join on screen isn't known. U+2064 INVISIBLE PLUS: an invisible
/// character, removed from the text itself, so the sender can't put one in.
pub const LINK_TEXT_CUT: char = '\u{2064}';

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
    /// [`MAX_LINK_TEXT_CHARS`] characters. Then [`LINK_TEXT_CUT`] when some
    /// of the text was not kept. May be empty.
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
            .field("message_dir", &self.message_dir)
            .finish()
    }
}

/// The sender's direction for the whole of `html`, as
/// [`SanitizedHtml::message_dir`] reads it: a valid `dir` on the document's
/// `<body>`, else on its `<html>` (#1861). Read it from the whole message
/// before [`crate::split_html_quote`]: each part it returns starts
/// elsewhere, so each could find a different body (#3169 review). Linear in
/// the length of the document's head.
#[must_use]
pub fn message_dir(html: &UnsanitisedHtml) -> Option<Dir> {
    message_dir::message_dir(html.as_unsanitised_str())
}

/// Sanitises message HTML. Never panics.
pub fn sanitize_html(html: &UnsanitisedHtml, opts: &SanitizeOptions) -> SanitizedHtml {
    sanitize_within(html, opts, &LIMITS)
}

/// Whether [`sanitize_html`] would show `html` as plain text for nesting too
/// deep or too much work, so it isn't worth splitting (#1376).
pub(crate) fn too_costly(html: &str) -> bool {
    nesting::over_budget(html, &LIMITS.budget)
}

/// The message as plain text, for one too costly to sanitise as HTML: one
/// line per block, as in `text_plain` (#391, #446).
fn plain_fallback(html: &UnsanitisedHtml) -> SanitizedHtml {
    let text = crate::snippet::html_to_lines(html.as_unsanitised_str());
    SanitizedHtml {
        html: format!("<pre>{}</pre>", escape(&text)),
        remote_resources_blocked: 0,
        trackers_removed: 0,
        trackers: Vec::new(),
        links: Vec::new(),
        message_dir: message_dir::message_dir(html.as_unsanitised_str()),
    }
}

fn sanitize_within(
    html: &UnsanitisedHtml,
    opts: &SanitizeOptions,
    limits: &Limits,
) -> SanitizedHtml {
    // `ammonia` slows down sharply on very deep nesting, and the work at
    // each tag grows with the depth there, so a hostile message could freeze
    // the app. Show a message too deep, or too much work, as plain text
    // instead (#1266, #1530, #1531, #1533, #1534).
    if nesting::over_budget(html.as_unsanitised_str(), &limits.budget) {
        return plain_fallback(html);
    }
    // Read from the document, whose `<html>` and `<body>` ammonia drops (#1861).
    let message_dir = message_dir::message_dir(html.as_unsanitised_str());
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
    // Checked after ammonia has built the whole string: it spares the
    // passes below, not ammonia's own time or memory, so it is no guard
    // for a shape the pre-scan misses. The pre-scan is the guard.
    if cleaned.len() > limits.output_for(html.as_unsanitised_str().len()) {
        return plain_fallback(html);
    }

    // A long list can spell a word as a marker (#2295): its letter style
    // goes. Before hidden items go, since they count all the same.
    let cleaned = markers::limit_list_markers(&cleaned).unwrap_or(cleaned);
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
        message_dir,
    }
}

/// Characters a reader can't see in link text, so they're removed from it
/// (#976): Unicode format characters (soft hyphen, zero-width spaces and
/// joiners, bidi controls, word joiner, BOM, tags), other invisible fillers
/// and the very narrow spaces (six-per-em, punctuation, thin, hair, narrow
/// no-break, medium mathematical). Removing one can only join the text either
/// side of it, which never hides a host from the check. Every
/// default-ignorable counts, unassigned ones included
/// ([`is_default_ignorable`](crate::is_default_ignorable),
/// #1498).
pub fn invisible_in_link_text(c: char) -> bool {
    crate::is_default_ignorable(c)
        || matches!(
            u32::from(c),
            0x600..=0x605
                | 0x6DD
                | 0x70F
                | 0x890..=0x891
                | 0x8E2
                | 0x2006
                | 0x2008..=0x200A
                | 0x202F
                | 0x205F
                | 0xFFF9..=0xFFFB
                | 0x110BD
                | 0x110CD
                | 0x13430..=0x1343F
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

/// The elements that put a marker on the HTML parser's list of active
/// formatting elements (WHATWG HTML, "the list of active formatting
/// elements": `applet`, `object`, `marquee`, `template`, `td`, `th`,
/// `caption`). An `<a>` opened inside one of them, while it's open, doesn't
/// close an `<a>` opened outside it, and an `</a>` there doesn't close the
/// outer one either (#2265 review).
const FORMATTING_MARKERS: [&str; 7] = [
    "applet", "object", "marquee", "template", "td", "th", "caption",
];

/// `name` puts a marker on the active formatting list.
fn is_formatting_marker(name: &str) -> bool {
    FORMATTING_MARKERS
        .iter()
        .any(|m| m.eq_ignore_ascii_case(name))
}

/// Collects `<a href>` and the text a reader sees for it up to the matching
/// `</a>`, from sanitised HTML, as the WebView parses that HTML again (#2265).
/// Links nest only when the inner one is in a `<td>`, `<th>`, `<caption>`
/// (or another formatting marker, [`FORMATTING_MARKERS`]) opened inside the
/// outer one: the parser keeps the outer `<a>` open there. Anywhere else an
/// `<a>` closes the open one (the adoption agency), even when the sanitiser
/// wrote it nested, as it does after unwrapping an element it doesn't keep,
/// such as `<marquee>`. So the open links are a stack: `<a>` pushes, `</a>`
/// pops the innermost (when no marker opened since is still open), and text
/// goes to the innermost open link with an `href`, the one a tap on it opens
/// (an `<a>` without `href` passes the tap to its nearest ancestor link).
/// Text after an inner `</a>` goes back to the outer link.
/// [`LinkText::text`] holds the text the reader sees (#976, [`visible`]; a
/// block or line break separates the words either side) and, when
/// different, the full text, so a wrong guess about what's visible can't
/// drop a host from the check.
fn collect_links(html: &str) -> Vec<LinkText> {
    /// An open link with an `href`.
    struct Open {
        /// Its place in `links`, taken when it opened.
        slot: usize,
        /// What the reader sees, invisible characters already removed
        /// (except the override pair), `\n` at line breaks, spaces collapsed.
        seen: String,
        /// Every character, invisible ones removed, the same line breaks,
        /// spaces collapsed.
        full: String,
        /// Chunks of text and alts with something to read, counted to 2.
        pieces: u8,
        /// It holds an image's alt with something to read (#2279).
        has_alt: bool,
        /// How many elements were open in the walk once it opened, its own
        /// `<a>` among them: a frame opened since may reorder its text
        /// (#2303).
        depth: usize,
        /// It holds text or an alt with something to read that came inside
        /// such a frame: a float, a direction, an inline-block, a table box
        /// among right-to-left text (#2303).
        reordered: bool,
        /// Its text holds an isolate or embedding control, or a
        /// right-to-left mark (#2303 review).
        bidi_controls: bool,
    }
    /// What an open `<a>` is.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Kind {
        /// Collected: the last entry of `open`.
        Link,
        /// No `href`: its text goes to the link around it.
        Plain,
        /// An `href` past [`MAX_LINKS`]: not collected, and its text is its
        /// own, so it's dropped, never charged to the link around it.
        PastCap,
    }
    /// An open `<a>`.
    struct Anchor {
        kind: Kind,
        /// Formatting markers open when it opened.
        markers: usize,
    }
    // Only the first part of long text is needed.
    const BUDGET: usize = MAX_LINK_TEXT_CHARS.saturating_mul(8);
    /// Adds text the reader may see to `link`: a text chunk, or with
    /// `img` set, the `alt` of an image with those attributes, drawn with
    /// the image's own style (#2279). One path for both, so they can't
    /// drift. An alt is its own word: spaces either side, its overrides
    /// resolved inside it and dropped, so it never completes a host in the
    /// text beside it or reorders that text (#2279 review).
    fn add_chunk(
        seen: &mut visible::Visibility,
        link: &mut Open,
        chunk: &str,
        img: Option<&[(&str, String)]>,
    ) {
        if chunk
            .chars()
            .any(|c| !c.is_whitespace() && !invisible_in_link_text(c))
        {
            if link.pieces < 2 {
                link.pieces = link.pieces.saturating_add(1);
            }
            // Drawn where it is read only when nothing opened inside the
            // link moves it (#2303).
            if seen.reorders_since(link.depth) {
                link.reordered = true;
            }
        }
        // An isolate (LRI, RLI, FSI) or an embedding (LRE, RLE, LRO) in the
        // text reorders it as a frame would: an isolate is one neutral
        // (UAX #9 N1), so the right-to-left marks the check drops as
        // invisible draw two of them right to left, and `drawn_order`
        // resolves only RLO. Not checked, even in one chunk (#2303 review).
        // A right-to-left mark (RLM, ALM) too: in a right-to-left context,
        // which a `dir` around the link, on it, or an embedding in the text
        // before it may set, marks around a `.` draw `com.paypal` as
        // `paypal.com`, and the context isn't always known here (#2303
        // self-review). A false mark only costs the warning.
        if chunk.chars().any(|c| {
            matches!(
                c,
                '\u{2066}'
                    | '\u{2067}'
                    | '\u{2068}'
                    | '\u{202A}'
                    | '\u{202B}'
                    | '\u{202D}'
                    | '\u{200F}'
                    | '\u{061C}'
            )
        }) {
            link.bidi_controls = true;
        }
        let Some(attrs) = img else {
            if link.seen.len() < BUDGET {
                seen.push_visible(chunk, &mut link.seen);
            }
            add_full(link, chunk);
            return;
        };
        if link.seen.len() < BUDGET {
            let mut own = String::new();
            seen.push_visible_in("img", attrs, chunk, &mut own);
            visible::push_space(&mut link.seen);
            for c in drawn_order(&own)
                .chars()
                .filter(|c| !matches!(c, '\u{202E}' | '\u{202C}'))
            {
                if c.is_whitespace() {
                    visible::push_space(&mut link.seen);
                } else {
                    link.seen.push(c);
                }
            }
            visible::push_space(&mut link.seen);
        }
        visible::push_space(&mut link.full);
        add_full(link, chunk);
        visible::push_space(&mut link.full);
    }
    /// Adds `chunk` to the full text, invisible characters removed.
    fn add_full(link: &mut Open, chunk: &str) {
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
    // The text, and whether it was cut.
    let collapse = |s: &str| -> (String, bool) {
        let kept: String = s.chars().filter(|c| !invisible_in_link_text(*c)).collect();
        let words = kept
            .split(space_in_link_text)
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let mut chars = words.chars();
        let text: String = chars.by_ref().take(MAX_LINK_TEXT_CHARS).collect();
        (text, chars.next().is_some())
    };
    // `links` stays in the order the links opened: each takes its slot at
    // `<a>` (with empty text) and gets its text when it closes, so the
    // `MAX_LINKS` cap and the first-match lookup mean what they did when
    // links couldn't nest.
    let mut links: Vec<LinkText> = Vec::new();
    let mut pos = 0;
    let mut seen = visible::Visibility::default();
    // The collected links open, innermost last. Each holds a slot in
    // `links`, so there are at most `MAX_LINKS`. The text goes to the last
    // one, so each chunk is one push, never a walk of the stack.
    let mut open: Vec<Open> = Vec::new();
    // Every open `<a>`, innermost last. Two are only open together with a
    // marker between them, so this is bounded by the markers open, which
    // the sanitiser's nesting limit bounds.
    let mut anchors: Vec<Anchor> = Vec::new();
    // Formatting markers open now.
    let mut markers: usize = 0;
    // `PastCap` anchors open. No link is collected after one opens, so
    // they are all inside every collected link still open.
    let mut past_cap: usize = 0;
    let finish = |links: &mut Vec<LinkText>, link: Open| {
        let (visible, visible_cut) = collapse(&drawn_order(&link.seen));
        let (full, full_cut) = collapse(&link.full);
        // At the read limit, a later chunk may have gone unread (#2270
        // review: override pairs fill `seen` and then vanish from the text).
        let unread = link.seen.len() >= BUDGET || link.full.len() >= BUDGET;
        // An alt is drawn in its own box, which may not be drawn at all
        // (the image loaded, or `width`/`height` clip it), may be on its
        // own line, floated, set apart by `hspace`, a margin or a border,
        // or touching the text: so beside other text, how it joins that
        // text can't be known. Not checked (#2279 review).
        let beside_alt = link.has_alt && link.pieces > 1;
        // Text drawn out of source order (a float, a direction, an
        // isolate, an inline-block, table boxes among right-to-left text or
        // in an inline box) beside other text, or holding an isolate or
        // embedding control: the order it's drawn in isn't the order it's
        // read in, nor known (#2303).
        let reordered = (link.reordered && link.pieces > 1) || link.bidi_controls;
        let mut text = if full == visible {
            visible
        } else {
            format!("{visible}{LINK_TEXT_PARTS}{full}")
        };
        if visible_cut || full_cut || unread || beside_alt || reordered {
            text.push(LINK_TEXT_CUT);
        }
        if let Some(slot) = links.get_mut(link.slot) {
            slot.text = text;
        }
    };
    // Closes the innermost `<a>`.
    let close = |links: &mut Vec<LinkText>,
                 open: &mut Vec<Open>,
                 anchors: &mut Vec<Anchor>,
                 past_cap: &mut usize| {
        match anchors.pop().map(|a| a.kind) {
            Some(Kind::Link) => {
                if let Some(link) = open.pop() {
                    finish(links, link);
                }
            }
            Some(Kind::PastCap) => *past_cap = past_cap.saturating_sub(1),
            Some(Kind::Plain) | None => {}
        }
    };
    // After the cap, the walk goes on only to finish the links still open.
    while links.len() < MAX_LINKS || !open.is_empty() {
        let Some(rel) = html.get(pos..).and_then(|rest| rest.find('<')) else {
            break;
        };
        let lt = pos.saturating_add(rel);
        if let Some(link) = open.last_mut().filter(|_| past_cap == 0) {
            let chunk = unescape(html.get(pos..lt).unwrap_or_default());
            add_chunk(&mut seen, link, &chunk, None);
        }
        let Some(tag) = parse_tag(html, lt) else {
            // Closing tags aren't parsed as tags (no letter after `<`): skip
            // to the `>` and close the element. `</a>` closes the innermost
            // `<a>` unless a marker opened after it is still open (the
            // parser ignores it then); a stray one closes nothing. A
            // marker's end closes every `<a>` opened inside it.
            let rest = html.get(lt..).unwrap_or_default();
            if let Some(after) = rest.strip_prefix("</") {
                let name: String = after
                    .chars()
                    .take_while(char::is_ascii_alphanumeric)
                    .collect();
                if name.eq_ignore_ascii_case("a") {
                    if anchors.last().is_some_and(|a| a.markers >= markers) {
                        close(&mut links, &mut open, &mut anchors, &mut past_cap);
                    }
                } else if is_formatting_marker(&name) && markers > 0 {
                    while anchors.last().is_some_and(|a| a.markers >= markers) {
                        close(&mut links, &mut open, &mut anchors, &mut past_cap);
                    }
                    markers = markers.saturating_sub(1);
                }
                if seen.close(&name) {
                    if let Some(link) = open.last_mut() {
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
        if is_link && anchors.last().is_some_and(|a| a.markers >= markers) {
            // No marker between: the parser closes the open `<a>` here.
            close(&mut links, &mut open, &mut anchors, &mut past_cap);
        }
        if is_formatting_marker(tag.name) {
            markers = markers.saturating_add(1);
        }
        let attrs: Vec<(&str, String)> = tag.attrs.iter().map(|(n, v)| (*n, unescape(v))).collect();
        let opened = seen.open(tag.name, &attrs);
        if let Some(link) = open.last_mut() {
            if opened.pulls_left {
                // It's drawn over the space before it; a line break stays (#990 review).
                link.seen.truncate(link.seen.trim_end_matches(' ').len());
            }
            if opened.breaks {
                visible::push_break(&mut link.seen);
                visible::push_break(&mut link.full);
            }
        }
        // An image's `alt` is drawn in its place when it doesn't load (and
        // remote images are blocked by default), so it is link text too
        // (#2279). It is read even when the image may load (remote content
        // allowed, a `data:` or `cid:` image): a superset, safe because the
        // alt is its own word and an alt beside text marks the link not
        // checked (`add_chunk`, `finish`). The first `alt` counts,
        // as the HTML parser keeps the first of a repeated attribute.
        if tag.name.eq_ignore_ascii_case("img") {
            let alt = attrs.iter().find(|(n, _)| *n == "alt").map(|(_, v)| v);
            if let (Some(link), Some(alt)) = (open.last_mut().filter(|_| past_cap == 0), alt) {
                // An alt with nothing to read draws an empty box: no word.
                if alt
                    .chars()
                    .any(|c| !c.is_whitespace() && !invisible_in_link_text(c))
                {
                    link.has_alt = true;
                    add_chunk(&mut seen, link, alt, Some(&attrs));
                }
            }
        }
        if is_link {
            let href = attrs.iter().find(|(n, _)| *n == "href").map(|(_, h)| h);
            let kind = match href {
                Some(href) if links.len() < MAX_LINKS => {
                    open.push(Open {
                        slot: links.len(),
                        seen: String::new(),
                        full: String::new(),
                        pieces: 0,
                        has_alt: false,
                        depth: seen.depth(),
                        reordered: false,
                        bidi_controls: false,
                    });
                    links.push(LinkText {
                        href: href.clone(),
                        text: String::new(),
                    });
                    Kind::Link
                }
                Some(_) => {
                    past_cap = past_cap.saturating_add(1);
                    Kind::PastCap
                }
                None => Kind::Plain,
            };
            anchors.push(Anchor { kind, markers });
        }
    }
    // Unclosed at the end: finish them all, innermost first.
    while !anchors.is_empty() {
        close(&mut links, &mut open, &mut anchors, &mut past_cap);
    }
    links.truncate(MAX_LINKS);
    links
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
    split_scheme(url).map(|(scheme, _)| scheme)
}

/// What follows a URL's scheme and its colon, read as [`scheme_of`] reads
/// the scheme (#2460): `c\tid:foo` gives `foo`. `None` for a relative URL.
fn after_scheme(url: &str) -> Option<&str> {
    split_scheme(url).map(|(_, rest)| rest)
}

/// A URL's lowercase scheme and the rest after its colon, the one reading
/// of "the characters before the colon" (#2460): ASCII whitespace and
/// control characters there are skipped, as browsers skip them.
fn split_scheme(url: &str) -> Option<(String, &str)> {
    let mut scheme = String::new();
    for (i, c) in url.char_indices() {
        if c.is_ascii_whitespace() || c.is_control() {
            continue;
        }
        match c {
            ':' => {
                return if scheme.is_empty() {
                    None
                } else {
                    // `:` is one byte, so the rest starts on a char boundary.
                    Some((scheme, url.get(i.saturating_add(1)..)?))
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
        // A marker's number is drawn as letters in an alphabetic or Roman
        // style, text the link check never reads (#2282): 0 to 99 keeps the
        // numbers small. Some still spell a top-level domain (`vi`, `cu`),
        // and items without a number count up from here, so a list that can
        // pass what its style spells safely loses that style (#2295,
        // `markers`).
        ("ol", "start") | ("li", "value") => list_number(value)
            .is_some_and(|n| (0..=99).contains(&n))
            .then_some(Cow::Borrowed(value)),
        // A size or spacing attribute past reach goes, like the CSS one (#1123).
        _ if attribute_out_of_reach(element, attribute, value) => None,
        _ => Some(Cow::Borrowed(value)),
    }
}

/// Keeps only allow-listed, harmless declarations. On an `img`, the
/// declarations that hide it are also kept so the second stage can see them
/// (the image is then removed).
///
/// Split where a browser splits (#2459): never inside a quoted string, and a
/// string left open runs to the end of the style, so its declaration goes and
/// nothing after its quote is read as a declaration. The same for a comment
/// and a `(`, `[` or `{` block (#2463): an open one takes the rest of the style.
fn filter_style(style: &str, is_img: bool) -> String {
    let split = hidden::split_or_plain(style);
    let mut out: Vec<String> = Vec::new();
    let font_px = own_font_bound(style);
    for declaration in split.closed() {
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
        if allowed && !pulls_out_of_reach(&name, value, font_px) && css_value_is_safe(value) {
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
/// - a length in any of [`policy::REACH_CSS_PROPERTIES`] past
///   `MAX_REACHABLE_PX` in either direction, converted at its largest
///   plausible size ([`Reach::px`]; #1123): an `em` at `font_px`, the
///   largest font the element's own style can give it ([`own_font_bound`]).
///
/// Not covered (#1123, out of scope by the spec): offsets that add up over
/// nested boxes or multiply down them (an `em` under an ancestor's font
/// larger than [`policy::REACH_FONT_PX`]), and `letter-spacing`,
/// `word-spacing` or a large font repeated per letter or space.
fn pulls_out_of_reach(name: &str, value: &str, font_px: f32) -> bool {
    let negative = || {
        css_number::dimensions(value)
            .into_iter()
            .filter(|d| d.value < 0.0)
    };
    // A positive offset past MAX_REACHABLE_PX is out of reach too (#1114): browsers
    // clamp layout far beyond any scroll a reader makes.
    let too_far = || {
        policy::REACH_CSS_PROPERTIES.contains(&name)
            && offset_lengths(name, value).iter().any(|r| {
                r.px(name, font_px)
                    .is_some_and(|px| px.abs() > policy::MAX_REACHABLE_PX)
            })
    };
    match name {
        _ if name.starts_with("margin") || name == "text-indent" => {
            negative().next().is_some() || too_far()
        }
        "letter-spacing" | "word-spacing" => {
            negative().any(|d| !(d.unit == "em" && d.value >= -0.2)) || too_far()
        }
        _ => too_far(),
    }
}

/// Whether an HTML size or spacing attribute is past `MAX_REACHABLE_PX`
/// (#1123), as `pulls_out_of_reach` caps the CSS ones: `width="20000"`,
/// `cellpadding="20000"`, or a percentage over 100 (`width="800%"`: a share
/// of a container the cap holds to `MAX_REACHABLE_PX`). Read by HTML's rules,
/// so `800%x` and `800.%` are 800% too.
fn attribute_out_of_reach(element: &str, attribute: &str, value: &str) -> bool {
    let capped =
        policy::REACH_ATTRIBUTES.contains(&attribute) || (element == "hr" && attribute == "size");
    if !capped {
        return false;
    }
    html_dimension(value).is_some_and(|(n, percent)| {
        let px = if percent {
            n * policy::MAX_REACHABLE_PX / 100.0
        } else {
            n
        };
        px > policy::MAX_REACHABLE_PX
    })
}

/// The largest font an element's own style can give it, for the reach cap
/// (#1123): [`policy::REACH_FONT_PX`], or a larger size its `font-size` or
/// `font` sets (an `em` or `%` there at a parent of
/// [`policy::REACH_FONT_PX`]), so `font-size:9000px;padding-left:2em` reads
/// as 18,000 px. Every declaration counts, overridden ones and one left open
/// too, split as a browser splits (#2459).
fn own_font_bound(style: &str) -> f32 {
    hidden::split_or_plain(style)
        .all
        .into_iter()
        .filter_map(|d| d.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value))
        .filter(|(name, _)| name == "font-size" || name == "font")
        // Each read as its own property, as `pulls_out_of_reach` reads it: a
        // unitless `font-size` is px (#1716 review), a unitless number in `font` a weight.
        .flat_map(|(name, value)| offset_lengths(&name, split_important(value.trim()).0))
        .filter(|r| r.role == Role::FontSize)
        .filter_map(|r| r.px("font-size", policy::REACH_FONT_PX))
        .fold(policy::REACH_FONT_PX, f32::max)
}

/// What a length in a declaration sets, for the reach cap (#1123).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    /// A font size: an `em` or `%` is a share of the parent's font.
    FontSize,
    /// A line height: a `%` is a share of the font, and a unitless number a
    /// multiple of it that descendants inherit as a multiple.
    LineHeight,
    /// Any other length: a margin, padding, border, spacing, indent or size.
    Offset,
}

/// One length in a declaration and what it sets (#1123).
#[derive(Clone, Debug, PartialEq)]
struct Reach {
    role: Role,
    d: css_number::Dimension,
}

impl Reach {
    /// A margin, padding, border or spacing length.
    fn offset(d: css_number::Dimension) -> Self {
        Self {
            role: Role::Offset,
            d,
        }
    }

    /// A line height.
    fn line_height(d: css_number::Dimension) -> Self {
        Self {
            role: Role::LineHeight,
            d,
        }
    }

    /// A length already computed to `px`, in its `role`.
    fn px_length(role: Role, px: f32) -> Self {
        Self {
            role,
            d: css_number::Dimension {
                value: px,
                unit: "px".to_owned(),
            },
        }
    }

    /// Whether it is a unitless line height: inherited as a multiple, so a
    /// descendant's own font sets its length.
    fn is_factor(&self) -> bool {
        self.role == Role::LineHeight && self.d.unit.is_empty()
    }

    /// Its length in px at its largest plausible size, in the property
    /// `name`, at a font of `font_px` (#1123). A font size is a share of the
    /// parent's font, taken as [`policy::REACH_FONT_PX`]. A `%` is a share of
    /// the font in a line height, `letter-spacing` or `word-spacing`, and
    /// otherwise of the containing block (or of the line height, in
    /// `vertical-align`), which the cap holds to `MAX_REACHABLE_PX`: over
    /// 100% is out of reach. See [`reach_px`] for the units.
    fn px(&self, name: &str, font_px: f32) -> Option<f32> {
        let n = self.d.value;
        match self.role {
            Role::FontSize => reach_px(&self.d, policy::REACH_FONT_PX, policy::REACH_FONT_PX),
            Role::LineHeight if self.d.unit.is_empty() => Some(css_number::saturate(n * font_px)),
            Role::LineHeight => reach_px(&self.d, font_px, font_px),
            Role::Offset => {
                let hundred = if matches!(name, "letter-spacing" | "word-spacing") {
                    font_px
                } else {
                    policy::MAX_REACHABLE_PX
                };
                reach_px(&self.d, font_px, hundred)
            }
        }
    }
}

/// The lengths in a declaration that place content (#1123): its numbers with
/// their units and [`Role`], with hex colours (`#9999ff` isn't 9999 of a unit
/// `ff`) left out. In `font`, the lengths before `/` are the size (a
/// unitless number there is a weight, not a length) and the first token
/// after it the line height, if it is a number (`normal` is none; a number
/// later, in a family name such as `"Univers LT 105"`, isn't one: #1716
/// review).
fn offset_lengths(name: &str, value: &str) -> Vec<Reach> {
    let value = without_hex_colours(value);
    let with = |role| move |d| Reach { role, d };
    match name {
        "line-height" => css_number::dimensions(&value)
            .into_iter()
            .map(with(Role::LineHeight))
            .collect(),
        "font-size" => css_number::dimensions(&value)
            .into_iter()
            .map(with(Role::FontSize))
            .collect(),
        "font" => {
            let mut out = Vec::new();
            for (i, part) in slash_parts(&value).into_iter().enumerate() {
                // Only the part after the first `/` starts with the line height; a later `/` is in
                // the family name (`"Univers 45/105"`; #1716 self-review). A `/` in quotes is
                // the family's, never the line height's (#1744 self-review).
                let rest = if i != 1 {
                    part
                } else {
                    let part = part.trim_start_matches(css_number::is_css_space);
                    let end = part.find(css_number::is_css_space).unwrap_or(part.len());
                    let (first, rest) = part.split_at(end);
                    out.extend(
                        css_number::dimensions(first)
                            .into_iter()
                            .take(1)
                            .map(with(Role::LineHeight)),
                    );
                    rest
                };
                let role = if i == 0 { Role::FontSize } else { Role::Offset };
                out.extend(
                    css_number::dimensions(rest)
                        .into_iter()
                        .filter(|d| !d.unit.is_empty())
                        .map(with(role)),
                );
            }
            out
        }
        _ => css_number::dimensions(&value)
            .into_iter()
            .map(with(Role::Offset))
            .collect(),
    }
}

/// `value` split at each `/` outside quotes.
fn slash_parts(value: &str) -> Vec<&str> {
    let (mut out, mut quote, mut start) = (Vec::new(), None, 0);
    for (i, c) in value.char_indices() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '/') => {
                out.extend(value.get(start..i));
                start = i + 1;
            }
            _ => {}
        }
    }
    out.extend(value.get(start..));
    out
}

/// `value` with every hex colour (`#` and the name after it) blanked out.
fn without_hex_colours(value: &str) -> Cow<'_, str> {
    if !value.contains('#') {
        return Cow::Borrowed(value);
    }
    let mut out = String::with_capacity(value.len());
    let mut in_hash = false;
    for c in value.chars() {
        in_hash = c == '#'
            || (in_hash && (c.is_ascii_alphanumeric() || matches!(c, '_' | '-') || !c.is_ascii()));
        out.push(if in_hash { ' ' } else { c });
    }
    Cow::Owned(out)
}

/// One length in pixels at its largest plausible size, for the reach cap
/// only (#1123): font-relative units at `font_px` (the frame's real font in
/// the visible-text check, the element's [`own_font_bound`] in the
/// sanitiser; root-relative ones at [`policy::REACH_FONT_PX`]), `%` at
/// `hundred_px` the 100%, and the viewport at [`policy::REACH_VIEWPORT_PX`].
/// `ex` and `ch` count as a whole `em`, and the newer viewport and container
/// units (`svw`, `dvh`, `cqi`...) as `vw`. An `lh` or `rlh` is a line height,
/// which can be as tall as `MAX_REACHABLE_PX`, so more than one is out of
/// reach. `None` for anything that isn't a length.
///
/// The other table, [`dimension_px_at`], is a lower bound (the element's font, a
/// 320 px viewport) for "is this tiny?": the two mustn't be mixed up.
fn reach_px(d: &css_number::Dimension, font_px: f32, hundred_px: f32) -> Option<f32> {
    let n = d.value;
    let px = match d.unit.as_str() {
        "" | "px" => n,
        "pt" => n * 4.0 / 3.0,
        "pc" => n * 16.0,
        "in" => n * 96.0,
        "cm" => n * 96.0 / 2.54,
        "mm" => n * 96.0 / 25.4,
        "q" => n * 96.0 / 101.6,
        "em" | "ex" | "ch" | "cap" | "ic" => n * font_px,
        "rem" | "rex" | "rch" | "rcap" | "ric" => n * policy::REACH_FONT_PX,
        "lh" | "rlh" => n * policy::MAX_REACHABLE_PX,
        "%" => n * hundred_px / 100.0,
        "vw" | "vh" | "vi" | "vb" | "vmin" | "vmax" | "svw" | "svh" | "svi" | "svb" | "svmin"
        | "svmax" | "lvw" | "lvh" | "lvi" | "lvb" | "lvmin" | "lvmax" | "dvw" | "dvh" | "dvi"
        | "dvb" | "dvmin" | "dvmax" | "cqw" | "cqh" | "cqi" | "cqb" | "cqmin" | "cqmax" => {
            n * policy::REACH_VIEWPORT_PX / 100.0
        }
        _ => return None,
    };
    Some(css_number::saturate(px))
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
/// unknown doesn't hold a 1px image open either. `em` and its kin are shares
/// of the element's own font `font_px` (#2944): `min-width:1em` under
/// `font-size:0` is 0 px and holds nothing open. A viewport unit is priced at
/// [`policy::MIN_SIZE_VIEWPORT_PX`] (400 px), as before #2939, not the size
/// check's 320 px: `min-width:0.6vw` (2.4 px) still holds an image open,
/// while a minimum no larger than a 400 px phone's 2 px, such as
/// `min-width:0.5vw` under `width:0.5vw`, can't let a tracker through
/// (#2939 self-review).
fn holds_open(value: &str, axis: &str, font_px: f32) -> bool {
    #[allow(clippy::cast_precision_loss)]
    let max = policy::TRACKER_MAX_PX as f32;
    let px = |d: &css_number::Dimension| {
        if is_viewport_unit(&d.unit) {
            Some(css_number::saturate(
                d.value * policy::MIN_SIZE_VIEWPORT_PX / 100.0,
            ))
        } else if matches!(d.unit.as_str(), "ex" | "ch" | "cap" | "ic") {
            // A minimum is read at its largest (#2953 review): these can be
            // as wide as an `em`, where the size table takes half.
            Some(css_number::saturate(d.value * font_px))
        } else if matches!(d.unit.as_str(), "rex" | "rch" | "rcap" | "ric") {
            Some(css_number::saturate(d.value * 16.0))
        } else {
            dimension_px_at(d, font_px)
        }
    };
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
            .and_then(|d| px(&d))
            .is_some_and(|px| px > max);
    }
    match css_number::single(&v) {
        Some(d) if d.unit == "%" => axis == "width" && d.value > 0.0,
        Some(d) => px(&d).is_some_and(|px| px > max),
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

/// One number and unit in pixels for an element whose font is `font_px`
/// (#2932), a lower bound, right for "is this tiny?". The reach cap wants an
/// upper bound and uses [`reach_px`] (#1123). `em`, `ex`, `ch`, `cap` and
/// `ic` are shares of it (`ex`, `ch`, `cap` and `ic` at half an `em`, the
/// lower bound), `rem` and the other root units stay at 16 px (a message
/// can't set the root's font). Every viewport unit, with its `s`, `l` and
/// `d` forms, is a share of [`policy::TRACKER_VIEWPORT_PX`] (#2939: `1vw` is
/// 3.2 px). A `%` with nothing to resolve against keeps its old reading, 4 px
/// a percent. A zero is 0 px in any unit that is a length, so `0lh` and
/// `0cqw` are as tiny as `0px`; a non-zero value of one the table can't
/// price (a line height, a container unit: a container can be any size)
/// stays `None` (not tiny).
fn dimension_px_at(d: &css_number::Dimension, font_px: f32) -> Option<f32> {
    let n = d.value;
    let px = match d.unit.as_str() {
        "" | "px" => n,
        "pt" => n * 4.0 / 3.0,
        "pc" => n * 16.0,
        "in" => n * 96.0,
        "cm" => n * 96.0 / 2.54,
        "mm" => n * 96.0 / 25.4,
        "q" => n * 96.0 / 101.6,
        "em" => n * font_px,
        "rem" => n * 16.0,
        "ex" | "ch" | "cap" | "ic" => n * font_px / 2.0,
        "rex" | "rch" | "rcap" | "ric" => n * 8.0,
        "%" => n * 4.0,
        unit if is_viewport_unit(unit) => n * policy::TRACKER_VIEWPORT_PX / 100.0,
        "lh" | "rlh" | "cqw" | "cqh" | "cqi" | "cqb" | "cqmin" | "cqmax" if n == 0.0 => 0.0,
        _ => return None,
    };
    Some(css_number::saturate(px))
}

/// A viewport unit (CSS Values 4 §6.1.2), with its small, large and dynamic
/// forms, lowercase as `css_number` gives it.
fn is_viewport_unit(unit: &str) -> bool {
    let unit = unit
        .strip_prefix(['s', 'l', 'd'])
        .filter(|u| u.starts_with('v'))
        .unwrap_or(unit);
    matches!(unit, "vw" | "vh" | "vi" | "vb" | "vmin" | "vmax")
}

/// A style size at or below the tracker limit, for an `axis` (`width` or
/// `height`) of an image inside `parent`, in any unit (#1003 self-review:
/// `max-width:0`, `width:0em` and `0.1in` shrink an image as surely as
/// `width:1px`). `em` and its kin are shares of the image's own font
/// `font_px`. A `%` is a share of the nearest ancestor's definite size on that
/// axis (#2933); with none, a `%` width keeps its old reading (4 px a percent,
/// a lower bound for a 400 px phone) and a `%` height is not a size at all:
/// against an auto-height parent it computes to `auto` (#1013 review). A
/// negative size is invalid in CSS, so a browser ignores it and the image
/// keeps its own size: not tiny (#1109 review: `width:-1e39px` isn't a
/// tracker).
fn tiny_length(value: &str, axis: &str, parent: ancestors::Context, font_px: f32) -> bool {
    #[allow(clippy::cast_precision_loss)]
    let max = policy::TRACKER_MAX_PX as f32;
    let Some(d) = css_number::single(value) else {
        return false;
    };
    let px = if d.unit == "%" {
        let of = if axis == "height" {
            parent.height_px
        } else {
            parent.width_px
        };
        match of {
            Some(of) => Some(css_number::saturate(d.value * of / 100.0)),
            None if axis == "height" => None,
            None => dimension_px_at(&d, font_px),
        }
    } else {
        dimension_px_at(&d, font_px)
    };
    px.is_some_and(|px| (0.0..=max).contains(&px))
}

/// An HTML `width`/`height` attribute is read by HTML's rules for parsing
/// dimension values (HTML §2.3.4.4; #1100 review): leading ASCII whitespace
/// skipped, an optional `+`, digits with an optional fraction, and whatever
/// follows ignored, so `0.5&nbsp;`, `1px` and `2pt` are 0.5, 1 and 2 pixels.
/// The CSS reader (`css_number`) is for style values, whose rules differ.
///
/// Returns the number and whether it is a percentage: a `%` follows it, or follows a `.` with no digits after (`800.%`),
/// whatever comes after the `%` (#1123 self-review).
fn html_dimension(value: &str) -> Option<(f32, bool)> {
    let v = value.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let v = v.strip_prefix('+').unwrap_or(v);
    let int_end = v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len());
    let mut end = int_end;
    // Where a `%` would make it a percentage: past a `.` even with no digits after it.
    let mut unit_at = int_end;
    if v.get(end..end + 1) == Some(".") {
        let frac = v.get(end + 1..).map_or(0, |rest| {
            rest.find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len())
        });
        if frac > 0 {
            end += 1 + frac;
        }
        unit_at = int_end + 1 + frac;
    }
    if int_end == 0 && end == 0 {
        return None;
    }
    let percent = v.get(unit_at..unit_at + 1) == Some("%");
    let n = v
        .get(..end)?
        .parse::<f32>()
        .ok()
        .filter(|n| n.is_finite())?;
    Some((n, percent))
}

/// An `ol start` or `li value` as a browser reads it (HTML §2.3.4.1, rules
/// for parsing integers): ASCII whitespace skipped, an optional `+` or `-`,
/// one or more digits, and whatever follows ignored, so `5x` is 5 and `1e9`
/// is 1. `None` with no digits, or past 6 of them (out of any range a caller
/// keeps, and never an overflow).
fn list_number(value: &str) -> Option<i32> {
    let v = value.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let (negative, v) = match v.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, v.strip_prefix('+').unwrap_or(v)),
    };
    let digits = v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len());
    if digits == 0 || digits > 6 {
        return None;
    }
    let n = v.get(..digits)?.parse::<i32>().ok()?;
    Some(if negative { -n } else { n })
}

/// Why an `<img>` is a tracker, if it is one: a known service first, then
/// the size and visibility rules.
fn tracker_hit(attrs: &[(&str, &str)], parent: ancestors::Context) -> Option<TrackerHit> {
    let src = attrs
        .iter()
        .find(|(name, _)| *name == "src")
        .map(|(_, raw)| unescape(raw))
        .unwrap_or_default();
    if let Some(hit) = known_tracker(&src) {
        return Some(hit);
    }
    let kind = size_or_visibility(attrs, parent)?;
    let domain = host_and_path(&src)
        .map(|(host, _)| host)
        .unwrap_or_default();
    Some(TrackerHit { domain, kind })
}

/// What a child of an open element inherits or resolves its size against,
/// for the quote split, which keeps its own stack of open elements (#2939).
pub(crate) use ancestors::Context as SizeContext;

/// Raw attributes, `width`, `height` and `style` at least, as the tracker
/// pass reads them after cleaning (#2939): only those the element may keep,
/// each as the attribute filter leaves it, so a style value it drops
/// (`calc()`, `min()`, `var()`) prices nothing here either. A style's hidden
/// mark is taken off, as `hidden::drop_hidden` takes it off before the
/// tracker pass. Escaped again, as the cleaned output is, for the readers'
/// `unescape`. Only the first copy of a repeated attribute counts, as the
/// HTML parser keeps only that one (HTML §13.2.5.33); when the filter drops
/// it, the attribute is absent, never read from a later copy.
fn read_as_cleaned<R>(
    element: &str,
    attrs: &[(&str, &str)],
    read: impl FnOnce(&[(&str, &str)]) -> R,
) -> R {
    let element = element.to_ascii_lowercase();
    let own = policy::TAG_ATTRIBUTES
        .iter()
        .find(|(tag, _)| *tag == element)
        .map_or(&[] as &[&str], |(_, attrs)| *attrs);
    // Distinct names seen so far: few (the quote split passes four kinds), so
    // a long run of copies costs one short scan each.
    let mut seen: Vec<&str> = Vec::new();
    let cleaned: Vec<(&str, String)> = attrs
        .iter()
        .filter(|(name, _)| {
            let first = !seen.iter().any(|s| s.eq_ignore_ascii_case(name));
            if first {
                seen.push(name);
            }
            first
        })
        .filter(|(name, _)| policy::GENERIC_ATTRIBUTES.contains(name) || own.contains(name))
        .filter_map(|&(name, raw)| {
            let decoded = unescape(raw);
            let value = filter_attribute(&element, name, &decoded, None)?;
            let value = value
                .strip_prefix(hidden::HIDDEN_MARK)
                .or_else(|| value.strip_prefix(hidden::VISIBILITY_MARK))
                .unwrap_or(&value);
            Some((name, escape(value)))
        })
        .collect();
    let view: Vec<(&str, &str)> = cleaned.iter().map(|(k, v)| (*k, v.as_str())).collect();
    read(&view)
}

/// The context element `name` with these raw attributes gives its children
/// inside `parent`, as the tracker pass reads it (#2939). An element the
/// sanitiser strips (not in `policy::TAGS`) gives none of its own: its
/// children are the parent's.
pub(crate) fn size_context(name: &str, attrs: &[(&str, &str)], parent: SizeContext) -> SizeContext {
    if !policy::TAGS
        .iter()
        .any(|tag| tag.eq_ignore_ascii_case(name))
    {
        return parent;
    }
    read_as_cleaned(name, attrs, |attrs| {
        ancestors::context_of(name, attrs, parent)
    })
}

/// How the sanitiser hides an element, for the quote split (#2961).
pub(crate) use hidden::Hiding;

/// Whether the sanitiser removes an element named `name` with everything in
/// it (`policy::CLEAN_CONTENT_TAGS`), for the quote split (#2961).
pub(crate) fn cleans_content(name: &str) -> bool {
    policy::CLEAN_CONTENT_TAGS.contains(&name)
}

/// How the inline style of element `name`, with these raw attributes, hides
/// it with all its content, as the sanitiser reads it (#1188), for the quote
/// split (#2961). Only an element the sanitiser keeps keeps its style, and
/// only the first `style` counts, as html5ever keeps only that one. A value
/// with a character reference isn't read (`No`, fail safe): the attribute
/// filter sees it decoded.
pub(crate) fn hiding(name: &str, attrs: &[(&str, &str)]) -> Hiding {
    if !policy::TAGS.contains(&name) {
        return Hiding::No;
    }
    match attrs.iter().find(|(attr, _)| *attr == "style") {
        Some((_, value)) if !value.contains('&') => hidden::hides_element(name, value),
        _ => Hiding::No,
    }
}

/// Whether a `style` attribute with this raw value could undo a
/// `visibility:hidden` above it, as the sanitiser reads it (#1188), for the
/// quote split (#2961). One with a character reference may (fail safe).
pub(crate) fn may_unhide(style: &str) -> bool {
    style.contains('&') || hidden::may_unhide(style)
}

/// Whether an image with these raw attributes inside `parent` is
/// tracker-sized or hidden, as the tracker pass reads it: the quote split
/// doesn't count it as content (#1376, #2939).
pub(crate) fn is_tracker_sized(attrs: &[(&str, &str)], parent: SizeContext) -> bool {
    read_as_cleaned("img", attrs, |attrs| {
        size_or_visibility(attrs, parent).is_some()
    })
}

/// The size and visibility rules for one image's attributes inside `parent`,
/// the context its open ancestors give (#2932, #2933): the tracker pass's
/// stack, or the quote split's (#2939).
fn size_or_visibility(attrs: &[(&str, &str)], parent: ancestors::Context) -> Option<TrackerKind> {
    #[allow(clippy::cast_precision_loss)]
    let max = policy::TRACKER_MAX_PX as f32;
    // The image's own font, for its `em` sizes: its `font-size` is relative to the parent's.
    let font_px = ancestors::context_of("img", attrs, parent).font_px;
    // `width="100%"` is a share of the nearest ancestor's definite width or height.
    let tiny = |axis: &str, v: &str| match html_dimension(v) {
        Some((n, false)) => n <= max,
        Some((n, true)) => match axis {
            "width" => parent.width_px,
            _ => parent.height_px,
        }
        .is_some_and(|of| css_number::saturate(n * of / 100.0) <= max),
        None => false,
    };
    for (name, raw) in attrs {
        let value = unescape(raw);
        match *name {
            // `width="0.5"` too (#1013 review): an attribute's number is pixels, read by HTML's
            // rules, not CSS's (#1100 review: `0.5&nbsp;` is 0.5px to a browser).
            "width" | "height" if tiny(name, &value) => return Some(TrackerKind::Tiny),
            "style" => {
                // Split as a browser splits (#2459): a `;` inside a quoted string
                // doesn't end a declaration, and one left open is dropped, as the
                // CSS filter drops it. Nor inside a comment or a block, and
                // one left open takes the rest of the style (#2463).
                let declarations = hidden::split_or_plain(&value).closed();
                // A `min-` holds it open only when it can really be larger than a tracker
                // (#1114: `min-width:auto` doesn't, nor a negative one, #1109 review). Read once
                // per style, not once per declaration: a long style stays linear (#1267).
                let held = |axis: &str| {
                    let min = format!("min-{axis}");
                    declarations.iter().any(|d| {
                        d.split_once(':').is_some_and(|(p, v)| {
                            p.trim().eq_ignore_ascii_case(&min)
                                && holds_open(split_important(v.trim()).0, axis, font_px)
                        })
                    })
                };
                let (held_width, held_height) = (held("width"), held("height"));
                for declaration in &declarations {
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
                    if matches!(
                        prop.as_str(),
                        "width" | "height" | "max-width" | "max-height"
                    ) && tiny_length(val, axis, parent, font_px)
                        && !held_open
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
    // The open elements, for the size an image resolves against (#2932, #2933).
    let mut open = ancestors::Stack::default();
    while let Some(rel) = html.get(pos..).and_then(|rest| rest.find('<')) {
        let lt = pos.saturating_add(rel);
        out.push_str(html.get(pos..lt).unwrap_or_default());
        if let Some(name) = close_tag_name(html, lt) {
            open.close(name);
        }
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
            let context = ancestors::context_of(tag.name, &tag.attrs, open.top());
            open.open(tag.name, context);
            continue;
        }
        if let Some(hit) = tracker_hit(&tag.attrs, open.top()) {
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

/// The name in a close tag (`</div>`) starting at `lt`, if it is one.
fn close_tag_name(html: &str, lt: usize) -> Option<&str> {
    let rest = html.get(lt.checked_add(2)?..)?;
    if html.as_bytes().get(lt.checked_add(1)?) != Some(&b'/') {
        return None;
    }
    let end = rest
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(rest.len());
    rest.get(..end).filter(|name| !name.is_empty())
}

/// The content id inside a `cid:` URL, without `cid:` or angle brackets. The
/// scheme goes as [`scheme_of`] found it (#2460): `c\tid:foo` is `foo`.
fn squash_cid(src: &str) -> String {
    let rest = after_scheme(src).unwrap_or_default();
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

    /// #1716 review: the font bound reads each declaration as its own
    /// property, as `pulls_out_of_reach` does: a unitless `font-size` is px,
    /// a unitless number in `font` a weight.
    #[test]
    fn the_font_bound_reads_each_property_as_itself() {
        assert_eq!(own_font_bound("font-size:9000"), 9000.0);
        assert_eq!(own_font_bound("FONT-SIZE : 9000px"), 9000.0);
        assert_eq!(own_font_bound("font:900 12px a"), policy::REACH_FONT_PX);
        assert!(pulls_out_of_reach(
            "padding-left",
            "2em",
            own_font_bound("font-size:9000")
        ));
    }

    /// #1716 review: the line height in `font` is the first token after `/`
    /// only, never a number in the family name.
    #[test]
    fn the_font_line_height_is_the_token_after_the_slash() {
        let line_heights = |v: &str| {
            offset_lengths("font", v)
                .into_iter()
                .filter(|r| r.role == Role::LineHeight)
                .map(|r| r.d.value)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            line_heights("12px/normal \"Univers LT 105\""),
            Vec::<f32>::new()
        );
        assert_eq!(line_heights("12px/normal Univers 105"), Vec::<f32>::new());
        assert_eq!(line_heights("12px/1.5 \"Univers LT 105\""), vec![1.5]);
        assert_eq!(line_heights("12px / 2 a"), vec![2.0]);
        // #1716 self-review: a later `/` is in the family name.
        assert_eq!(line_heights("14px/1.4 \"Univers 45/105\""), vec![1.4]);
        let font = policy::REACH_FONT_PX;
        assert!(!pulls_out_of_reach(
            "font",
            "14px/1.4 \"Univers 45/105\"",
            font
        ));
        assert!(!pulls_out_of_reach(
            "font",
            "12px/normal \"Univers LT 105\"",
            font
        ));
        assert!(pulls_out_of_reach("font", "12px/105 a", font));
    }

    /// #1744 self-review: a `/` inside a quoted family isn't the one before
    /// the line height, even when the font names none.
    #[test]
    fn a_slash_in_a_quoted_family_is_no_line_height() {
        let value = "14px \"Univers 45/105\"";
        assert!(offset_lengths("font", value)
            .iter()
            .all(|r| r.role != Role::LineHeight));
        assert!(!pulls_out_of_reach("font", value, policy::REACH_FONT_PX));
        assert!(!pulls_out_of_reach(
            "font",
            "14px 'a/9'",
            policy::REACH_FONT_PX
        ));
    }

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

    /// #1861: the sender's `<body>` or `<html>` direction is a field, never
    /// markup: the fragment has no `<body>` and no `dir` the message didn't
    /// put on an inner element, and an inner `dir` is kept as it was.
    #[test]
    fn the_senders_body_direction_is_a_field_not_markup() {
        let evil = format!("<body dir=\"{}\">x", "rtl ".repeat(2560));
        for (html, want) in [
            (
                "<html><body dir=\"rtl\"><p>x</p></body></html>",
                Some(Dir::Rtl),
            ),
            ("<html dir=rtl><body><p>x</p></body></html>", Some(Dir::Rtl)),
            ("<body dir=\"LTR\"><p>x</p>", Some(Dir::Ltr)),
            // Not trimmed (HTML §2.3.3): invalid, so the root's.
            ("<html dir=rtl><body dir=\"LTR \"><p>x</p>", Some(Dir::Rtl)),
            (
                "<html dir=\"ltr\"><body dir=\"rtl\"><p>x</p>",
                Some(Dir::Rtl),
            ),
            ("<body dir=\"rtl;color:red\"><p>x</p>", None),
            ("<body dir=\"evil\"><p>x</p>", None),
            (evil.as_str(), None),
            ("<p>x</p>", None),
        ] {
            let out = run(html, false);
            assert_eq!(out.message_dir, want, "{html:?}");
            assert!(!out.html.contains("<body"), "{html:?}: {}", out.html);
            assert!(!out.html.contains("dir="), "{html:?}: {}", out.html);
            assert!(!out.html.contains("color:red"), "{html:?}");
            assert_eq!(
                out.html,
                run(&html.replace(" dir", " lang"), false).html,
                "{html:?}"
            );
        }
        let inner = run("<body dir=\"rtl\"><p dir=\"ltr\">x</p>", false);
        assert_eq!(inner.message_dir, Some(Dir::Rtl));
        assert_eq!(inner.html, "<p dir=\"ltr\">x</p>");
        // A message too costly to sanitise keeps its direction as plain text.
        let deep = format!("<body dir=\"rtl\">{}x", "<div>".repeat(2_000));
        let fallback = run(&deep, false);
        assert!(fallback.html.starts_with("<pre>"));
        assert_eq!(fallback.message_dir, Some(Dir::Rtl));
    }

    /// The kept `style` of the first `<img>` in sanitised output, unescaped.
    fn img_style(html: &str) -> Option<String> {
        let at = html.find("<img")?;
        let rest = html.get(at..)?;
        let start = rest.find("style=\"")?.saturating_add(7);
        let value = rest.get(start..)?;
        let end = value.find('"')?;
        Some(unescape(value.get(..end)?))
    }

    /// #2459: the issue's input. A browser reads the open `'` to the end of
    /// the style, so only `width:1px;height:1px` apply: a 1×1 tracker. The
    /// `min-` sizes after the quote are inside the string and hold nothing open.
    #[test]
    fn an_open_string_does_not_hide_a_tracker_size() {
        for (label, style) in [
            (
                "'",
                "width:1px;height:1px;font-family:'x;min-width:50px;min-height:50px",
            ),
            (
                "&quot;",
                "width:1px;height:1px;font-family:&quot;x;min-width:50px;min-height:50px",
            ),
            (
                "&#39;",
                "width:1px;height:1px;font-family:&#39;x;min-width:50px;min-height:50px",
            ),
            (
                "upper case",
                "WIDTH:1px;HEIGHT:1px;FONT-FAMILY:'x;MIN-WIDTH:50px;MIN-HEIGHT:50px",
            ),
            (
                "after !important",
                "width:1px;height:1px;color:red !important';min-width:50px;min-height:50px",
            ),
        ] {
            let html = format!("<p>a</p><img src=\"https://example.com/p.gif\" style=\"{style}\">");
            let out = run(&html, true);
            assert_eq!(out.trackers_removed, 1, "{label}: {}", out.html);
            assert!(!out.html.contains("<img"), "{label}: {}", out.html);
            assert_eq!(
                out.trackers.first().map(|h| h.kind.clone()),
                Some(TrackerKind::Tiny),
                "{label}"
            );
        }
        // The kept style the second stage reads is the browser's view.
        let kept = filter_style(
            "width:1px;height:1px;font-family:'x;min-width:50px;min-height:50px",
            true,
        );
        assert_eq!(kept, "width:1px;height:1px");
        assert_eq!(
            size_or_visibility(&[("style", kept.as_str())], ancestors::Context::ROOT),
            Some(TrackerKind::Tiny)
        );
    }

    /// #2459: an open string in the first declaration takes every one after
    /// it: no size is left, so the image is judged by its other attributes.
    #[test]
    fn an_open_string_first_takes_every_declaration_after_it() {
        assert_eq!(
            filter_style("font-family:'x;width:1px;height:1px", true),
            ""
        );
        assert_eq!(
            filter_style("font-family:\"x;width:1px;height:1px", true),
            ""
        );
        // In the middle, with `'` inside a `"` string that never closes.
        assert_eq!(
            filter_style("width:1px;font-family:\"a'b;height:1px", true),
            "width:1px"
        );
        // A newline ends it as a bad string: its declaration goes, and the
        // text up to the next `;` with it.
        assert_eq!(
            filter_style("color:red;font-family:'x\nheight:1px", true),
            "color:red"
        );
        let out = run(
            "<p>a</p><img src=\"https://example.com/p.gif\" style=\"font-family:'x;width:1px;height:1px\" width=\"600\" height=\"300\">",
            true,
        );
        assert_eq!(out.trackers_removed, 0, "{}", out.html);
        assert!(
            out.html.contains("src=\"https://example.com/p.gif\""),
            "{}",
            out.html
        );
        assert_eq!(img_style(&out.html), None, "{}", out.html);
    }

    /// #2459 review: a newline ends a string as a bad string (CSS Syntax 3
    /// §4.3.5): only its declaration goes, and a tracker size after it is
    /// still read, as main read it. An escaped newline continues the string.
    #[test]
    fn a_newline_ends_a_string() {
        for (label, nl) in [
            ("LF", "&#10;"),
            ("CR", "&#13;"),
            ("FF", "&#12;"),
            ("CR LF", "&#13;&#10;"),
        ] {
            let style = format!("font-family:'x{nl};width:1px;height:1px");
            let html = format!("<p>a</p><img src=\"https://example.com/p.gif\" style=\"{style}\">");
            let out = run(&html, true);
            assert_eq!(out.trackers_removed, 1, "{label}: {}", out.html);
            assert!(!out.html.contains("<img"), "{label}: {}", out.html);
        }
        for nl in ["\n", "\r", "\x0c", "\r\n"] {
            let style = format!("font-family:'x{nl};width:1px;height:1px");
            assert_eq!(filter_style(&style, true), "width:1px;height:1px", "{nl:?}");
            assert!(
                is_tracker_sized(
                    &[
                        ("src", "https://example.com/p.gif"),
                        ("style", style.as_str())
                    ],
                    SizeContext::ROOT
                ),
                "{nl:?}"
            );
            // Escaped, the newline is part of the string, which stays open.
            let style = format!("font-family:'x\\{nl};width:1px;height:1px");
            assert_eq!(filter_style(&style, true), "", "{nl:?}");
        }
        // The bad string's declaration never reaches the output, where the
        // newline that ended it would be gone.
        assert_eq!(
            filter_style("width:1px;font-family:\"a\n;height:1px", true),
            "width:1px;height:1px"
        );
    }

    /// #2459 review: an unquoted `url(` runs to its `)`, as a browser reads
    /// it (CSS Syntax 3 §4.3.6): a quote in it makes a bad url, not a string,
    /// and a `;` in it doesn't split. A tracker size after it is still read.
    #[test]
    fn an_unquoted_url_is_no_string() {
        let split = |style: &str| hidden::split_declarations(style).map(|s| (s.all.len(), s.open));
        for style in [
            "background:url(a'b);width:1px;height:1px",
            "background:URL(a\"b;c);width:1px;height:1px",
            "background:url( a'b );width:1px;height:1px",
            "background:url(a\\);b);width:1px;height:1px",
            "background:url('a;b');width:1px;height:1px",
            "background:url(\n\"a;b\");width:1px;height:1px",
        ] {
            assert_eq!(split(style), Some((3, false)), "{style}");
            assert!(
                is_tracker_sized(
                    &[("src", "https://example.com/p.gif"), ("style", style)],
                    SizeContext::ROOT
                ),
                "{style}"
            );
        }
        // Not the name `url`: the quote opens a string.
        assert_eq!(split("background:xurl(a'b);width:1px"), Some((1, true)));
        assert_eq!(split("background:-url(a'b);width:1px"), Some((1, true)));
        // An unquoted url never closed runs to the end, like an open string.
        assert_eq!(
            split("width:1px;background:url(a;height:1px"),
            Some((2, true))
        );
        assert_eq!(split("url("), Some((1, true)));
        let html = "<p>a</p><img src=\"https://example.com/p.gif\" style=\"background:url(a'b);width:1px;height:1px\">";
        let out = run(html, true);
        assert_eq!(out.trackers_removed, 1, "{}", out.html);
        assert!(!out.html.contains("<img"), "{}", out.html);
    }

    /// #2459: a balanced string is one declaration to a browser, `;` and all.
    #[test]
    fn a_semicolon_inside_a_string_never_splits() {
        assert_eq!(
            filter_style("font-family:\"a;b\";color:red", false),
            "font-family:\"a;b\";color:red"
        );
        assert_eq!(
            filter_style("font-family:'a;b';color:red", false),
            "font-family:'a;b';color:red"
        );
        // The `min-width` inside the string holds nothing open.
        for style in [
            "font-family:'a;min-width:50px;min-height:50px';width:1px;height:1px",
            "width:1px;height:1px;font-family:\"a;min-width:50px;min-height:50px\"",
        ] {
            let html = format!("<p>a</p><img src=\"https://example.com/p.gif\" style=\"{style}\">");
            let out = run(&html, true);
            assert_eq!(out.trackers_removed, 1, "{style}: {}", out.html);
            assert!(!out.html.contains("<img"), "{style}: {}", out.html);
            assert_eq!(
                size_or_visibility(&[("style", style)], ancestors::Context::ROOT),
                Some(TrackerKind::Tiny),
                "{style}"
            );
        }
        // A real `min-` beside the string still holds the image open.
        let style = "font-family:'a;b';width:1px;height:1px;min-width:50px;min-height:50px";
        assert_eq!(
            size_or_visibility(&[("style", style)], ancestors::Context::ROOT),
            None
        );
    }

    /// #2459: an escaped quote doesn't end a string in the splitter, and the
    /// value's `\` is rejected anyway, so that declaration goes.
    #[test]
    fn an_escaped_quote_does_not_end_a_string() {
        let split = hidden::split_declarations("font-family:'a\\';b';color:red");
        let split = split.as_ref().map(|s| (s.all.clone(), s.open));
        assert_eq!(
            split,
            Some((vec!["font-family:'a\\';b'", "color:red"], false))
        );
        assert_eq!(
            filter_style("font-family:'a\\';b';color:red", false),
            "color:red"
        );
    }

    /// #2459 review: a style with a comment or a block is split on every `;`,
    /// as before, not dropped whole: its tracker-sized declarations still make
    /// a 1x1 image a removed tracker, here and in the quote check.
    #[test]
    fn a_style_with_a_comment_or_block_is_split_as_before() {
        for style in [
            "width:1px;height:1px;color:red/*x*/",
            "width:1px;height:1px;a{b}",
            "font-family:'/*';width:1px;height:1px",
        ] {
            assert_eq!(filter_style(style, true), "width:1px;height:1px", "{style}");
            let html = format!("<p>a</p><img src=\"https://example.com/p.gif\" style=\"{style}\">");
            let out = run(&html, true);
            assert_eq!(out.trackers_removed, 1, "{style}: {}", out.html);
            assert!(!out.html.contains("<img"), "{style}: {}", out.html);
        }
        // The quote check reads the attributes as the style filter leaves
        // them (#2939): a comment in the value still reads as the size before
        // it.
        for style in [
            "width:1px;height:1px;color:red/*x*/",
            "width:1px;height:1px/**/",
        ] {
            assert!(
                is_tracker_sized(
                    &[("src", "https://example.com/p.gif"), ("style", style)],
                    SizeContext::ROOT
                ),
                "{style}"
            );
        }
    }

    /// The number of declarations the shared splitter finds, and whether the
    /// last one is open.
    fn split_shape(style: &str) -> Option<(usize, bool)> {
        hidden::split_declarations(style).map(|s| (s.all.len(), s.open))
    }

    /// #2463: an open `[` or `(` block takes the rest of the style, as a
    /// browser reads it, so a tracker's size before it still counts and the
    /// declarations after it are no declarations.
    #[test]
    fn an_open_block_takes_the_rest_of_the_style() {
        for style in [
            "width:1px;height:1px;border:[;min-width:50px;min-height:50px",
            "width:1px;height:1px;border:rgb(;min-width:50px;min-height:50px",
            "width:1px;height:1px;a:([;b:c);min-width:50px;min-height:50px",
            "width:1px;height:1px;border:[/**/;min-width:50px;min-height:50px",
            "width:1px;height:1px;border:{;min-width:50px;min-height:50px",
        ] {
            assert_eq!(filter_style(style, true), "width:1px;height:1px", "{style}");
            let html = format!("<p>a</p><img src=\"https://example.com/p.gif\" style=\"{style}\">");
            let out = run(&html, true);
            assert_eq!(out.trackers_removed, 1, "{style}: {}", out.html);
            assert!(!out.html.contains("<img"), "{style}: {}", out.html);
        }
    }

    /// #2463: blocks split where a browser splits them.
    #[test]
    fn blocks_split_where_a_browser_splits() {
        for (style, shape) in [
            ("background:rgb(1,2,3);width:1px", (2, false)),
            ("margin:calc(1px + [x]);height:1px", (2, false)),
            ("font-family:\"a;b\";width:1px", (2, false)),
            ("a:(b;c);d:e", (2, false)),
            // A `)` in a string inside a block doesn't close it.
            ("a:(\"x)\";width:1px", (1, true)),
            // A closer that isn't the block's own does nothing.
            ("a:(b];width:1px", (1, true)),
            ("a:[b);width:1px", (1, true)),
            // A closer with no block does nothing either.
            ("a:b);width:1px", (2, false)),
            ("a:b]];width:1px", (2, false)),
            // An escaped bracket is no bracket.
            ("a:\\(;width:1px", (2, false)),
            ("a:\\5b;width:1px", (2, false)),
            // A bracket in an unquoted url or a comment is no bracket.
            ("background:url(a[b);width:1px", (2, false)),
            ("a:b/*(*/;width:1px", (2, false)),
            // A newline doesn't end a block.
            ("a:(\n;width:1px", (1, true)),
            ("border:[;width:1px !important", (1, true)),
            ("(;a:b", (1, true)),
            ("", (1, false)),
            ("a:é(;b:c", (1, true)),
            ("a:(é);b:c", (2, false)),
        ] {
            assert_eq!(split_shape(style), Some(shape), "{style:?}");
        }
    }

    /// #2463: what is and isn't the url token. Only the ident `url` (its
    /// letters may be escaped) right before `(` with no quote after opens
    /// it; a hash, an at-keyword, a unit or a space before `(` is a block.
    #[test]
    fn only_the_url_ident_opens_a_url() {
        for (style, shape) in [
            ("a:url(x[;b:c", (1, true)),
            ("a:URL(x[);b:c", (2, false)),
            ("a:\\75rl(x[);b:c", (2, false)),
            ("a:ur\\l(x[);b:c", (2, false)),
            ("a:\\000075 rl(x[);b:c", (2, false)),
            // A block, not a url: the `[` stays open.
            ("a:#url(x[);b:c", (1, true)),
            ("a:@url(x[);b:c", (1, true)),
            ("a:1url(x[);b:c", (1, true)),
            ("a:-url(x[);b:c", (1, true)),
            ("a:xurl(x[);b:c", (1, true)),
            ("a:url (x[);b:c", (1, true)),
            ("a:u/**/rl(x[);b:c", (1, true)),
            ("a:url(\"x[\");b:c", (2, false)),
            ("a:url( 'x[' );b:c", (2, false)),
            // A number then a `.` then `url` is a url.
            ("a:5.url(x[);b:c", (2, false)),
        ] {
            assert_eq!(split_shape(style), Some(shape), "{style:?}");
        }
        // A quote in an unquoted url makes a bad url, which still runs to
        // its `)`: the image's size is read as before.
        let html = "<p>a</p><img src=\"https://example.com/p.gif\" \
                    style=\"background:url(a'b);width:1px;height:1px\">";
        assert_eq!(run(html, true).trackers_removed, 1);
    }

    /// #2463: a hex escape takes one whitespace after it, a newline too, so
    /// a string goes on past `\a` and a newline.
    #[test]
    fn a_hex_escape_takes_the_newline_after_it() {
        assert_eq!(split_shape("a:'x\\a\n;b';c:d"), Some((2, false)));
        assert_eq!(split_shape("a:'x\\a\r\n;b';c:d"), Some((2, false)));
        assert_eq!(split_shape("a:'x\\g\n;b';c:d"), Some((2, true)));
    }

    /// #2463: a style that nests deep and never closes is open from there
    /// on, in linear time.
    #[test]
    fn a_deep_style_is_open_and_fast() {
        for style in [
            format!("width:1px;height:1px;a:{}", "(".repeat(100_000)),
            format!("width:1px;height:1px;a:{}", "[;".repeat(100_000)),
            format!("width:1px;height:1px;a:{}", "{(;".repeat(100_000)),
        ] {
            let started = std::time::Instant::now();
            let split = hidden::split_declarations(&style).expect("splits");
            assert!(split.open);
            assert_eq!(split.closed(), vec!["width:1px", "height:1px"]);
            assert_eq!(filter_style(&style, true), "width:1px;height:1px");
            assert!(started.elapsed() < std::time::Duration::from_secs(1));
        }
    }

    /// #2463 self-review: deep nesting that a browser closes again is closed
    /// here too, however deep, so a tracker's size after it still counts.
    #[test]
    fn deep_balanced_nesting_still_splits() {
        for depth in [300, 100_000] {
            let style = format!(
                "a:{}{};width:1px;height:1px",
                "([".repeat(depth),
                "])".repeat(depth)
            );
            assert_eq!(split_shape(&style), Some((3, false)), "{depth}");
            let html = format!("<p>a</p><img src=\"https://example.com/p.gif\" style=\"{style}\">");
            assert_eq!(run(&html, true).trackers_removed, 1, "{depth}");
        }
    }

    /// #2459 review: the hidden check reads the declarations a browser
    /// applies. An open string after `display:none` takes only its own
    /// declaration, so the element is still hidden and its remote image goes.
    #[test]
    fn an_open_string_does_not_unhide_an_element() {
        for style in [
            "display:none;display:'",
            "opacity:0;opacity:'",
            "display:none;color:red;font-family:'x;display:block",
        ] {
            let html = format!(
                "<p>a</p><div style=\"{style}\"><img src=\"https://example.com/p.gif\" width=\"300\" height=\"200\"></div>"
            );
            let out = run(&html, true);
            assert!(
                !out.html.contains("example.com/p.gif"),
                "{style}: {}",
                out.html
            );
        }
    }

    /// #2459: hidden link text is judged by the browser's view. With the open
    /// string the `color` isn't applied, and either way the host is in the
    /// text the link check reads.
    #[test]
    fn link_text_after_an_open_string_is_read_as_shown() {
        let out = run(
            "<a href=\"https://evil.example.net/\"><span style=\"font-family:'x;color:#fff\">bank.example.com</span></a>",
            true,
        );
        let link = out
            .links
            .first()
            .map(|l| l.text.clone())
            .unwrap_or_default();
        assert_eq!(link, "bank.example.com", "{}", out.html);
        // The balanced shape: white text stays white, so it's hidden text,
        // and the full text still carries the host.
        let out = run(
            "<a href=\"https://evil.example.net/\"><span style=\"color:#fff;font-family:'a;color:#000;b'\">bank.example.com</span></a>",
            true,
        );
        let link = out
            .links
            .first()
            .map(|l| l.text.clone())
            .unwrap_or_default();
        assert_ne!(link, "bank.example.com", "{}", out.html);
        assert!(link.contains("bank.example.com"), "{link}");
    }

    /// #2459: one pass per style, however many quotes or `;` it holds.
    #[test]
    fn a_long_style_is_split_once() {
        let quotes = "'".repeat(100_000);
        let split = hidden::split_declarations(&quotes);
        assert_eq!(
            split.as_ref().map(|s| (s.all.len(), s.open)),
            Some((1, false))
        );
        let semis = ";".repeat(100_000);
        let split = hidden::split_declarations(&semis);
        assert_eq!(
            split.as_ref().map(|s| (s.all.len(), s.open)),
            Some((100_001, false))
        );
        let open = format!("width:1px;font-family:'{semis}");
        let split = hidden::split_declarations(&open);
        assert_eq!(
            split.as_ref().map(|s| (s.all.len(), s.open)),
            Some((2, true))
        );
        assert_eq!(filter_style(&open, true), "width:1px");
        let html = format!(
            "<p>a</p>{}",
            format!("<img src=\"https://example.com/p.gif\" style=\"height:1px;{open}\">")
                .repeat(50)
        );
        assert_eq!(run(&html, true).trackers_removed, 50);
    }

    /// One token of a style, as the reference tokeniser reads it: only what
    /// splitting needs.
    enum RefToken {
        Semicolon,
        Open(char),
        Close(char),
        BadString,
        Other,
    }

    fn ref_at(cs: &[(usize, char)], k: usize) -> Option<char> {
        cs.get(k).map(|&(_, c)| c)
    }

    /// CSS Syntax 3 §4.2: a newline (CR and FF too, before preprocessing).
    fn ref_newline(c: Option<char>) -> bool {
        matches!(c, Some('\n' | '\r' | '\x0c'))
    }

    fn ref_whitespace(c: Option<char>) -> bool {
        matches!(c, Some(' ' | '\t')) || ref_newline(c)
    }

    /// §4.3.8: a `\` and a code point after it that is no newline.
    fn ref_valid_escape(cs: &[(usize, char)], k: usize) -> bool {
        ref_at(cs, k) == Some('\\')
            && ref_at(cs, k + 1).is_some()
            && !ref_newline(ref_at(cs, k + 1))
    }

    /// §4.3.7, from the code point after the `\`: the code point it stands
    /// for and the index after the escape.
    fn ref_escape(cs: &[(usize, char)], k: usize) -> (char, usize) {
        let digit = |k: usize| ref_at(cs, k).and_then(|c| c.to_digit(16));
        let Some(first) = digit(k) else {
            return (ref_at(cs, k).unwrap_or('\u{FFFD}'), k + 1);
        };
        let mut value = first;
        let mut k = k + 1;
        let mut digits = 1;
        while digits < 6 {
            let Some(d) = digit(k) else { break };
            value = value * 16 + d;
            k += 1;
            digits += 1;
        }
        let k = if ref_at(cs, k) == Some('\r') && ref_at(cs, k + 1) == Some('\n') {
            k + 2
        } else if ref_whitespace(ref_at(cs, k)) {
            k + 1
        } else {
            k
        };
        let c = char::from_u32(value)
            .filter(|&c| c != '\0')
            .unwrap_or('\u{FFFD}');
        (c, k)
    }

    /// §4.3.14: the rest of a bad url, to its `)` or the end. The index
    /// after it, and whether the end came first.
    fn ref_bad_url(cs: &[(usize, char)], mut k: usize) -> (usize, bool) {
        loop {
            match ref_at(cs, k) {
                Some(')') => return (k + 1, false),
                None => return (k, true),
                _ if ref_valid_escape(cs, k) => k = ref_escape(cs, k + 1).1,
                _ => k += 1,
            }
        }
    }

    /// §4.3.6, from after `url(` and its whitespace: the index after the url
    /// token, and whether the end came first.
    fn ref_url(cs: &[(usize, char)], mut k: usize) -> (usize, bool) {
        let non_printable =
            |c: char| matches!(c, '\0'..='\x08' | '\x0b' | '\x0e'..='\x1f' | '\x7f');
        loop {
            match ref_at(cs, k) {
                Some(')') => return (k + 1, false),
                None => return (k, true),
                w if ref_whitespace(w) => {
                    while ref_whitespace(ref_at(cs, k)) {
                        k += 1;
                    }
                    return match ref_at(cs, k) {
                        Some(')') => (k + 1, false),
                        None => (k, true),
                        _ => ref_bad_url(cs, k),
                    };
                }
                Some('"' | '\'' | '(') => return ref_bad_url(cs, k),
                Some(c) if non_printable(c) => return ref_bad_url(cs, k),
                Some('\\') if ref_valid_escape(cs, k) => k = ref_escape(cs, k + 1).1,
                Some('\\') => return ref_bad_url(cs, k),
                Some(_) => k += 1,
            }
        }
    }

    /// An independent reading of a style's declarations from the CSS Syntax 3
    /// tokeniser (§4.3) and block rules (§5.4.7 to §5.4.9), written from the
    /// spec, not from the splitter: the declarations split at a `;` outside
    /// every block, whether a string, url or block is open at the end, and
    /// which declarations hold a bad string.
    fn reference_split(style: &str) -> (Vec<String>, bool, Vec<bool>) {
        let cs: Vec<(usize, char)> = style.char_indices().collect();
        let offset = |k: usize| cs.get(k).map_or(style.len(), |&(o, _)| o);
        let name_start = |c: char| c.is_ascii_alphabetic() || c == '_' || !c.is_ascii();
        let name = |c: char| name_start(c) || c.is_ascii_digit() || c == '-';
        let mut tokens: Vec<(usize, RefToken)> = Vec::new();
        let mut open_at_end = false;
        let mut k = 0;
        while let Some(c) = ref_at(&cs, k) {
            let at = offset(k);
            let token = if c == '/' && ref_at(&cs, k + 1) == Some('*') {
                k += 2;
                while ref_at(&cs, k).is_some()
                    && !(ref_at(&cs, k) == Some('*') && ref_at(&cs, k + 1) == Some('/'))
                {
                    k += 1;
                }
                if ref_at(&cs, k).is_some() {
                    k += 2;
                }
                RefToken::Other
            } else if ref_whitespace(Some(c)) {
                while ref_whitespace(ref_at(&cs, k)) {
                    k += 1;
                }
                RefToken::Other
            } else if c == '"' || c == '\'' {
                k += 1;
                loop {
                    match ref_at(&cs, k) {
                        None => {
                            open_at_end = true;
                            break RefToken::Other;
                        }
                        Some(q) if q == c => {
                            k += 1;
                            break RefToken::Other;
                        }
                        n if ref_newline(n) => break RefToken::BadString,
                        Some('\\') => match ref_at(&cs, k + 1) {
                            None => k += 1,
                            n if ref_newline(n) => {
                                k += 2;
                                if n == Some('\r') && ref_at(&cs, k) == Some('\n') {
                                    k += 1;
                                }
                            }
                            Some(_) => k = ref_escape(&cs, k + 1).1,
                        },
                        Some(_) => k += 1,
                    }
                }
            } else if c == ';' {
                k += 1;
                RefToken::Semicolon
            } else if let Some(closer) = match c {
                '(' => Some(')'),
                '[' => Some(']'),
                '{' => Some('}'),
                _ => None,
            } {
                k += 1;
                RefToken::Open(closer)
            } else if matches!(c, ')' | ']' | '}') {
                k += 1;
                RefToken::Close(c)
            } else if ref_valid_escape(&cs, k) || name_start(c) {
                // §4.3.4, an ident-like token.
                let mut ident = String::new();
                loop {
                    if ref_valid_escape(&cs, k) {
                        let (code_point, end) = ref_escape(&cs, k + 1);
                        ident.push(code_point);
                        k = end;
                    } else if let Some(n) = ref_at(&cs, k).filter(|&n| name(n)) {
                        ident.push(n);
                        k += 1;
                    } else {
                        break;
                    }
                }
                if ident.eq_ignore_ascii_case("url") && ref_at(&cs, k) == Some('(') {
                    k += 1;
                    while ref_whitespace(ref_at(&cs, k)) && ref_whitespace(ref_at(&cs, k + 1)) {
                        k += 1;
                    }
                    let quote = |x: Option<char>| matches!(x, Some('"' | '\''));
                    if quote(ref_at(&cs, k))
                        || (ref_whitespace(ref_at(&cs, k)) && quote(ref_at(&cs, k + 1)))
                    {
                        RefToken::Open(')')
                    } else {
                        while ref_whitespace(ref_at(&cs, k)) {
                            k += 1;
                        }
                        let (end, at_end) = ref_url(&cs, k);
                        k = end;
                        open_at_end |= at_end;
                        RefToken::Other
                    }
                } else if ref_at(&cs, k) == Some('(') {
                    k += 1;
                    RefToken::Open(')')
                } else {
                    RefToken::Other
                }
            } else {
                k += 1;
                RefToken::Other
            };
            tokens.push((at, token));
        }
        let mut declarations = Vec::new();
        let mut bad = Vec::new();
        let mut closers: Vec<char> = Vec::new();
        let mut from = 0;
        let mut this_bad = false;
        for (at, token) in tokens {
            match token {
                RefToken::Semicolon if closers.is_empty() => {
                    declarations.push(style.get(from..at).unwrap_or_default().to_owned());
                    bad.push(std::mem::take(&mut this_bad));
                    from = at + 1;
                }
                RefToken::Open(closer) => closers.push(closer),
                RefToken::Close(closer) => {
                    if closers.last() == Some(&closer) {
                        closers.pop();
                    }
                }
                RefToken::BadString => this_bad = true,
                _ => {}
            }
        }
        declarations.push(style.get(from..).unwrap_or_default().to_owned());
        bad.push(this_bad);
        (declarations, open_at_end || !closers.is_empty(), bad)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2_000))]
        /// #2459, #2463: the shared splitter agrees with an independent CSS
        /// tokeniser over quotes, escapes, newlines, comments, blocks, the
        /// letters of `url` and hex digits.
        #[test]
        fn the_splitter_matches_a_css_tokeniser(
            style in "[\"';:\\\\abulr()\\[\\]{}/* \n\r\x0c]{0,40}"
        ) {
            let got = hidden::split_declarations(&style).map(|s| {
                (s.all.iter().map(|d| (*d).to_owned()).collect::<Vec<_>>(), s.open, s.bad)
            });
            prop_assert_eq!(got, Some(reference_split(&style)));
        }
    }

    /// #2460: the scheme goes as `scheme_of` found it, whatever whitespace or
    /// control characters stand before the colon.
    #[test]
    fn a_cid_scheme_with_whitespace_maps_to_its_part() {
        for src in [
            "c&#9;id:foo",
            "c&#10;id:foo",
            "c&#13;id:foo",
            "&#9;cid:foo",
            " cid:foo",
            "cid&#9;:foo",
            "C&#9;ID:foo",
        ] {
            let out = run(&format!("<img src=\"{src}\">"), false);
            assert!(
                out.html.contains("src=\"mailcrane-cid://msg-1/foo\""),
                "{src}: {}",
                out.html
            );
        }
        // Every character `scheme_of` skips, through the id reader directly
        // (the HTML parser and ammonia's own URL check see some first).
        for src in [
            "c\tid:foo",
            "c\nid:foo",
            "c\rid:foo",
            "c\x0cid:foo",
            "c\x0bid:foo",
            "ci\u{1}d:foo",
            "ci\u{7f}d:foo",
            "\tcid:foo",
            " cid:foo",
            "cid\t:foo",
        ] {
            assert_eq!(scheme_of(src).as_deref(), Some("cid"), "{src:?}");
            assert_eq!(squash_cid(src), "foo", "{src:?}");
        }
    }

    /// #2460: ids as before, and nothing mapped where there is no id or no
    /// `cid` scheme.
    #[test]
    fn cid_ids_are_read_as_before() {
        for (src, id) in [
            ("cid:foo", "foo"),
            ("CID:foo", "foo"),
            ("cid:<foo@example.com>", "foo@example.com"),
            ("cid:foo%40example.com", "foo@example.com"),
            ("cid:fo\to", "foo"),
            ("cid:\u{e9}", "\u{e9}"),
            ("cid", ""),
            ("cid:", ""),
            ("cid:<>", ""),
        ] {
            assert_eq!(squash_cid(src), id, "{src:?}");
        }
        assert_eq!(scheme_of("c\u{3000}id:foo"), None);
        assert_eq!(scheme_of("c\u{a0}id:foo"), None);
        for src in [
            "c\u{3000}id:foo",
            "c\u{a0}id:foo",
            "cid",
            "cid:",
            "cid:&lt;&gt;",
        ] {
            let out = run(&format!("<img src=\"{src}\" alt=\"a\">"), false);
            assert!(!out.html.contains("src="), "{src:?}: {}", out.html);
        }
        let out = run("<img src=\"cid:fo&#9;o\">", false);
        assert!(
            out.html.contains("src=\"mailcrane-cid://msg-1/foo\""),
            "{}",
            out.html
        );
        let out = run("<img src=\"cid:&#233;\">", false);
        assert!(
            out.html.contains("src=\"mailcrane-cid://msg-1/"),
            "{}",
            out.html
        );
    }

    /// #2460: a long run of tabs before the scheme is one pass.
    #[test]
    fn a_long_run_of_tabs_before_cid_is_one_pass() {
        let src = format!("{}cid:foo", "\t".repeat(100_000));
        assert_eq!(squash_cid(&src), "foo");
        assert_eq!(after_scheme(&src), Some("foo"));
        // Through the whole call, under the work budget (100,000 entities
        // are over it and fall back to text, #1530).
        let src = format!("c{}id:foo", "&#9;".repeat(1_000));
        let out = run(&format!("<img src=\"{src}\">"), false);
        assert!(
            out.html.contains("src=\"mailcrane-cid://msg-1/foo\""),
            "{}",
            out.html
        );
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

    /// #1530: 1,000 levels followed by a million cheap tags is over the work
    /// budget, though under the depth limit, and falls back to the text
    /// `html_to_lines` gives, escaped, in a `<pre>`.
    #[test]
    fn many_tags_under_deep_nesting_fall_back_to_text() {
        let deep = "<div>".repeat(1000);
        for (label, html) in [
            ("</p>", format!("{deep}x{}", "</p>".repeat(1_000_000))),
            ("<li>", format!("{deep}x{}", "<li>".repeat(1_000_000))),
            (
                "<br>",
                format!(
                    "{}<span>x&lt;{}",
                    "<div>".repeat(999),
                    "<br>".repeat(1_000_000)
                ),
            ),
        ] {
            assert!(!nesting::too_deep(&html, MAX_NESTING), "{label}");
            let out = run(&html, true);
            let want = format!(
                "<pre>{}</pre>",
                escape(&crate::snippet::html_to_lines(&html))
            );
            assert!(out.html == want, "{label}");
            assert!(out.links.is_empty() && out.trackers.is_empty(), "{label}");
        }
    }

    /// #2170: text under a formatting element left open below 1,000 levels
    /// makes html5ever reconstruct at each character token, and each
    /// reconstruct walks the stack down to the `<b>`: 5,000,000 tokens of
    /// about 1,000 steps each. `x\r` took 3.5 s in a release build on a
    /// desktop before the scan charged it; `x\n` is as slow where the
    /// tokenizer has no SIMD fast path. It falls back to plain text now,
    /// and the fallback is stable.
    #[test]
    fn text_under_deep_open_formatting_falls_back_to_text() {
        let deep = "<div>".repeat(1000);
        for (label, html) in [
            ("<b> x\\n", format!("<b>{deep}{}", "x\n".repeat(2_500_000))),
            ("<b> x\\r", format!("<b>{deep}{}", "x\r".repeat(2_500_000))),
            ("<b> \\r", format!("<b>{deep}{}", "\r".repeat(5_000_000))),
            ("<b> x\\0", format!("<b>{deep}{}", "x\0".repeat(2_500_000))),
            ("<b> x<", format!("<b>{deep}{}", "x< ".repeat(1_600_000))),
            (
                "<font> x\\r",
                format!("<font>{deep}{}", "x\r".repeat(2_500_000)),
            ),
            ("<i> x\\r", format!("<i>{deep}{}", "x\r".repeat(2_500_000))),
            (
                "<nobr> x\\r",
                format!("<nobr>{deep}{}", "x\r".repeat(2_500_000)),
            ),
            // Fostered out of a table too: no marker stops the walk there.
            (
                "<b> fostered x\\r",
                format!("<b>{deep}<table>{}", "x\r".repeat(2_500_000)),
            ),
            // Whitespace is fostered too where the current node is an
            // element fostered out of the table, and where a stray `<`
            // makes the whole pending table text non-whitespace (#2202
            // review).
            (
                "<b> <table><div> \\r",
                format!("<b>{deep}<table><div>{}", "\r".repeat(5_000_000)),
            ),
            (
                "<b> <table> \\r <",
                format!("<b>{deep}<table>{}<", "\r".repeat(5_000_000)),
            ),
            // In a `<colgroup>`, html5ever pops it at the first
            // non-whitespace character and fosters the text (#2202 review).
            (
                "<b> <colgroup> x\\r",
                format!("<b>{deep}<table><colgroup>{}", "x\r".repeat(2_500_000)),
            ),
            // CDATA at an integration point: the tokenizer emits a token at
            // each NUL, read with the in-body rules (#2202 review).
            (
                "<foreignObject> CDATA x\\0",
                format!(
                    "<b>{deep}<svg><foreignObject><![CDATA[{}]]>",
                    "x\0".repeat(2_500_000)
                ),
            ),
            (
                "<mi> CDATA x\\0",
                format!("<b>{deep}<math><mi><![CDATA[{}]]>", "x\0".repeat(2_500_000)),
            ),
            // The same root cause at a void tag: each `<br>` reconstructs
            // too, and the per-tag walk already charges it.
            ("<b> <br>", format!("<b>{deep}{}", "<br>".repeat(1_000_000))),
            // A copy html5ever opened again under 1,000 levels: the `</div>`
            // pops the `<b>`, the first `<span>` opens it again (#2170
            // self-review).
            (
                "copy x\\r",
                format!(
                    "<div><b></div>{}{}",
                    "<span>".repeat(1000),
                    "x\r".repeat(2_500_000)
                ),
            ),
            // `<plaintext>` and an HTML integration point read the text with
            // the in-body rules too.
            (
                "<plaintext> x\\r",
                format!("<b>{deep}<plaintext>{}", "x\r".repeat(2_500_000)),
            ),
            (
                "<foreignObject> x\\r",
                format!("<b>{deep}<svg><foreignObject>{}", "x\r".repeat(2_500_000)),
            ),
        ] {
            assert!(!nesting::too_deep(&html, MAX_NESTING), "{label}");
            // The arithmetic of the issue, not the code under test: over
            // a million tokens, each walking 1,000 levels.
            assert!(nesting::walk_work(&html) > MAX_WALK_WORK, "{label}");
            let out = run(&html, true);
            assert!(out.html.starts_with("<pre>"), "{label}");
            assert!(!out.html.contains("<div"), "{label}");
            assert!(out.html == fallback(&html), "{label}");
            // html5ever drops the NULs of the fallback on a second pass.
            if !html.contains('\0') {
                assert_eq!(run(&out.html, true).html, out.html, "{label}");
            }
        }
    }

    /// #2170: the same text with no formatting element open, or with one
    /// closed again, isn't charged per token: html5ever's reconstruct stops
    /// at once at an empty list.
    #[test]
    fn text_with_no_formatting_open_is_not_charged_per_token() {
        let deep = "<div>".repeat(1000);
        let text = "x\r".repeat(1000);
        // What the text adds to the walk after `head` and the levels.
        let added = |head: &str| {
            nesting::walk_work(&format!("{head}{deep}{text}"))
                .saturating_sub(nesting::walk_work(&format!("{head}{deep}")))
        };
        assert_eq!(added(""), 0);
        assert_eq!(added("<b></b>"), 0);
        assert_eq!(added("<i>x</i>"), 0);
        // 1,000 `\r`s, 3,001 tokens at most, each charged 1,001 levels.
        assert_eq!(added("<b>"), 3001 * 1001);
        // A cell's marker stops html5ever's walk: a `<b>` outside the cell
        // costs nothing there, one inside it the levels above it.
        assert_eq!(added("<b><table><tr><td>"), 0);
        assert_eq!(added("<table><tr><td><b>"), 3001 * 1001);
        // Whitespace html5ever puts straight into a table walks nothing;
        // after a stray `<` it's fostered with the rest, and walks (#2202
        // self-review).
        let in_table = |text: &str| {
            nesting::walk_work(&format!("<b>{deep}<table>{text}<tr>"))
                .saturating_sub(nesting::walk_work(&format!("<b>{deep}<table><tr>")))
        };
        assert_eq!(in_table("\r\n  \r\n  "), 0);
        assert!(in_table("\r\n  \r\n  <") > 0);
        assert!(in_table("\r\n  <\r\n  ") > 0);
    }

    /// #2170: a normal message with a formatting element left open at depth
    /// 20 and 100 KB of text, in lines and with references, stays HTML.
    #[test]
    fn long_text_under_open_formatting_at_normal_depth_stays_html() {
        let line = "Lorem ipsum dolor sit amet, consectetur &amp; adipiscing elit.\r\n";
        let html = format!(
            "{}<font face=\"Arial\"><b>{}",
            "<div>".repeat(20),
            line.repeat(100_000 / line.len() + 1)
        );
        assert!(html.len() > 100_000);
        assert_unchanged("<font><b> 100 KB at depth 20", &html);
    }

    /// The plain-text fallback for `html`, built as the sanitiser builds it.
    fn fallback(html: &str) -> String {
        format!(
            "<pre>{}</pre>",
            escape(&crate::snippet::html_to_lines(html))
        )
    }

    /// No limits: what the sanitiser made of a message before the budgets.
    const UNLIMITED: Limits = Limits {
        budget: nesting::Budget {
            depth: usize::MAX,
            work: nesting::Work::UNLIMITED,
            attrs_per_tag: usize::MAX,
            escapes: u64::MAX,
        },
        output: usize::MAX,
        floor: usize::MAX,
        growth: usize::MAX,
    };

    fn run_unlimited(html: &str) -> SanitizedHtml {
        sanitize_within(
            &UnsanitisedHtml::new(html.to_owned()),
            &opts(true),
            &UNLIMITED,
        )
    }

    /// Sanitised as HTML, and just as without the budgets.
    fn assert_unchanged(label: &str, html: &str) {
        let out = run(html, true);
        assert!(!out.html.starts_with("<pre>"), "{label}");
        assert!(out.html == run_unlimited(html).html, "{label}");
    }

    /// #1533: one tag with 100,000 attributes (3.1 s in a release build
    /// before) is shown as plain text.
    #[test]
    fn a_tag_with_100k_attributes_falls_back() {
        let attrs: String = (0..100_000).map(|i| format!(" a{i}")).collect();
        let html = format!("<p{attrs}>x</p>");
        let out = run(&html, true);
        assert!(out.html == fallback(&html));
        assert!(out.links.is_empty());
    }

    /// #1533: a tag with [`MAX_ATTRS_PER_TAG`] attributes stays HTML; one
    /// more falls back.
    #[test]
    fn the_attribute_cap_is_the_boundary() {
        let tag = |n: usize| {
            let attrs: String = (0..n).map(|i| format!(" a{i}")).collect();
            format!("<p{attrs}>x</p>")
        };
        assert_eq!(run(&tag(MAX_ATTRS_PER_TAG), true).html, "<p>x</p>");
        let over = tag(MAX_ATTRS_PER_TAG + 1);
        assert!(run(&over, true).html == fallback(&over));
    }

    /// #1533: many tags with a few attributes each are linear work.
    #[test]
    fn many_tags_with_a_few_attributes_stay_html() {
        let html = "<p class=\"a\" id=\"b\" title=\"c\" dir=\"ltr\">x</p>".repeat(20_000);
        assert_unchanged("20,000 tags", &html);
    }

    /// #1534: a million references, or bare `&`s, in one text node or one
    /// attribute value (13 to 26 s in a release build before) are shown as
    /// plain text.
    #[test]
    fn a_million_references_in_one_run_fall_back() {
        let n = 1_000_000;
        for (label, html) in [
            ("&amp;", format!("<p>x{}</p>", "&amp;".repeat(n))),
            ("&nbsp;", format!("<p>x{}</p>", "&nbsp;".repeat(n))),
            ("&#38;", format!("<p>x{}</p>", "&#38;".repeat(n))),
            ("&", format!("<p>x{}</p>", "& ".repeat(n))),
            ("value", format!("<p title=\"{}\">x</p>", "&amp;".repeat(n))),
        ] {
            let out = run(&html, true);
            assert!(out.html == fallback(&html), "{label}");
        }
    }

    /// #1534: the same references in short text nodes are linear work, and
    /// a text of 100 KB with an `&` every 100 bytes is under the budget
    /// (#2160: 1 MB is over it now).
    #[test]
    fn references_in_short_runs_stay_html() {
        assert_unchanged("short runs", &"<p>a&amp;b&nbsp;c</p>".repeat(50_000));
        let line = format!("{}&amp;", "x".repeat(95));
        assert_unchanged("100 KB", &format!("<div>{}</div>", line.repeat(1_000)));
    }

    /// The escape work of one text node or value: its escape points times
    /// its length, counted here and not by the code under test.
    fn one_run_work(escapes: usize, bytes: usize) -> u64 {
        u64::try_from(escapes * bytes).unwrap_or(u64::MAX)
    }

    /// #2160: the fuzzer's input, 138,000 `&` in one text node (1.9e10,
    /// just under the old budget of 2e10, so 1 to 2.5 s a call on a phone),
    /// is shown as plain text. So are the same count of literal U+00A0 and
    /// one attribute value of 138,000 `&`.
    #[test]
    fn the_2160_fuzz_input_falls_back() {
        let n = 138_000;
        let prefix = "reference text ";
        let text = format!("<p>{prefix}{}</p>", "&".repeat(n));
        let work = one_run_work(n, prefix.len() + n);
        assert!(work > MAX_CHAR_REF_WORK);
        assert!(nesting::escape_work(&text) > MAX_CHAR_REF_WORK);
        for (label, html) in [
            ("text", text),
            ("U+00A0", format!("<p>{prefix}{}</p>", "\u{a0}".repeat(n))),
            ("value", format!("<p title=\"{}\">x</p>", "&".repeat(n))),
        ] {
            let out = run(&html, true);
            assert!(out.html == fallback(&html), "{label}");
            assert!(out.links.is_empty(), "{label}");
        }
    }

    /// #2160: 30,000 `&` in one text node (9e8) is under the budget and
    /// stays HTML, as without the budgets. The time bound is only a
    /// backstop for a hang: the input of 138,000 took more than 10 s in a
    /// debug build under the old budget, this one about 1 s at most.
    #[test]
    fn a_run_under_the_budget_stays_html() {
        let n = 30_000;
        let prefix = "reference text ";
        let html = format!("<p>{prefix}{}</p>", "&".repeat(n));
        let work = one_run_work(n, prefix.len() + n);
        assert!(work <= MAX_CHAR_REF_WORK);
        assert!(nesting::escape_work(&html) <= MAX_CHAR_REF_WORK);
        let start = std::time::Instant::now();
        let out = run(&html, true);
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        assert!(out.html.contains(&format!("{prefix}{}", "&amp;".repeat(n))));
        assert!(out.html == run_unlimited(&html).html);
        // The same 138,000 `&` as the fuzz input, split by a tag every
        // 1,000: each node costs 1e6, so it is linear work.
        let split = format!(
            "<p>{}</p>",
            format!("{}<b></b>", "&".repeat(1000)).repeat(138)
        );
        assert_unchanged("split", &split);
    }

    /// #1538 review: one `<b>` with a 1 MB `title`, opened again in each of
    /// 20,000 paragraphs, is 20 GB of copies. Its attribute bytes are
    /// charged for each copy, so it is shown as plain text.
    #[test]
    fn a_reopened_element_with_a_long_attribute_falls_back() {
        let html = format!(
            "<p><b title=\"{}\">x</p>{}",
            "a".repeat(1 << 20),
            "<p>x</p>".repeat(20_000)
        );
        assert!(run(&html, true).html == fallback(&html));
    }

    /// #1538 review: references fostered in front of one table, with an
    /// empty table nested in a cell between each run of them: html5ever
    /// joins them all in one text node of a million `&`s.
    #[test]
    fn fostered_references_around_nested_tables_fall_back() {
        let part = format!("{}<tr><td><table></table></td></tr>", "&amp;".repeat(1000));
        let html = format!("<table>{}</table>", part.repeat(1000));
        assert!(run(&html, true).html == fallback(&html));
    }

    /// #1538 review: ammonia's output may grow past 8 times the input for
    /// harmless mail over the floor: bare links get `rel`, and an unclosed
    /// `<font>` and `<b>` are opened again in each short paragraph. A run
    /// of bare `<a>`s grows 11 times.
    #[test]
    fn mail_that_grows_a_little_stays_html() {
        for (label, html) in [
            ("links", "<a>x</a> ".repeat(100_000)),
            ("bare links", "<a>".repeat(50_000)),
            (
                "font",
                format!(
                    "<p><font face=\"Arial\" color=\"red\" size=\"2\"><b>x</p>{}",
                    "<p>x</p>".repeat(30_000)
                ),
            ),
        ] {
            let out = run(&html, true);
            assert!(out.html != fallback(&html), "{label}");
            assert!(out.html.len() > SANITIZED_FLOOR, "{label}");
        }
    }

    /// #1531: 500 different `<b>`s, then 20,000 paragraphs: html5ever opens
    /// all 500 again in each (70 MB of output and 11 s in a release build
    /// before). Shown as plain text.
    #[test]
    fn reopened_formatting_elements_fall_back() {
        let bs: String = (0..500).map(|i| format!("<b x={i}>")).collect();
        let html = format!("<p>{bs}</p>{}", "<p>x</p>".repeat(20_000));
        assert!(run(&html, true).html == fallback(&html));
    }

    /// #1531: a few unclosed formatting tags before many paragraphs, as in
    /// real mail, stay HTML.
    #[test]
    fn a_few_unclosed_formatting_tags_stay_html() {
        let html = format!(
            "<p><font face=\"Arial\" color=\"#333\"><b><i>Hello</p>{}",
            "<p>x</p>".repeat(5_000)
        );
        assert_unchanged("5,000 paragraphs", &html);
    }

    /// #1531: past the output cap, the passes after ammonia don't run: the
    /// message is shown as plain text.
    #[test]
    fn output_over_the_cap_falls_back() {
        let html = "<p>hello <a href=\"https://example.org/\">world</a></p>";
        let message = UnsanitisedHtml::new(html.to_owned());
        let small = Limits {
            output: 20,
            ..UNLIMITED
        };
        let out = sanitize_within(&message, &opts(true), &small);
        assert!(out.html == fallback(html));
        assert!(out.links.is_empty());
        let roomy = Limits {
            output: 1000,
            ..UNLIMITED
        };
        let out = sanitize_within(&message, &opts(true), &roomy);
        assert!(out.html.starts_with("<p>"));
        assert_eq!(out.links.len(), 1);
    }

    /// #1531 self-review: past the floor, output more times larger than
    /// the input than the growth allows falls back too, under the cap.
    #[test]
    fn output_grown_past_the_limit_falls_back() {
        // A bare `&` comes out as `&amp;`: 5 times.
        let html = "&".repeat(1000);
        let message = UnsanitisedHtml::new(html.clone());
        let grows = |growth| Limits {
            floor: 0,
            growth,
            ..UNLIMITED
        };
        let out = sanitize_within(&message, &opts(true), &grows(4));
        assert!(out.html == fallback(&html));
        let out = sanitize_within(&message, &opts(true), &grows(5));
        assert_eq!(out.html, "&amp;".repeat(1000));
        // Under the floor, any growth is allowed.
        let floored = Limits {
            floor: 5000,
            growth: 1,
            ..UNLIMITED
        };
        let out = sanitize_within(&message, &opts(true), &floored);
        assert_eq!(out.html, "&amp;".repeat(1000));
    }

    /// #1531, #1533, #1534: every fixture, and the layout fixtures repeated
    /// to 1 MB, sanitise as HTML with the same output as without the
    /// budgets.
    #[test]
    fn the_fixtures_sanitise_as_before() {
        let root = format!("{}/../../../tests/fixtures", env!("CARGO_MANIFEST_DIR"));
        let mut bodies = Vec::new();
        for dir in ["html", "html/trackers", "mime"] {
            let Ok(entries) = std::fs::read_dir(format!("{root}/{dir}")) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let name = path.display().to_string();
                let Ok(bytes) = std::fs::read(&path) else {
                    continue;
                };
                let html = if name.ends_with(".eml") {
                    crate::parse_message(&bytes)
                        .ok()
                        .and_then(|m| m.text_html)
                        .map(UnsanitisedHtml::into_unsanitised_string)
                } else if name.ends_with(".html") {
                    String::from_utf8(bytes).ok()
                } else {
                    None
                };
                if let Some(html) = html {
                    bodies.push((name, html));
                }
            }
        }
        assert!(bodies.len() > 50, "only {} fixtures", bodies.len());
        let layout: String = bodies
            .iter()
            .filter(|(name, _)| name.contains("layout-"))
            .map(|(_, html)| html.as_str())
            .collect();
        let big = layout.repeat((1 << 20) / layout.len().max(1) + 1);
        bodies.push(("layout fixtures to 1 MB".to_owned(), big));
        for (name, html) in &bodies {
            // Costly or deep on purpose: covered by their own tests.
            if name.contains("costly-") || nesting::too_deep(html, MAX_NESTING) {
                continue;
            }
            assert_unchanged(name, html);
        }
    }

    /// #1530: the same nesting with a few thousand tags stays under the
    /// budget and is sanitised as HTML, as before.
    #[test]
    fn a_few_thousand_tags_under_deep_nesting_stay_html() {
        let html = format!(
            "{}<a href=\"https://example.org/\">x</a>{}",
            "<div>".repeat(1000),
            "</p>".repeat(3_000)
        );
        let out = run(&html, false);
        assert!(!out.html.starts_with("<pre>"));
        assert!(out.html.contains("<div><div>"));
        assert_eq!(out.links.len(), 1);
        // A flat run of `<br>`s stays HTML too.
        let out = run(&format!("<p>x{}y</p>", "<br>".repeat(200_000)), false);
        assert!(out.html.starts_with("<p>x<br>"));
    }

    /// #1267: the tracker check reads a long image style in linear time.
    #[test]
    fn a_long_image_style_checks_in_linear_time() {
        let style = "color:red;".repeat(20_000);
        let start = std::time::Instant::now();
        assert!(tracker_hit(
            &[("src", "cid:a"), ("style", &style)],
            ancestors::Context::ROOT
        )
        .is_none());
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        // A held-open size still counts once, wherever the `min-` is.
        let style = format!("width:1px;{}min-width:200px", "color:red;".repeat(20_000));
        assert!(tracker_hit(
            &[("src", "https://t.example/p"), ("style", &style)],
            ancestors::Context::ROOT
        )
        .is_none());
        let style = format!("{}width:1px", "color:red;".repeat(20_000));
        assert!(tracker_hit(
            &[("src", "https://t.example/p"), ("style", &style)],
            ancestors::Context::ROOT
        )
        .is_some());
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
    /// nor `</div>` past an `<object>` or a table cell; formatting elements an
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
            "<div><table><td></div>",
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
            // #2265: links nested in tables and captions, closed or not.
            nested in prop::collection::vec(
                prop_oneof![
                    Just("<table><tr><td><a href=\"https://example.net/\">"),
                    Just("<table><caption><a href=\"https://example.net/\">"),
                    Just("<table><tr><td><a>"),
                    Just("</a></td></tr></table>"),
                    Just("</a></caption></table>"),
                    Just("</a>"),
                    Just("t"),
                ],
                0..12,
            ),
        ) {
            let mut html = String::from("<a href=\"https://example.org/\">");
            for (i, style) in styles.iter().enumerate() {
                let tag = ["span", "div", "font", "td", "b"].get(i % 5).copied().unwrap_or("span");
                html.push_str(&format!("<{tag} style=\"{}\">", escape(style)));
            }
            html.push_str(&nested.concat());
            html.push_str(&escape(&text));
            html.push_str("</a>");
            let out = run(&html, false);
            for link in &out.links {
                let text = link.text.strip_suffix(LINK_TEXT_CUT).unwrap_or(&link.text);
                prop_assert!(!text.contains(LINK_TEXT_CUT));
                let parts: Vec<&str> = text.split(LINK_TEXT_PARTS).collect();
                prop_assert!(parts.len() <= 2);
                for part in parts {
                    prop_assert!(part.chars().count() <= MAX_LINK_TEXT_CHARS);
                    prop_assert!(!part.chars().any(invisible_in_link_text));
                }
            }
        }
    }

    /// #2162: one sanitiser call within `limits`, with a 10 s backstop
    /// against a hang (a debug build; the times are measured in release in
    /// the PR).
    fn run_timed_within(label: &str, html: &str, limits: &Limits) -> SanitizedHtml {
        let start = std::time::Instant::now();
        let out = sanitize_within(&UnsanitisedHtml::new(html.to_owned()), &opts(true), limits);
        let took = start.elapsed();
        assert!(
            took < std::time::Duration::from_secs(10),
            "{label}: {took:?}"
        );
        out
    }

    /// [`run_timed_within`] the real limits.
    fn run_timed(label: &str, html: &str) -> SanitizedHtml {
        run_timed_within(label, html, &LIMITS)
    }

    /// The real limits, with `work` for the work caps: a small cap keeps
    /// the cap and cap+1 inputs quick in a debug build (#2162).
    fn limits_with(work: nesting::Work) -> Limits {
        Limits {
            budget: nesting::Budget {
                work,
                ..LIMITS.budget
            },
            ..LIMITS
        }
    }

    /// #2162: `html` stays HTML within `limits`, as the sanitiser without
    /// budgets makes it.
    fn stays_html_within(label: &str, html: &str, limits: &Limits) {
        let out = run_timed_within(label, html, limits);
        assert!(!out.html.starts_with("<pre>"), "{label}");
        assert!(out.html == run_unlimited(html).html, "{label}");
    }

    /// #2162: `html` is shown as plain text within `limits`, with no links.
    fn falls_back_within(label: &str, html: &str, limits: &Limits) {
        let out = run_timed_within(label, html, limits);
        assert!(out.html == fallback(html), "{label}");
        assert!(out.links.is_empty(), "{label}");
    }

    /// [`stays_html_within`] the real limits.
    fn stays_html(label: &str, html: &str) {
        stays_html_within(label, html, &LIMITS);
    }

    /// [`falls_back_within`] the real limits.
    fn falls_back(label: &str, html: &str) {
        falls_back_within(label, html, &LIMITS);
    }

    /// The walk of `levels` `<div>`s: each at the depth of those before it.
    fn walk_of_divs(levels: usize) -> usize {
        levels * levels.saturating_sub(1) / 2
    }

    /// #2162: 1,000 levels, then as many of a tag html5ever walks the stack
    /// for as [`MAX_WALK_WORK`] allows, stays HTML; one more falls back.
    /// The walk is worked out from the shape: the `<div>`s at 0 to 999
    /// (1 to 1,000 under a `<form>`, itself at 0), then the first tag at
    /// the depth there and each after it at the depth the one before
    /// leaves (`<li>` and `<table>` stay open until the next). `<input>`
    /// looks for a `select` in scope, and an `<img>` with html5ever's form
    /// pointer set for a `template` (#2162 review).
    #[test]
    fn the_walk_cap_is_the_boundary() {
        let levels = 1000;
        for (head, tag, deeper) in [
            ("", "</p>", 0),
            ("", "<li>", 1),
            ("", "<table>", 1),
            ("", "<hr>", 0),
            ("", "<input>", 0),
            ("<form>", "<img>", 0),
            ("<form>", "<input>", 0),
        ] {
            let below = usize::from(!head.is_empty());
            let divs = walk_of_divs(levels + below);
            let first = levels + below;
            let each = first + deeper;
            let walk = |n: usize| divs + first + each * (n - 1);
            let n = (MAX_WALK_WORK - divs - first) / each + 1;
            assert!(walk(n) <= MAX_WALK_WORK && walk(n + 1) > MAX_WALK_WORK);
            let html = |n: usize| format!("{head}{}{}", "<div>".repeat(levels), tag.repeat(n));
            assert_eq!(nesting::walk_work(&html(n)), walk(n), "{head}{tag}");
            stays_html(tag, &html(n));
            falls_back(tag, &html(n + 1));
        }
    }

    /// #2162: a `<br>` or a `</b>` makes html5ever walk nothing at 1,000
    /// levels (no formatting element open), so it adds no walk, and only
    /// [`MAX_NESTING_TAGS`] bounds it: the `<div>`s and the tags up to the
    /// cap stay HTML, one more falls back. At the real cap the scan alone
    /// decides it; the whole sanitiser runs at a cap of 5,000, which a
    /// debug build does quickly. The real cap through the whole sanitiser
    /// is [`cap_sized_inputs_in_release`].
    #[test]
    fn the_tag_cap_is_the_boundary() {
        let levels = 1000;
        let small = 5_000;
        let small_limits = limits_with(nesting::Work {
            tags: small,
            ..LIMITS.budget.work
        });
        for tag in ["<br>", "</b>"] {
            let html = |n: usize| format!("{}{}", "<div>".repeat(levels), tag.repeat(n));
            let n = MAX_NESTING_TAGS - levels;
            let at_cap = nesting::work_classes(&html(n));
            assert_eq!(at_cap.tags, MAX_NESTING_TAGS, "{tag}");
            assert_eq!(at_cap.walk, walk_of_divs(levels), "{tag}");
            assert!(!nesting::over_budget(&html(n), &LIMITS.budget), "{tag}");
            assert!(nesting::over_budget(&html(n + 1), &LIMITS.budget), "{tag}");
            stays_html_within(tag, &html(small - levels), &small_limits);
            falls_back_within(tag, &html(small - levels + 1), &small_limits);
        }
    }

    /// #2162: the inputs at the real caps, through the whole sanitiser:
    /// [`MAX_NESTING_TAGS`] of `<br>` and `</b>` under 1,000 levels, and the
    /// large real mail of [`large_real_mail_stays_html`]. Too slow for a
    /// debug build on CI, so run by hand in release: `cargo test -p
    /// mailcrane-mime --release --lib cap_sized_inputs_in_release --
    /// --ignored`.
    #[test]
    #[ignore = "release only: cap-sized inputs"]
    fn cap_sized_inputs_in_release() {
        let levels = 1000;
        for tag in ["<br>", "</b>"] {
            let n = MAX_NESTING_TAGS - levels;
            let html = |n: usize| format!("{}{}", "<div>".repeat(levels), tag.repeat(n));
            stays_html(tag, &html(n));
            falls_back(tag, &html(n + 1));
        }
        stays_html("30,000 paragraphs", &paragraphs_at_twenty(30_000));
        stays_html("20 attributes", &twenty_attributes(30_000));
    }

    /// #2162: tags of [`MAX_ATTRS_PER_TAG`] attributes, as many as
    /// [`MAX_ATTR_PAIR_WORK`] allows, stay HTML; one more falls back. Each
    /// is `n(n-1)/2` pairs, a step for 8.
    #[test]
    fn the_attribute_pair_cap_is_the_boundary() {
        let attrs: String = (0..MAX_ATTRS_PER_TAG).map(|i| format!(" a{i}")).collect();
        let per_tag = MAX_ATTRS_PER_TAG * (MAX_ATTRS_PER_TAG - 1) / 2 / 8;
        let n = MAX_ATTR_PAIR_WORK / per_tag;
        let html = |n: usize| format!("<p{attrs}>x</p>").repeat(n);
        assert_eq!(nesting::attr_pair_work(&html(n)), n * per_tag);
        stays_html("at the cap", &html(n));
        falls_back("one tag more", &html(n + 1));
    }

    /// #2162: the link pass looks over its whole frame stack for each text
    /// in an open `<a>`, so such a text is charged as a walker: under a
    /// link, 1,000 levels at 1 to 1,000, then each `<span>t</span>` at
    /// 1,001 (`<span>`), 1,002 (the text) and 1,002 (`</span>`). The `<a>`
    /// is a formatting element too, so html5ever's reconstruct walks down
    /// to it at the text: 1,002 more (#2170).
    #[test]
    fn text_in_an_open_link_is_charged_to_the_walk() {
        let levels = 1000;
        let divs = walk_of_divs(levels + 1);
        let each = (levels + 1) + 3 * (levels + 2);
        let n = (MAX_WALK_WORK - divs) / each;
        let html = |n: usize| {
            format!(
                "<a href=\"https://example.org/\">{}{}",
                "<div>".repeat(levels),
                "<span>t</span>".repeat(n)
            )
        };
        assert_eq!(nesting::walk_work(&html(n)), divs + each * n);
        assert!(divs + each * (n + 1) > MAX_WALK_WORK);
        let out = run_timed("at the cap", &html(n));
        assert!(!out.links.is_empty());
        stays_html("at the cap", &html(n));
        falls_back("one more", &html(n + 1));
    }

    /// #2265: 10,000 links nested in tables. Through the sanitiser it
    /// stays within the time limit and the list within [`MAX_LINKS`]; the
    /// collector on its own collects the first [`MAX_LINKS`], pairs every
    /// `</a>` (the text after each table goes to its own link) and charges
    /// nothing inside the deeper, uncollected links to a collected one.
    #[test]
    fn ten_thousand_nested_links_stay_bounded() {
        let depth = 10_000;
        let open = "<a href=\"https://example.org/\"><table><tr><td>";
        let close = "</td></tr></table>t</a>";
        let html = format!("{}inner{}", open.repeat(depth), close.repeat(depth));
        let out = run_timed("10,000 nested links", &html);
        assert!(out.links.len() <= MAX_LINKS);

        let start = std::time::Instant::now();
        let links = collect_links(&html);
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        assert_eq!(links.len(), MAX_LINKS);
        assert!(links.iter().all(|l| l.text == "t"));
    }

    /// #2265 review: past [`MAX_LINKS`], a link inside an open one isn't
    /// collected, and its text isn't charged to the open one (a tap on it
    /// opens its own href); an `<a>` without `href` still passes its text on.
    #[test]
    fn text_of_a_link_past_the_cap_is_not_charged_to_its_parent() {
        let decoys = "<a href=\"https://example.net/d\">d</a>".repeat(MAX_LINKS - 1);
        let html = format!(
            "<a href=\"https://example.net/x\">Shop<table><tr><td>{decoys}\
             <a href=\"https://example.org/\">https://example.com/<table><tr><td>\
             <a>inner</a></td></tr></table></a><a>more</a></td></tr></table>now</a>"
        );
        let links = collect_links(&html);
        assert_eq!(links.len(), MAX_LINKS);
        assert_eq!(
            links.first().map(|l| l.text.as_str()),
            Some("Shop more now")
        );
    }

    /// #2265 review: the collector reads the sanitised HTML as the parser
    /// does. An `<a>` with no formatting marker between it and the open one
    /// closes it; inside a `<td>`, `<th>`, `<caption>` or `<marquee>` it
    /// nests, and an `</a>` there doesn't close the outer link.
    #[test]
    fn a_nested_link_closes_the_open_one_unless_a_marker_is_between() {
        let pairs = |html: &str| -> Vec<(String, String)> {
            collect_links(html)
                .into_iter()
                .map(|l| (l.href, l.text))
                .collect()
        };
        let x = "https://example.net/x".to_owned();
        let y = "https://example.net/y".to_owned();
        assert_eq!(
            pairs("<a href=\"https://example.net/x\">A<div><a href=\"https://example.net/y\">B</a>https://example.com/</div></a>"),
            vec![(x.clone(), "A".to_owned()), (y.clone(), "B".to_owned())]
        );
        for marker in ["td", "th", "caption", "marquee", "TD"] {
            assert_eq!(
                pairs(&format!(
                    "<a href=\"https://example.net/x\">A <{marker}><a href=\"https://example.net/y\">B</a></a> C </{marker}> D</a>"
                )),
                vec![(x.clone(), "A C D".to_owned()), (y.clone(), "B".to_owned())],
                "{marker}"
            );
        }
        // The marker's end closes a link left open inside it.
        assert_eq!(
            pairs("<a href=\"https://example.net/x\">A <td><a href=\"https://example.net/y\">B</td> C</a>"),
            vec![(x, "A C".to_owned()), (y, "B".to_owned())]
        );
    }

    /// #2162: `<selectedcontent>` nests, and ammonia walks every ancestor
    /// of each one (`is_within`), but the depth limit bounds them before
    /// the walk cap: 23 after 1,000 levels stay HTML (3 ms in a release
    /// build), 24 are too deep.
    #[test]
    fn selectedcontent_is_bounded_by_the_depth() {
        let html = |n: usize| format!("{}{}", "<div>".repeat(1000), "<selectedcontent>".repeat(n));
        assert!(nesting::walk_work(&html(24)) < MAX_WALK_WORK);
        stays_html("23", &html(23));
        falls_back("24", &html(24));
    }

    /// #2162: real mail is shallow: the walkers at 10 levels, many of them,
    /// stay HTML.
    #[test]
    fn walkers_at_ten_levels_stay_html() {
        for tag in ["</p>", "<li>", "<table>", "<hr>", "<br>", "</b>"] {
            stays_html(
                tag,
                &format!("{}x{}", "<div>".repeat(10), tag.repeat(5_000)),
            );
        }
    }

    /// `n` paragraphs at depth 20.
    fn paragraphs_at_twenty(n: usize) -> String {
        format!("{}{}", "<div>".repeat(20), "<p>x</p>".repeat(n))
    }

    /// `n` paragraphs of 20 attributes each.
    fn twenty_attributes(n: usize) -> String {
        let attrs: String = (0..20).map(|i| format!(" a{i}=\"v\"")).collect();
        format!("<p{attrs}>x</p>").repeat(n)
    }

    /// #2162: real mail's top: 30,000 paragraphs at depth 20, and a page of
    /// 30,000 tags of 20 attributes each, are within every budget; 3,000 of
    /// each stay HTML through the whole sanitiser here, 30,000 in
    /// [`cap_sized_inputs_in_release`].
    #[test]
    fn large_real_mail_stays_html() {
        for (label, html) in [
            ("30,000 paragraphs", paragraphs_at_twenty(30_000)),
            ("20 attributes", twenty_attributes(30_000)),
        ] {
            assert!(!nesting::over_budget(&html, &LIMITS.budget), "{label}");
        }
        stays_html("3,000 paragraphs", &paragraphs_at_twenty(3_000));
        stays_html("20 attributes", &twenty_attributes(3_000));
    }

    /// #2166: a flat table of 70,000 rows (3 MB, 560,000 tags) is under the
    /// tag cap, so it stays HTML (the scan decides it; the whole sanitiser at
    /// that size is [`flat_table_in_release`]); the same with `colspan` and
    /// `style` on each cell is under the attribute-pair class too. A table of
    /// rows past the cap, and one of 300,000 `<table>`s at two units each, fall back.
    #[test]
    fn a_large_flat_table_is_under_the_cap() {
        let row = "<tr><td>cell one</td><td>cell two</td></tr>";
        let table = |rows: usize| format!("<table>{}</table>", row.repeat(rows));
        let work = nesting::work_classes(&table(70_000));
        assert_eq!(work.tags, 2 + 70_000 * 6 + 1, "one `<table>` is two units");
        assert!(!nesting::over_budget(&table(70_000), &LIMITS.budget));
        let styled = "<tr><td colspan=2 style=\"color:red\">a</td><td style=\"x:y\">b</td></tr>";
        let html = format!("<table>{}</table>", styled.repeat(70_000));
        assert!(!nesting::over_budget(&html, &LIMITS.budget));
        // 600,000 units: 99,999 rows are 599,994 + 3, 100,000 are over.
        assert!(!nesting::over_budget(&table(99_999), &LIMITS.budget));
        assert!(nesting::over_budget(&table(100_000), &LIMITS.budget));
        // The `<table>` start tags cost two: 300,000 are at the cap.
        assert!(!nesting::over_budget(
            &"<table>".repeat(300_000),
            &LIMITS.budget
        ));
        assert!(nesting::over_budget(
            &"<table>".repeat(300_001),
            &LIMITS.budget
        ));
    }

    /// #2166: the tag cap's boundary with the charge by weight, through the
    /// whole sanitiser at a small cap: `<br>` is one unit, a `<table>` start
    /// tag two, a tag in an open link two; n stays HTML, n + 1 falls back.
    #[test]
    fn the_tag_charge_by_weight_is_the_boundary() {
        let small = 2_000;
        let limits = limits_with(nesting::Work {
            tags: small,
            ..LIMITS.budget.work
        });
        let cases: [(&str, String, String, usize); 4] = [
            ("<br>", String::new(), "<br>".into(), 1),
            ("<table>", String::new(), "<table>".into(), 2),
            (
                "tags in an open link",
                "<a href=\"https://example.org/\">".into(),
                "<span>t</span>".into(),
                4,
            ),
            // html5ever opens the link again at the first `<br>`: the model's
            // `at` has lost it, but it is pending, so each is charged two.
            (
                "<br> in a link opened again",
                "<p><a href=\"https://example.org/\"></p>".into(),
                "<br>".into(),
                2,
            ),
        ];
        for (label, head, tag, units) in cases {
            let head_units = nesting::work_classes(&head).tags;
            let n = (small - head_units) / units;
            let html = |n: usize| format!("{head}{}", tag.repeat(n));
            stays_html_within(label, &html(n), &limits);
            falls_back_within(label, &html(n + 1), &limits);
        }
    }

    /// #2166: a table of 70,000 rows through the whole sanitiser, and the
    /// shapes at the real cap, in release: `cargo test -p mailcrane-mime
    /// --release --lib flat_table_in_release -- --ignored`.
    #[test]
    #[ignore = "release only: cap-sized inputs"]
    fn flat_table_in_release() {
        let row = "<tr><td>cell one</td><td>cell two</td></tr>";
        stays_html(
            "70,000 rows",
            &format!("<table>{}</table>", row.repeat(70_000)),
        );
        falls_back(
            "100,000 rows",
            &format!("<table>{}</table>", row.repeat(100_000)),
        );
        falls_back("300,001 tables", &"<table>".repeat(300_001));
    }

    /// #2162: the link pass's `Visibility::close` looks for the closer's
    /// element from the top of its stack (`rposition`), which costs a
    /// walk only when the closer isn't the top. ammonia's output is a
    /// serialised tree, so every closer closes the element on top, however
    /// misnested the input: checked here on misnested shapes.
    #[test]
    fn closers_in_the_output_close_the_top() {
        for html in [
            "<b><i>x</b>y</i>",
            "<a href=\"https://example.org/\"><div>x</a>y</div>",
            "<p><font><b>x</p><p>y</p>",
            "<table><tr><td><b>x</table>y",
            "<ul><li><p>x<li>y</ul></p>",
            "<span><div><span>x</div></span></span>",
            "</p></b><DIV><P>x</div>",
        ] {
            let out = run(html, true).html;
            let mut stack: Vec<String> = Vec::new();
            let mut pos = 0;
            while let Some(rel) = out.get(pos..).and_then(|rest| rest.find('<')) {
                let lt = pos + rel;
                if let Some(tag) = parse_tag(&out, lt) {
                    let name = tag.name.to_ascii_lowercase();
                    let void = ["area", "br", "col", "hr", "img", "wbr"];
                    if !void.contains(&name.as_str()) {
                        stack.push(name);
                    }
                    pos = tag.end;
                    continue;
                }
                let rest = out.get(lt..).unwrap_or_default();
                if let Some(after) = rest.strip_prefix("</") {
                    let name: String = after
                        .chars()
                        .take_while(char::is_ascii_alphanumeric)
                        .collect();
                    assert_eq!(stack.pop(), Some(name), "{html}: {out}");
                }
                pos = lt + 1;
            }
            assert!(stack.is_empty(), "{html}: {out}");
        }
    }

    /// #2166: `sanitize_html`'s wall time (best of 3) for the shapes of the issue
    /// at the current caps, and a flat table of 70,000 rows. Run by hand in a
    /// release build: `cargo test -p mailcrane-mime --release -- --ignored
    /// profile_2166 --nocapture`.
    #[test]
    #[ignore = "timing table for #2166, run by hand in a release build"]
    fn profile_2166() {
        use std::time::Instant;
        let row = "<tr><td>cell one</td><td>cell two</td></tr>";
        let shapes: Vec<(&str, String)> = vec![
            ("<br> x590000", "<br>".repeat(590_000)),
            ("</b> x590000", "</b>".repeat(590_000)),
            ("<table> x295000", "<table>".repeat(295_000)),
            (
                "<br> in open <a> x295000",
                format!(
                    "<a href=\"https://example.org/\">{}",
                    "<br>".repeat(295_000)
                ),
            ),
            (
                "<span>t</span> in open <a> x147000",
                format!(
                    "<a href=\"https://example.org/\">{}",
                    "<span>t</span>".repeat(147_000)
                ),
            ),
            (
                "<table> in open <a> x195000",
                format!(
                    "<a href=\"https://example.org/\">{}",
                    "<table>".repeat(195_000)
                ),
            ),
            (
                "<p>x</p> x290000 after <font>",
                format!("<font>{}", "<p>x</p>".repeat(290_000)),
            ),
            (
                "flat table 70000 rows",
                format!("<table>{}</table>", row.repeat(70_000)),
            ),
            (
                "flat table 35000 rows",
                format!("<table>{}</table>", row.repeat(35_000)),
            ),
            (
                "flat table 10000 rows",
                format!("<table>{}</table>", row.repeat(10_000)),
            ),
            ("<br> x80000", "<br>".repeat(80_000)),
        ];
        println!("| shape | bytes | ms | plain text |");
        println!("|---|---|---|---|");
        for (label, html) in &shapes {
            let u = UnsanitisedHtml::new(html.clone());
            let mut out = None;
            let ms = (0..3)
                .map(|_| {
                    let t = Instant::now();
                    out = Some(sanitize_html(&u, &opts(true)));
                    t.elapsed().as_secs_f64() * 1000.0
                })
                .fold(f64::MAX, f64::min);
            let fell = out.is_some_and(|o| o.html.starts_with("<pre>"));
            println!("| {label} | {} | {ms:.0} | {fell} |", html.len());
        }
    }

    /// #2162 step 0: times each stage of one call for the shapes of the
    /// issue, at 0, 100, 500 and 1,000 levels, each with the most tags the
    /// budgets let through (at most 1,000,000). Run by hand, in a release
    /// build: `cargo test -p mailcrane-mime --release -- --ignored
    /// profile_2162 --nocapture`. Ammonia's time is the whole call with no
    /// budget, less the passes after it, each timed on the output.
    #[test]
    #[ignore = "timing table for #2162, run by hand in a release build"]
    fn profile_2162() {
        use std::time::{Duration, Instant};
        fn best(mut f: impl FnMut()) -> Duration {
            (0..3)
                .map(|_| {
                    let start = Instant::now();
                    f();
                    start.elapsed()
                })
                .min()
                .unwrap_or_default()
        }
        let attrs: String = (0..MAX_ATTRS_PER_TAG).map(|i| format!(" a{i}")).collect();
        let attr_tag = format!("<p{attrs}>x</p>");
        let shapes: Vec<(&str, String, String, usize)> = vec![
            ("</p>", String::new(), "</p>".into(), 1_000_000),
            ("<li>", String::new(), "<li>".into(), 1_000_000),
            ("<table>", String::new(), "<table>".into(), 1_000_000),
            ("<hr>", String::new(), "<hr>".into(), 1_000_000),
            ("<br>", String::new(), "<br>".into(), 1_000_000),
            ("</b>", String::new(), "</b>".into(), 1_000_000),
            ("</div>", String::new(), "</div>".into(), 1_000_000),
            ("<dd>", String::new(), "<dd>".into(), 1_000_000),
            (
                "<selectedcontent>",
                String::new(),
                "<selectedcontent>".into(),
                1_000_000,
            ),
            (
                "open link",
                "<a href=\"https://example.org/\">".into(),
                "<span>t</span>".into(),
                1_000_000,
            ),
            ("2,000 attrs", String::new(), attr_tag, 2_000),
            ("<input>", String::new(), "<input>".into(), 1_000_000),
            ("<form> <img>", "<form>".into(), "<img>".into(), 1_000_000),
            ("<img>", String::new(), "<img>".into(), 1_000_000),
            (
                "<span></span>",
                String::new(),
                "<span></span>".into(),
                1_000_000,
            ),
            ("levels only", String::new(), String::new(), 0),
            (
                "copies (100 <b x=N>)",
                format!(
                    "<p>{}</p>",
                    (0..100).map(|i| format!("<b x={i}>")).collect::<String>()
                ),
                "<p>x</p>".into(),
                1_000_000,
            ),
            (
                "copies (font)",
                "<p><font face=\"Arial\" color=\"red\" size=\"2\"><b>x</p>".into(),
                "<p>x</p>".into(),
                1_000_000,
            ),
        ];
        println!("| shape | levels | tags | over_budget | ammonia | drop_hidden | process_images | collect_links | sanitize_html | walk | copies | pairs | tag count |");
        println!("|---|---|---|---|---|---|---|---|---|---|---|---|---|");
        for (label, head, tag, most) in &shapes {
            let all = [0, 100, 500, 1000];
            let levels_list: &[usize] = if label.starts_with("copies") {
                &all[..1]
            } else {
                &all
            };
            for &levels in levels_list {
                let make = |n: usize| format!("{head}{}x{}", "<div>".repeat(levels), tag.repeat(n));
                let over = |n: usize| nesting::over_budget(&make(n), &LIMITS.budget);
                let (mut lo, mut hi) = (0, *most);
                if !over(hi) {
                    lo = hi;
                }
                while lo < hi {
                    let mid = lo + (hi - lo).div_ceil(2);
                    if over(mid) {
                        hi = mid - 1;
                    } else {
                        lo = mid;
                    }
                }
                let html = make(lo);
                let scan = best(|| {
                    let _ = nesting::over_budget(&html, &LIMITS.budget);
                });
                let mut out = String::new();
                let whole = best(|| out = run_unlimited(&html).html);
                let hidden = best(|| {
                    let _ = hidden::drop_hidden(&out, true);
                });
                let images = best(|| {
                    let _ = process_images(&out, &opts(true), None, &mut Counts::default());
                });
                let links = best(|| {
                    let _ = collect_links(&out);
                });
                let call = best(|| {
                    let _ = run(&html, true);
                });
                let ms = |d: Duration| format!("{:.1}", d.as_secs_f64() * 1000.0);
                let rest = hidden + images + links;
                let w = nesting::work_classes(&html);
                println!(
                    "| {label} | {levels} | {lo} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
                    ms(scan),
                    ms(whole.saturating_sub(rest + scan)),
                    ms(hidden),
                    ms(images),
                    ms(links),
                    ms(call),
                    w.walk,
                    w.copies,
                    w.attr_pairs,
                    w.tags
                );
            }
        }
    }

    /// #2170: times text under an open formatting element below 1,000
    /// levels, a text token at a time, with and without the budgets. Run by
    /// hand, in a release build: `cargo test -p mailcrane-mime --release --
    /// --ignored measure_formatting_text --nocapture`.
    #[test]
    #[ignore = "timing table for #2170, run by hand in a release build"]
    fn measure_formatting_text() {
        use std::time::Instant;
        let deep = "<div>".repeat(1000);
        let shapes: Vec<(&str, String)> = vec![
            ("<b> x\\n", format!("<b>{deep}{}", "x\n".repeat(2_500_000))),
            ("<b> x\\r", format!("<b>{deep}{}", "x\r".repeat(2_500_000))),
            ("<b> \\r", format!("<b>{deep}{}", "\r".repeat(5_000_000))),
            ("<b> x\\0", format!("<b>{deep}{}", "x\0".repeat(2_500_000))),
            (
                "<b> x&lt;",
                format!("<b>{deep}{}", "x&lt;".repeat(1_000_000)),
            ),
            ("<b> x<", format!("<b>{deep}{}", "x< ".repeat(1_600_000))),
            ("no <b> x\\r", format!("{deep}{}", "x\r".repeat(2_500_000))),
            (
                "<b> on top x\\r",
                format!("{deep}<b>{}", "x\r".repeat(2_500_000)),
            ),
            (
                "copy x\\r",
                format!(
                    "<div><b></div>{}{}",
                    "<span>".repeat(1000),
                    "x\r".repeat(2_500_000)
                ),
            ),
            (
                "<plaintext> x\\r",
                format!("<b>{deep}<plaintext>{}", "x\r".repeat(2_500_000)),
            ),
            (
                "<foreignObject> x\\r",
                format!("<b>{deep}<svg><foreignObject>{}", "x\r".repeat(2_500_000)),
            ),
            (
                "<b> outside <td> x\\r",
                format!("<b><table><tr><td>{deep}{}", "x\r".repeat(2_500_000)),
            ),
        ];
        println!("| shape | bytes | walk | over_budget | unlimited | sanitize_html | fell back |");
        println!("|---|---|---|---|---|---|---|");
        for (label, html) in &shapes {
            let over = nesting::over_budget(html, &LIMITS.budget);
            let start = Instant::now();
            let _ = run_unlimited(html);
            let unlimited = start.elapsed();
            let start = Instant::now();
            let out = run(html, true);
            let limited = start.elapsed();
            println!(
                "| {label} | {} | {} | {over} | {unlimited:?} | {limited:?} | {} |",
                html.len(),
                nesting::walk_work(html),
                out.html.starts_with("<pre>")
            );
        }
    }
}
