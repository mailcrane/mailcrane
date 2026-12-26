//! Finding the quoted tail of a reply, so the reader can fold it (#1376).
//!
//! Only the **trailing** quote is split off: a quote with new text after it
//! (an inline or interleaved reply) stays where it is, since hiding it would
//! hide the reply. A message that is only a quote isn't split either.
//!
//! Both functions are pure and linear in the input. The HTML parts are still
//! unsanitised: each goes through [`crate::sanitize_html`] on its own, and
//! nothing is spliced after sanitising.

use std::collections::{HashMap, HashSet};

use crate::sanitize::{self, Hiding, SizeContext};
use crate::UnsanitisedHtml;

/// Splits plain text into the new text and its trailing quote, if any.
///
/// The quote is the last run of lines, each blank or starting with `>` (the
/// quote mark of RFC 3676 §4.5, which format=flowed text also uses), that
/// reaches the end of the text, together with the line just before it when
/// that line ends with `:` (an attribution such as "On Tue, Ben wrote:", in
/// any language). Text after the quote, a `-- ` signature included, means
/// there's no trailing quote. Both parts lose their trailing whitespace.
/// Returns the text unchanged and `None` when there's no quote, nothing but a
/// quote, or the quote is a forwarded message ([`is_forward`]): a forward's
/// note is not the point of it.
pub fn split_plain_quote(text: &str) -> (String, Option<String>) {
    let mut lines: Vec<(usize, &str)> = Vec::new();
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        lines.push((at, line));
        at += line.len();
    }
    let is_blank = |l: &str| l.trim().is_empty();
    let is_quote = |l: &str| l.starts_with('>');
    let line = |i: usize| lines.get(i).map_or("", |&(_, l)| l);

    // The run of blank and quoted lines that reaches the end.
    let mut first = lines.len();
    while let Some(prev) = first.checked_sub(1) {
        if !(is_blank(line(prev)) || is_quote(line(prev))) {
            break;
        }
        first = prev;
    }
    // Its first quoted line: blank lines before it stay with the new text.
    let Some(&(mut start, _)) = lines
        .get(first..)
        .and_then(|run| run.iter().find(|&&(_, l)| is_quote(l)))
    else {
        return (text.to_owned(), None);
    };
    // Line `first - 1` is neither blank nor quoted: the attribution, if it
    // ends with a colon.
    if let Some(&(at, l)) = first.checked_sub(1).and_then(|i| lines.get(i)) {
        if ends_with_colon(l) {
            start = at;
        }
    }
    let (Some(new_text), Some(quote)) = (text.get(..start), text.get(start..)) else {
        return (text.to_owned(), None);
    };
    let new_text = new_text.trim_end();
    if new_text.is_empty() || is_forward(quote) {
        return (text.to_owned(), None);
    }
    (new_text.to_owned(), Some(quote.trim_end().to_owned()))
}

/// Whether a quote looks like a forwarded message: Gmail's "----------
/// Forwarded message ---------" (dashed in every language), Apple Mail's
/// "Begin forwarded message:" and its common translations, anywhere in its
/// first 2 KB, so a long quote costs nothing more. Character references
/// aren't decoded. Either way it errs towards not folding.
fn is_forward(quote: &str) -> bool {
    let mut n = quote.len().min(2048);
    while !quote.is_char_boundary(n) {
        n -= 1;
    }
    let head = quote.get(..n).unwrap_or_default().to_lowercase();
    FORWARD_MARKERS.iter().any(|m| head.contains(m))
}

/// What marks a forwarded message, lowercase, in the languages
/// [`is_forward`] knows.
const FORWARD_MARKERS: [&str; 7] = [
    "forwarded message",
    "----------",
    "weitergeleitete",
    "message transféré",
    "mensaje reenviado",
    "messaggio inoltrato",
    "doorgestuurd bericht",
];

/// The byte offset where the first line that marks a forwarded message
/// starts, or `None` when no line does. What follows it is the forwarded
/// message, not the writer's own text (#3019). Linear in the text.
///
/// Stricter than [`is_forward`], since the writer's own lines are scanned
/// too: a marker line is a dashed intro naming a forward ("---------- Forwarded
/// message ---------"), or a line that is only the marker words ("Begin
/// forwarded message:", "Doorgestuurd bericht:"). A sentence that mentions a
/// forwarded message, a bare dashed divider or a quoted (`>`) line isn't one.
pub fn forward_marker_start(text: &str) -> Option<usize> {
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        if is_forward_marker_line(line) {
            return Some(start);
        }
        start += line.len();
    }
    None
}

/// Whether `line` alone marks the start of a forwarded message, as
/// [`forward_marker_start`] describes.
fn is_forward_marker_line(line: &str) -> bool {
    let trimmed = line.trim();
    let lower = trimmed.to_lowercase();
    let words = lower.trim_matches(|c: char| c == '-' || c == ':' || c.is_whitespace());
    if words.is_empty() {
        return false;
    }
    let mut named = FORWARD_MARKERS
        .iter()
        .copied()
        .filter(|m| !m.starts_with('-'));
    if words == "begin forwarded message" {
        return true;
    }
    let dashed = trimmed.starts_with("-----");
    named.any(|m| words == m || (dashed && words.contains(m)))
}

/// Whether an attribution line ends with a colon (ASCII or full-width),
/// trailing whitespace aside.
fn ends_with_colon(line: &str) -> bool {
    line.trim_end().ends_with([':', '\u{FF1A}'])
}

/// Splits message HTML into the new text and its trailing quote, if any.
///
/// The quote is the last block with content in `<body>` (whitespace and
/// elements with no text or image don't count) when it is a `<blockquote>`,
/// a Gmail `<div class="gmail_quote">`, or a Thunderbird
/// `<div class="moz-cite-prefix">` followed by a `<blockquote>`. The element
/// (or text) just before a trailing `<blockquote>` goes with it when its text
/// ends with `:` (the attribution). A `<div>` wrapping the quote at the end
/// (Apple Mail) is looked into; a table cell, list or other element isn't, so
/// a quote there stays shown.
///
/// The new text is the source less the quote. The quote's document is the
/// source less everything else around it: the elements wrapping it, `<head>`
/// and `<style>` stay, so it renders and is sanitised as it would be in place
/// (text a wrapper hides stays hidden, a wrapper's `dir` still applies).
///
/// Returns the HTML unchanged and `None` when there's no trailing quote,
/// nothing but a quote, a forwarded message ([`is_forward`]), an image after
/// the quote that is a tracker only with the quote in place
/// ([`Tree::trackers_hold`]), or the HTML is too costly to sanitise (it's
/// shown as plain text whole).
pub fn split_html_quote(html: &UnsanitisedHtml) -> (UnsanitisedHtml, Option<UnsanitisedHtml>) {
    let src = html.as_unsanitised_str();
    if crate::sanitize::too_costly(src) {
        return (html.clone(), None);
    }
    let Some(tree) = Tree::parse(src) else {
        return (html.clone(), None);
    };
    let Some(found) = tree.trailing_quote() else {
        return (html.clone(), None);
    };
    let (Some(before), Some(quote), Some(after)) = (
        src.get(..found.start),
        src.get(found.start..found.end),
        src.get(found.end..),
    ) else {
        return (html.clone(), None);
    };
    if is_forward(&visible_text_start(quote)) {
        return (html.clone(), None);
    }
    let mut quoted = String::with_capacity(src.len());
    let mut at = 0;
    for (start, end) in found.around {
        let Some(kept) = src.get(at..start) else {
            return (html.clone(), None);
        };
        quoted.push_str(kept);
        at = end;
    }
    quoted.push_str(src.get(at..).unwrap_or_default());
    let rest = format!("{before}{after}");
    if !tree.trackers_hold(&rest, found.start, found.end) {
        return (html.clone(), None);
    }
    (
        UnsanitisedHtml::new(rest),
        Some(UnsanitisedHtml::new(quoted)),
    )
}

/// The start of the text in `html`, tags left out, enough for [`is_forward`].
fn visible_text_start(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars().take(8192) {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

/// How deep the search goes through `<div>`s wrapping the quote.
const MAX_WRAPPERS: usize = 8;

/// A node of the rough document tree: an element, or a run of text.
struct Node {
    /// The lowercase tag name; empty for text.
    name: String,
    /// The `class` attribute.
    class: String,
    /// Byte range in the source: from the start tag to past the end tag.
    start: usize,
    end: usize,
    children: Vec<usize>,
    /// It has text or an image the sanitiser keeps, so it isn't empty.
    visible: bool,
    /// It's visible, and neither it nor what it holds is hidden (#2961).
    shown: bool,
    /// The sanitiser removes it with everything in it (#2961).
    cleaned: bool,
    /// How its style hides it, as the sanitiser reads it (#2961).
    hiding: Hiding,
    /// The last visible character in it, whitespace aside.
    last_char: Option<char>,
    /// An image the sanitiser takes for a tracker (tiny or hidden): not content.
    tracker: bool,
    /// What its children's sizes resolve against, as the sanitiser's tracker
    /// pass reads it (#2939).
    size: SizeContext,
    /// Inside `<svg>` or `<math>` (or one itself), where `<style>` and the
    /// like are ordinary elements, not raw text.
    foreign: bool,
    /// Where what opens in it goes in the tree: itself, or for a formatting
    /// element html5ever rebuilt, what held it then (`None`: the document).
    /// A rebuilt copy only sizes what's in it; the tree keeps the shape it
    /// had before #2954, so the quote folds where it did.
    holder: Option<usize>,
    /// On the stack of open elements.
    on_stack: bool,
    /// A formatting element was active where it opened, or the list of them
    /// wasn't followed there: html5ever may put a copy of one in it, which
    /// the quote's document, read alone, has no part of (#2979 self-review).
    restyled: bool,
}

/// A trailing quote found in the tree.
struct Found {
    /// Byte range of the quote and its attribution.
    start: usize,
    end: usize,
    /// The ranges the quote's document leaves out, in order: the content
    /// around the quote at every level down to it.
    around: Vec<(usize, usize)>,
}

/// The source as a rough tree: enough to find the top-level blocks of
/// `<body>`. Comments, the text of raw-text elements (`<script>`, `<style>`,
/// `<textarea>`...) and quoted attribute values are skipped as a browser
/// would, so a quote is never split inside them.
struct Tree {
    nodes: Vec<Node>,
    /// The children of the document (`<html>` and `<body>` are transparent).
    root: Vec<usize>,
}

/// Elements with no end tag.
const VOID: &[&str] = &[
    "area", "base", "basefont", "bgsound", "br", "col", "embed", "frame", "hr", "img", "input",
    "keygen", "link", "meta", "param", "source", "track", "wbr",
];
/// Elements whose content is text up to their end tag.
const RAW_TEXT: &[&str] = &[
    "script",
    "style",
    "textarea",
    "title",
    "xmp",
    "iframe",
    "noembed",
    "noframes",
    "noscript",
    "plaintext",
];
/// Elements that style or set up the document: kept around the quote.
const SETUP: &[&str] = &["head", "style", "meta", "link", "base"];
/// Elements never shown, even where the split's tree parts from html5ever's;
/// under `<svg>` or `<math>`, ordinary ones. The raw text of the others is
/// read as text: the sanitiser keeps that of `<textarea>` and `<noembed>`
/// (#2961).
const HIDDEN: &[&str] = &[
    "title", "style", "script", "template", "meta", "link", "base", "noscript",
];
/// Start tags html5ever ignores in the body, where the sanitiser reads
/// everything: what is in them is the body's, never cleaned away (#2961).
const IGNORED_IN_BODY: &[&str] = &["head", "frameset"];
/// Start tags that close an open `<p>`.
const CLOSES_P: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "center",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "pre",
    "search",
    "section",
    "summary",
    "table",
    "ul",
];

/// A start or end tag read from the source.
struct Tag {
    name: String,
    class: String,
    end_tag: bool,
    self_closing: bool,
    /// `width`, `height`, `style` and `size` (a `<font>`'s), raw, for the
    /// tracker test.
    sizing: Vec<(String, String)>,
    /// Every attribute but repeats, sorted, for a formatting element's start
    /// tag only: what Noah's Ark compares (HTML §13.2.4.3).
    attrs: Vec<(String, String)>,
    /// Past the `>`.
    next: usize,
}

/// Most elements open at once that the split reads, the sanitiser's own
/// nesting limit. A run of elements nothing closes here (`<li>`, which
/// html5ever closes and so the sanitiser's budget doesn't count) can open
/// more: such HTML is not split (#1603 review).
const MAX_OPEN: usize = 1024;

/// html5ever's special elements but `address`, `div` and `p`: where its
/// search for an `<li>` (or `<dd>`, `<dt>`) to close stops. A shorter list
/// would only mark more HTML as diverged, which is safe; a longer one is
/// not, as html5ever closes the item past it (`search` and `keygen` aren't
/// special in html5ever 0.40, #2961 review). `head` and `frameset` are
/// special, but html5ever ignores them in the body, so they are never open
/// there to stop it (#2999 review).
const STOPS_ITEM_CLOSE: &[&str] = &[
    "applet",
    "area",
    "article",
    "aside",
    "base",
    "basefont",
    "bgsound",
    "blockquote",
    "body",
    "br",
    "button",
    "caption",
    "center",
    "col",
    "colgroup",
    "details",
    "dir",
    "dl",
    "embed",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "frame",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "html",
    "iframe",
    "img",
    "input",
    "link",
    "listing",
    "main",
    "marquee",
    "menu",
    "meta",
    "nav",
    "noembed",
    "noframes",
    "noscript",
    "object",
    "ol",
    "param",
    "plaintext",
    "pre",
    "script",
    "section",
    "select",
    "source",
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
    "ul",
    "wbr",
    "xmp",
];
/// Start tags that end `<svg>` or `<math>` content (HTML §13.2.6.5).
const BREAKS_FOREIGN: &[&str] = &[
    "b",
    "big",
    "blockquote",
    "body",
    "br",
    "center",
    "code",
    "dd",
    "div",
    "dl",
    "dt",
    "em",
    "embed",
    "font",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "hr",
    "i",
    "img",
    "li",
    "listing",
    "menu",
    "meta",
    "nobr",
    "ol",
    "p",
    "pre",
    "ruby",
    "s",
    "small",
    "span",
    "strong",
    "strike",
    "sub",
    "sup",
    "table",
    "tt",
    "u",
    "ul",
    "var",
];
/// What may open with a table part as the current node; anything else is
/// moved out of the table (foster-parented).
const IN_TABLE: &[&str] = &[
    "caption", "colgroup", "col", "tbody", "thead", "tfoot", "tr", "td", "th", "script", "style",
    "template",
];
const HEADINGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];

/// html5ever's formatting elements (HTML §13.2.4.3): one that a block's end
/// tag closes stays active, and html5ever opens a copy of it before the next
/// text or inline tag, so it still sizes what follows (#2954).
const FORMATTING: &[&str] = &[
    "a", "b", "big", "code", "em", "font", "i", "nobr", "s", "small", "strike", "strong", "tt", "u",
];
/// Elements that put a marker on the list of active formatting elements:
/// what is active outside one isn't rebuilt inside it.
const MARKERS: &[&str] = &[
    "applet", "caption", "marquee", "object", "td", "th", "template",
];
/// Start tags html5ever inserts without rebuilding the active formatting
/// elements first (its "in body" rules), beside [`CLOSES_P`].
const NO_REBUILD: &[&str] = &[
    "base",
    "basefont",
    "bgsound",
    "body",
    "caption",
    "col",
    "colgroup",
    "dd",
    "dt",
    "frame",
    "frameset",
    "head",
    "html",
    "iframe",
    "li",
    "link",
    "listing",
    "meta",
    "noembed",
    "noframes",
    "noscript",
    "param",
    "plaintext",
    "rb",
    "rp",
    "rt",
    "rtc",
    "script",
    "source",
    "style",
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
];
/// Table parts whose text and tags html5ever reads by the table's rules
/// (foster-parenting), not the body's. A `<colgroup>` hands what isn't a
/// `<col>` to its table, closing first (#2999 review).
const TABLE_PARTS: &[&str] = &["table", "tbody", "thead", "tfoot", "tr", "colgroup"];
/// Most entries on the list of active formatting elements the split follows.
/// Past it the split stops following html5ever: images are then priced with
/// no ancestors, so a long list costs only a fold.
const MAX_ACTIVE: usize = 64;
/// Most formatting elements above a `<p>` the split looks through for it.
const MAX_FORMATTING_ABOVE_P: usize = 64;
/// What each rebuilt element costs from the rebuild budget, beside its
/// sizing attributes, so rebuilding stays linear in the source.
const REBUILD_COST: usize = 64;
/// The rebuild budget beside the source's length.
const REBUILD_ALLOWANCE: usize = 65_536;

/// An entry of html5ever's list of active formatting elements.
enum Active {
    /// A table cell, a caption, an `<object>` and the like.
    Marker,
    Element {
        /// The element, or its last copy.
        node: usize,
        /// Its sizing attributes, for a copy.
        sizing: Vec<(String, String)>,
        /// [`Tag::attrs`].
        attrs: Vec<(String, String)>,
        /// A value with a character reference, a CR or a NUL: the tokenizer
        /// changes it, so attributes that differ here may match in html5ever.
        fuzzy: bool,
    },
}

/// A formatting element: html5ever keeps it active once closed.
fn is_formatting(node: &Node) -> bool {
    !node.foreign && FORMATTING.contains(&node.name.as_str())
}

/// html5ever's special elements, and foreign ones: a superset, so an
/// element taken for special only marks more HTML as diverged.
fn is_special(node: &Node) -> bool {
    let name = node.name.as_str();
    node.foreign
        || STOPS_ITEM_CLOSE.contains(&name)
        || matches!(
            name,
            "address"
                | "div"
                | "p"
                | "li"
                | "dd"
                | "dt"
                | "head"
                | "frameset"
                | "isindex"
                | "search"
                | "keygen"
        )
}

/// Whether html5ever may answer start tag `name` by closing, moving or
/// ignoring elements the split's plain stack keeps (#2953 review): an
/// implied end (`<li>` in an open `<li>`), a table's foster-parenting, a
/// breakout of foreign content, the adoption agency's `<a>`. From there on
/// the split's ancestors may not be html5ever's. It may say yes when
/// html5ever agrees after all: that only costs a fold.
fn start_diverges(name: &str, b: &Builder) -> bool {
    let is_open = |n: &str| b.is_open(n);
    // html5ever's current node: a `<head>` or `<frameset>` it ignored in the
    // body is not on its stack (#2999 review).
    let top = b.top_in_body();
    let top_name = top.map(|t| t.name.as_str());
    if top.is_some_and(|t| t.foreign) && BREAKS_FOREIGN.contains(&name) {
        return true;
    }
    if is_open("select") && !matches!(name, "option" | "optgroup") {
        return true;
    }
    if top_name.is_some_and(|t| TABLE_PARTS.contains(&t)) && !IN_TABLE.contains(&name) {
        return true;
    }
    // A `<colgroup>` closes before any other tag (HTML §13.2.6.4.12).
    if top_name == Some("colgroup") && !matches!(name, "col" | "template") {
        return true;
    }
    // A table part where its table doesn't expect it is moved, implied or
    // ignored.
    let fits = |parents: &[&str]| top_name.is_some_and(|t| parents.contains(&t));
    let misplaced = match name {
        "td" | "th" => !fits(&["tr", "tbody", "thead", "tfoot", "table"]),
        "tr" => !fits(&["tbody", "thead", "tfoot", "table"]),
        "tbody" | "thead" | "tfoot" | "caption" | "colgroup" => !fits(&["table"]),
        "col" => !fits(&["colgroup", "table"]),
        _ => false,
    };
    if misplaced {
        return true;
    }
    let item_family: &[&str] = match name {
        "li" => &["li"],
        "dd" | "dt" => &["dd", "dt"],
        _ => &[],
    };
    if !item_family.is_empty() {
        for &s in b.stack.iter().rev() {
            let n = b.tree.nodes[s].name.as_str();
            if item_family.contains(&n) {
                return true;
            }
            if STOPS_ITEM_CLOSE.contains(&n) {
                break;
            }
        }
    }
    let p_closer = CLOSES_P.contains(&name)
        || matches!(name, "li" | "dd" | "dt" | "listing" | "plaintext" | "xmp");
    // A `<p>` further down is closed with what's above it; a `<table>` closes
    // the top one only outside quirks mode. Formatting elements above it are
    // closed with it and stay active, as the split follows (#2954).
    if p_closer
        && is_open("p")
        && (!b.p_under_formatting() || !CLOSES_P.contains(&name) || name == "table")
    {
        return true;
    }
    match name {
        "option" | "optgroup" => matches!(top_name, Some("option" | "optgroup")),
        "a" | "nobr" | "button" | "form" => is_open(name),
        // In a `<ruby>`, implied end tags close a `<p>` or `<li>` (#2961).
        "rb" | "rp" | "rt" | "rtc" => is_open("ruby"),
        "image" => true,
        n if HEADINGS.contains(&n) => top.is_some_and(is_heading),
        _ => false,
    }
}

/// An HTML heading, `<h1>` to `<h6>`.
fn is_heading(node: &Node) -> bool {
    !node.foreign && HEADINGS.contains(&node.name.as_str())
}

/// One fewer element named `name` is open.
fn closed_one(open: &mut HashMap<String, usize>, name: &str) {
    if let Some(count) = open.get_mut(name) {
        *count = count.saturating_sub(1);
    }
}

/// The split's model of html5ever's tree builder: its stack of open
/// elements and its list of active formatting elements (#2954).
struct Builder {
    tree: Tree,
    stack: Vec<usize>,
    /// How many of each element are open, so an end tag with none open
    /// costs nothing and one with some costs only what it closes: linear
    /// overall (#1603 review).
    open: HashMap<String, usize>,
    active: Vec<Active>,
    /// The stack may differ from html5ever's from here on: images are then
    /// priced with no ancestors (#2953 review), and the list of active
    /// formatting elements isn't followed any more.
    diverged: bool,
    /// What rebuilding formatting elements may still cost.
    budget: usize,
}

impl Builder {
    fn is_open(&self, name: &str) -> bool {
        self.open.get(name).is_some_and(|&c| c > 0)
    }

    /// The current node.
    fn top(&self) -> Option<&Node> {
        self.stack.last().and_then(|&s| self.tree.nodes.get(s))
    }

    /// The top of html5ever's stack: the split's, past the `<head>` and
    /// `<frameset>` it keeps open in the body where html5ever ignores them
    /// (#2999 review).
    fn top_in_body(&self) -> Option<&Node> {
        self.stack
            .iter()
            .rev()
            .filter_map(|&s| self.tree.nodes.get(s))
            .find(|n| n.foreign || !IGNORED_IN_BODY.contains(&n.name.as_str()))
    }

    /// Where what opens now goes in the tree.
    fn holder(&self) -> Option<usize> {
        self.top().and_then(|t| t.holder)
    }

    /// What sizes resolve against in the current node, as in the
    /// sanitiser's tracker pass (#2939): an `em` image in a `font-size:0`
    /// wrapper, a `%` one in a 2 px box.
    fn size(&self) -> SizeContext {
        if self.diverged {
            SizeContext::UNSURE
        } else {
            self.top().map_or(SizeContext::ROOT, |t| t.size)
        }
    }

    /// Opens element `n`; `None` past [`MAX_OPEN`].
    fn push(&mut self, n: usize) -> Option<()> {
        self.stack.push(n);
        let node = &mut self.tree.nodes[n];
        node.on_stack = true;
        *self.open.entry(node.name.clone()).or_default() += 1;
        (self.stack.len() <= MAX_OPEN).then_some(())
    }

    /// Closes the current node at `end`. A marker's element clears the list
    /// of active formatting elements back to its marker.
    fn pop(&mut self, end: usize) {
        let Some(n) = self.stack.pop() else {
            return;
        };
        closed_one(&mut self.open, &self.tree.nodes[n].name);
        self.tree.close(n, end, !self.diverged);
        let node = &mut self.tree.nodes[n];
        node.on_stack = false;
        if !node.foreign && MARKERS.contains(&node.name.as_str()) {
            while let Some(entry) = self.active.pop() {
                if matches!(entry, Active::Marker) {
                    break;
                }
            }
        }
    }

    /// The first entry after the list's last marker.
    fn after_marker(&self) -> usize {
        self.active
            .iter()
            .rposition(|e| matches!(e, Active::Marker))
            .map_or(0, |m| m + 1)
    }

    /// Whether entry `k` is an element no longer open: html5ever rebuilds it.
    fn closed_entry(&self, k: usize) -> bool {
        match self.active.get(k) {
            Some(Active::Element { node, .. }) => !self.tree.nodes[*node].on_stack,
            _ => false,
        }
    }

    /// The last entry after the last marker for an element named `name`.
    fn entry_named(&self, name: &str) -> Option<usize> {
        (self.after_marker()..self.active.len()).rev().find(|&k| {
            matches!(self.active.get(k),
                Some(Active::Element { node, .. }) if self.tree.nodes[*node].name == name)
        })
    }

    /// Whether the first element down the stack that isn't a formatting
    /// element is a `<p>`.
    fn p_under_formatting(&self) -> bool {
        for &s in self.stack.iter().rev().take(MAX_FORMATTING_ABOVE_P + 1) {
            let node = &self.tree.nodes[s];
            if !is_formatting(node) {
                return node.name == "p" && !node.foreign;
            }
        }
        false
    }

    /// Opens a copy of each active formatting element no longer open, as
    /// html5ever does before text and most start tags (HTML §13.2.4.3,
    /// "reconstruct the active formatting elements"). `None` past
    /// [`MAX_OPEN`].
    fn rebuild(&mut self, at: usize) -> Option<()> {
        let Some(last) = self.active.len().checked_sub(1) else {
            return Some(());
        };
        if self.diverged || !self.closed_entry(last) {
            return Some(());
        }
        // Foreign content, a table and a `<select>` read text and tags by
        // rules of their own.
        let odd = self.is_open("select")
            || self
                .top()
                .is_some_and(|t| t.foreign || TABLE_PARTS.contains(&t.name.as_str()));
        if odd {
            self.diverged = true;
            return Some(());
        }
        let mut from = last;
        while let Some(prev) = from.checked_sub(1) {
            if !self.closed_entry(prev) {
                break;
            }
            from = prev;
        }
        for k in from..=last {
            let Some(Active::Element { node, sizing, .. }) = self.active.get(k) else {
                continue;
            };
            let name = self.tree.nodes[*node].name.clone();
            let sizing = sizing.clone();
            let cost = sizing
                .iter()
                .map(|(a, v)| a.len().saturating_add(v.len()))
                .fold(REBUILD_COST, usize::saturating_add);
            let Some(left) = self.budget.checked_sub(cost) else {
                self.diverged = true;
                return Some(());
            };
            self.budget = left;
            let attrs: Vec<(&str, &str)> = sizing
                .iter()
                .map(|(a, v)| (a.as_str(), v.as_str()))
                .collect();
            let size = sanitize::size_context(&name, &attrs, self.size());
            let holder = self.holder();
            let n = self.tree.rebuilt(name, at, holder);
            self.tree.nodes[n].size = size;
            if let Some(Active::Element { node, .. }) = self.active.get_mut(k) {
                *node = n;
            }
            self.push(n)?;
        }
        Some(())
    }

    /// Puts formatting element `n` on the list, as html5ever does: with
    /// three like it after the last marker already (Noah's Ark), the
    /// earliest of them leaves the list.
    fn add_formatting(
        &mut self,
        n: usize,
        sizing: Vec<(String, String)>,
        attrs: Vec<(String, String)>,
    ) {
        if self.diverged {
            return;
        }
        let fuzzy = attrs
            .iter()
            .any(|(a, v)| a.contains('\0') || v.contains(['&', '\r', '\0']));
        let mut first = None;
        let mut matches = 0usize;
        for k in self.after_marker()..self.active.len() {
            let Some(Active::Element {
                node,
                attrs: other,
                fuzzy: other_fuzzy,
                ..
            }) = self.active.get(k)
            else {
                continue;
            };
            if self.tree.nodes[*node].name != self.tree.nodes[n].name {
                continue;
            }
            if *other == attrs {
                first.get_or_insert(k);
                matches += 1;
            } else if fuzzy || *other_fuzzy {
                self.diverged = true;
                return;
            }
        }
        if matches >= 3 {
            if let Some(k) = first {
                self.active.remove(k);
            }
        }
        if self.active.len() >= MAX_ACTIVE {
            self.diverged = true;
            return;
        }
        self.active.push(Active::Element {
            node: n,
            sizing,
            attrs,
            fuzzy,
        });
    }

    fn add_marker(&mut self) {
        if self.diverged {
            return;
        }
        if self.active.len() >= MAX_ACTIVE {
            self.diverged = true;
            return;
        }
        self.active.push(Active::Marker);
    }

    /// html5ever's answer to a formatting element's end tag, as far as the
    /// split follows it (HTML §13.2.6.4.7, the adoption agency algorithm):
    /// `true` when handled. A special element above it (the furthest block,
    /// which html5ever moves a copy of the formatting element into) or a
    /// foreign one isn't followed: the caller's plain pop then runs, and
    /// marks the stack diverged.
    fn end_formatting(&mut self, name: &str, end: usize, markup: usize) -> bool {
        if self.diverged {
            return false;
        }
        if let Some(&top) = self.stack.last() {
            let node = &self.tree.nodes[top];
            let listed = self
                .active
                .iter()
                .any(|e| matches!(e, Active::Element { node, .. } if *node == top));
            if node.name == name && !node.foreign && !listed {
                self.pop(end);
                return true;
            }
        }
        let Some(k) = self.entry_named(name) else {
            return false;
        };
        let Some(Active::Element { node, .. }) = self.active.get(k) else {
            return false;
        };
        let node = *node;
        if !self.tree.nodes[node].on_stack {
            // Not open: html5ever drops it from the list, and the tag.
            self.active.remove(k);
            return true;
        }
        let Some(at) = self.stack.iter().rposition(|&s| s == node) else {
            return false;
        };
        let above = self.stack.get(at + 1..).unwrap_or_default();
        if above.iter().any(|&s| is_special(&self.tree.nodes[s])) {
            return false;
        }
        // No furthest block: what's above closes with it, and a formatting
        // element there stays active.
        while self.stack.len() > at {
            let closing = if self.stack.len() == at + 1 {
                end
            } else {
                markup
            };
            self.pop(closing);
        }
        if let Some(k) = self
            .active
            .iter()
            .rposition(|e| matches!(e, Active::Element { node: m, .. } if *m == node))
        {
            self.active.remove(k);
        }
        true
    }

    /// Adds the text in `start..end` as html5ever would: a copy of each
    /// active formatting element no longer open opens first. `skip_lf`: it
    /// follows `<pre>` or `<listing>`, which drop a first line feed.
    fn text(&mut self, src: &str, start: usize, end: usize, skip_lf: bool) -> Option<()> {
        let mut text = src.get(start..end).unwrap_or_default();
        if skip_lf {
            text = text
                .strip_prefix("\r\n")
                .or_else(|| text.strip_prefix(['\n', '\r']))
                .unwrap_or(text);
        }
        // A NUL is dropped; whitespace in a table stays where it is.
        let blank = |b: u8| matches!(b, 0 | b'\t' | b'\n' | b'\x0c' | b'\r' | b' ');
        let in_table = self
            .top()
            .is_some_and(|t| !t.foreign && TABLE_PARTS.contains(&t.name.as_str()));
        if text.bytes().any(|b| b != 0) && !(in_table && text.bytes().all(blank)) {
            // html5ever moves it out of the table (foster-parenting): that
            // only counts where a table part hides it (#2961), or where it
            // closes a `<colgroup>` first (#2999 review).
            self.diverged = self.diverged || (in_table && self.fostered_out_of_hiding());
            self.rebuild(start)?;
        }
        let holder = self.holder();
        let n = self.tree.nodes.len();
        self.tree.text(src, start, end, holder);
        let restyled = self.restyles();
        if let Some(node) = self.tree.nodes.get_mut(n) {
            node.restyled = restyled;
        }
        Some(())
    }

    /// Whether text html5ever moves out of the table now leaves a table
    /// part that hides or removes it, or a `<colgroup>`, which html5ever
    /// closes then: from the current node down to the table, itself too.
    fn fostered_out_of_hiding(&self) -> bool {
        for &s in self.stack.iter().rev() {
            let node = &self.tree.nodes[s];
            if node.hiding != Hiding::No || node.cleaned || node.name == "colgroup" {
                return true;
            }
            if node.name == "table" && !node.foreign {
                return false;
            }
        }
        false
    }

    /// Whether what opens now may hold a copy of a formatting element
    /// opened before it: one is on the list, or the list isn't followed.
    fn restyles(&self) -> bool {
        self.diverged
            || self
                .active
                .iter()
                .any(|e| matches!(e, Active::Element { .. }))
    }
}

impl Tree {
    /// The element tree of `src`, or `None` when more than [`MAX_OPEN`]
    /// elements are open at once.
    fn parse(src: &str) -> Option<Self> {
        let bytes = src.as_bytes();
        let lower = src.to_ascii_lowercase();
        let mut b = Builder {
            tree: Tree {
                nodes: Vec::new(),
                root: Vec::new(),
            },
            stack: Vec::new(),
            open: HashMap::new(),
            active: Vec::new(),
            diverged: false,
            budget: src.len().saturating_add(REBUILD_ALLOWANCE),
        };
        // `<pre>` or `<listing>` just opened.
        let mut after_pre = false;
        // A style may undo `visibility:hidden` below it (#2961), as the
        // sanitiser's own flag; any style the split reads counts, which can
        // only keep more shown.
        let mut unhides = false;
        let mut i = 0;
        let mut text_from = 0;
        while let Some(&c) = bytes.get(i) {
            if c != b'<' {
                i += 1;
                continue;
            }
            let markup = i;
            let next = if lower.get(i..).is_some_and(|r| r.starts_with("<!--")) {
                Some(comment_end(&lower, i))
            } else if matches!(bytes.get(i + 1), Some(b'!' | b'?')) {
                Some(find_or_end(&lower, i + 1, ">", 1))
            } else if bytes.get(i + 1) == Some(&b'/') && !is_alpha(bytes.get(i + 2)) {
                // `</` and no name: a bogus comment, up to `>`.
                Some(find_or_end(&lower, i + 2, ">", 1))
            } else {
                None
            };
            if let Some(next) = next {
                b.text(src, text_from, markup, std::mem::take(&mut after_pre))?;
                i = next;
                text_from = next;
                continue;
            }
            let Some(tag) = read_tag(src, &lower, i) else {
                // `<` that starts no tag is text.
                i += 1;
                continue;
            };
            b.text(src, text_from, markup, std::mem::take(&mut after_pre))?;
            i = tag.next;
            text_from = i;
            if tag.end_tag {
                // `</body>` and `</html>` end the content.
                if matches!(tag.name.as_str(), "body" | "html") {
                    // html5ever keeps them open: what follows stays inside.
                    b.diverged |= !b.stack.is_empty();
                    while !b.stack.is_empty() {
                        b.pop(markup);
                    }
                    b.open.clear();
                    continue;
                }
                // `</br>` is read as `<br>`.
                if tag.name == "br" {
                    b.rebuild(markup)?;
                }
                let handled = FORMATTING.contains(&tag.name.as_str())
                    && b.end_formatting(&tag.name, i, markup);
                if !handled && b.is_open(&tag.name) {
                    if let Some(at) = b
                        .stack
                        .iter()
                        .rposition(|&n| b.tree.nodes[n].name == tag.name)
                    {
                        // Closing more than the top is where html5ever's
                        // rules (special elements, scope) part from a plain
                        // stack, but for formatting elements: every end tag
                        // but `</form>` closes those with it, and they stay
                        // active (#2954).
                        let above = b.stack.get(at + 1..).unwrap_or_default();
                        b.diverged |= !above.is_empty()
                            && (tag.name == "form"
                                || !above.iter().all(|&s| is_formatting(&b.tree.nodes[s])));
                        while b.stack.len() > at {
                            let end = if b.stack.len() == at + 1 { i } else { markup };
                            b.pop(end);
                        }
                    }
                }
                // `</h1>` closes an open `<h2>`; `</br>` and `</p>` end foreign content.
                let other_heading_open = HEADINGS.contains(&tag.name.as_str())
                    && HEADINGS.iter().any(|&h| h != tag.name && b.is_open(h));
                b.diverged |= other_heading_open
                    || b.top()
                        .is_some_and(|t| t.foreign && matches!(tag.name.as_str(), "br" | "p"));
                continue;
            }
            unhides |= tag
                .sizing
                .iter()
                .any(|(attr, value)| attr == "style" && sanitize::may_unhide(value));
            if !b.diverged {
                b.diverged = start_diverges(&tag.name, &b);
            }
            match tag.name.as_str() {
                // Transparent: their content is the document's.
                "html" | "body" => {
                    // Their own sizes aren't read here: html5ever applies them.
                    // A style that sets no size (`margin:0`) is no matter.
                    b.diverged |= tag.sizing.iter().any(|(attr, value)| {
                        attr != "style" || {
                            let v = value.to_ascii_lowercase();
                            ["font", "width", "height", "zoom"]
                                .iter()
                                .any(|k| v.contains(k))
                        }
                    });
                    // `<body>` ends an open `<head>`; another one inside the content is ignored.
                    if tag.name == "body" {
                        if let [n] = b.stack[..] {
                            if b.tree.nodes[n].name == "head" {
                                b.pop(markup);
                            }
                        }
                    }
                    continue;
                }
                "table" => {
                    if b.top().is_some_and(|t| t.name == "p") {
                        b.pop(markup);
                    }
                }
                // The `<p>` closes with the formatting elements above it.
                name if CLOSES_P.contains(&name) && b.p_under_formatting() => {
                    while let Some(&top) = b.stack.last() {
                        let p = b.tree.nodes[top].name == "p";
                        b.pop(markup);
                        if p {
                            break;
                        }
                    }
                    // A heading then closes the heading the `<p>` was in
                    // (HTML §13.2.6.4.7, #2978).
                    if HEADINGS.contains(&name) && b.top_in_body().is_some_and(is_heading) {
                        while b.top().is_some_and(|t| !is_heading(t)) {
                            b.pop(markup);
                        }
                        b.pop(markup);
                    }
                }
                _ => {}
            }
            if tag.name == "a" && !b.diverged {
                // An `<a>` still active and not open just leaves the list;
                // an open one is closed first, and `start_diverges` said so.
                if let Some(k) = b.entry_named("a") {
                    if b.closed_entry(k) {
                        b.active.remove(k);
                    }
                }
            }
            if !NO_REBUILD.contains(&tag.name.as_str()) && !CLOSES_P.contains(&tag.name.as_str()) {
                b.rebuild(markup)?;
            }
            // A rebuilt `<nobr>` is closed first.
            if tag.name == "nobr" && b.is_open("nobr") {
                b.diverged = true;
            }
            let formatting = FORMATTING.contains(&tag.name.as_str());
            let marker = MARKERS.contains(&tag.name.as_str());
            let pre = matches!(tag.name.as_str(), "pre" | "listing");
            let foreign = b.top().is_some_and(|t| t.foreign);
            let holder = b.holder();
            let n = b.tree.open(tag.name, tag.class, markup, holder);
            b.tree.nodes[n].restyled = b.restyles();
            b.tree.nodes[n].foreign =
                foreign || matches!(b.tree.nodes[n].name.as_str(), "svg" | "math");
            let parent = b.size();
            let attrs: Vec<(&str, &str)> = tag
                .sizing
                .iter()
                .map(|(a, v)| (a.as_str(), v.as_str()))
                .collect();
            if b.tree.nodes[n].name == "img" {
                b.tree.nodes[n].tracker = sanitize::is_tracker_sized(&attrs, parent);
            } else {
                b.tree.nodes[n].size =
                    sanitize::size_context(&b.tree.nodes[n].name, &attrs, parent);
            }
            let node = &mut b.tree.nodes[n];
            let name = node.name.as_str();
            node.cleaned = sanitize::cleans_content(name) && !IGNORED_IN_BODY.contains(&name);
            node.hiding = sanitize::hiding(name, &attrs);
            // A self-closing `<svg/>` or `<math/>` closes too (#2961 review).
            let closes = tag.self_closing && b.tree.nodes[n].foreign;
            if VOID.contains(&b.tree.nodes[n].name.as_str()) || closes {
                b.tree.close(n, i, !b.diverged);
            } else if !foreign && RAW_TEXT.contains(&b.tree.nodes[n].name.as_str()) {
                let name = b.tree.nodes[n].name.clone();
                let content_end = raw_text_end(&lower, i, &name);
                if !HIDDEN.contains(&name.as_str()) {
                    b.tree.text(src, i, content_end, Some(n));
                }
                let after = if content_end < lower.len() {
                    find_or_end(&lower, content_end, ">", 1)
                } else {
                    content_end
                };
                b.tree.close(n, after, !b.diverged);
                i = after;
                text_from = after;
            } else {
                b.push(n)?;
                if !foreign {
                    if formatting {
                        b.add_formatting(n, tag.sizing, tag.attrs);
                    } else if marker {
                        b.add_marker();
                    }
                    after_pre = pre;
                }
            }
        }
        b.text(src, text_from, bytes.len(), after_pre)?;
        while !b.stack.is_empty() {
            b.pop(bytes.len());
        }
        // Where the split parted from html5ever, it may have missed a style
        // html5ever reads.
        b.tree.settle(unhides || b.diverged);
        Some(b.tree)
    }

    /// A new element under `parent` (`None`: the document).
    fn open(&mut self, name: String, class: String, start: usize, parent: Option<usize>) -> usize {
        let n = self.element(name, start, None);
        self.nodes[n].class = class;
        self.nodes[n].holder = Some(n);
        match parent {
            Some(parent) => self.nodes[parent].children.push(n),
            None => self.root.push(n),
        }
        n
    }

    /// A copy of a formatting element html5ever rebuilt: it sizes what opens
    /// in it, which goes in `holder` in the tree.
    fn rebuilt(&mut self, name: String, start: usize, holder: Option<usize>) -> usize {
        self.element(name, start, holder)
    }

    fn element(&mut self, name: String, start: usize, holder: Option<usize>) -> usize {
        let n = self.nodes.len();
        self.nodes.push(Node {
            name,
            class: String::new(),
            start,
            end: start,
            children: Vec::new(),
            visible: false,
            shown: false,
            cleaned: false,
            hiding: Hiding::No,
            last_char: None,
            tracker: false,
            size: SizeContext::ROOT,
            foreign: false,
            holder,
            on_stack: false,
            restyled: false,
        });
        n
    }

    /// Ends element `n` at `end`. `settled`: the split's stack has been
    /// html5ever's all along, so `n` holds what html5ever puts in it, and
    /// the sanitiser removes or hides that with it (#2961); otherwise
    /// what's in it counts wherever html5ever puts it.
    fn close(&mut self, n: usize, end: usize, settled: bool) {
        let node = &mut self.nodes[n];
        node.end = end;
        if !settled {
            node.cleaned = false;
            node.hiding = Hiding::No;
        }
    }

    /// Works out what each element shows, children before their parents
    /// (each opens after its parent). `unhides`: a style may undo
    /// `visibility:hidden`, which then hides nothing, as in the sanitiser.
    fn settle(&mut self, unhides: bool) {
        for n in (0..self.nodes.len()).rev() {
            let node = &self.nodes[n];
            // Text is settled already.
            if node.name.is_empty() {
                continue;
            }
            let (visible, shown, last_char) =
                if node.cleaned || (!node.foreign && HIDDEN.contains(&node.name.as_str())) {
                    (false, false, None)
                } else {
                    let image = node.name == "img" && !node.tracker;
                    let hidden = match node.hiding {
                        Hiding::No => false,
                        Hiding::Yes => true,
                        Hiding::Visibility => !unhides,
                    };
                    let children = &node.children;
                    let visible = image || children.iter().any(|&c| self.nodes[c].visible);
                    let shown = !hidden && (image || children.iter().any(|&c| self.nodes[c].shown));
                    let last = children.iter().rev().find_map(|&c| self.nodes[c].last_char);
                    (visible, shown, last)
                };
            let node = &mut self.nodes[n];
            node.visible = visible;
            node.shown = shown;
            node.last_char = last_char;
        }
    }

    /// Adds the text in `start..end`, if any shows, under `parent` (`None`:
    /// the document).
    fn text(&mut self, src: &str, start: usize, end: usize, parent: Option<usize>) {
        if start >= end {
            return;
        }
        let Some(last_char) = src.get(start..end).and_then(last_visible_char) else {
            return;
        };
        let n = self.nodes.len();
        self.nodes.push(Node {
            name: String::new(),
            class: String::new(),
            start,
            end,
            children: Vec::new(),
            visible: true,
            shown: true,
            cleaned: false,
            hiding: Hiding::No,
            last_char: Some(last_char),
            tracker: false,
            size: SizeContext::ROOT,
            foreign: false,
            holder: None,
            on_stack: false,
            restyled: false,
        });
        match parent {
            Some(parent) => self.nodes[parent].children.push(n),
            None => self.root.push(n),
        }
    }

    /// Whether every image after the quote at `start..end` that this tree
    /// takes for a tracker is one in `rest` too, the source less the quote
    /// (#2979 review). html5ever never reads the quote when it parses `rest`,
    /// so a formatting element the quote leaves active, or one it closes or
    /// drops from the list, sizes the images after it here but not there:
    /// `rest` is read again, as the sanitiser reads it, rather than trusting
    /// sizes the quote had a hand in. `false` also when `rest` can't be read,
    /// or reads an image here differently (#2979 self-review).
    fn trackers_hold(&self, rest: &str, start: usize, end: usize) -> bool {
        let trackers: HashSet<usize> = self
            .nodes
            .iter()
            .filter(|n| n.tracker && n.start >= end)
            .map(|n| n.start)
            .collect();
        if trackers.is_empty() {
            return true;
        }
        let Some(shown) = Tree::parse(rest) else {
            return false;
        };
        let shift = end.saturating_sub(start);
        let still: HashSet<usize> = shown
            .nodes
            .iter()
            .filter(|n| n.name == "img" && n.tracker && n.start >= start)
            .map(|n| n.start.saturating_add(shift))
            .collect();
        trackers.is_subset(&still)
    }

    /// The trailing quote and its attribution, if any.
    fn trailing_quote(&self) -> Option<Found> {
        let mut children = &self.root;
        let mut before = false;
        // Every node beside the path down to the quote.
        let mut beside: Vec<usize> = Vec::new();
        for _ in 0..=MAX_WRAPPERS {
            // What the sanitiser shows (#2961). Where it shows nothing here,
            // a wrapper hides the quote with the reply: what's in it is
            // read as if shown, and the quote keeps that wrapper.
            let pick = |keep: fn(&Node) -> bool| -> Vec<usize> {
                children
                    .iter()
                    .copied()
                    .filter(|&c| keep(&self.nodes[c]))
                    .collect()
            };
            let mut shown = pick(|n| n.shown);
            if shown.is_empty() {
                shown = pick(|n| n.visible);
            }
            let (&last, earlier) = shown.split_last()?;
            beside.extend(children.iter().copied().filter(|&c| c != last));
            let node = &self.nodes[last];
            let gmail = node.name == "div" && has_class(&node.class, "gmail_quote");
            if node.name == "blockquote" || gmail {
                // Its document would leave out a formatting element that
                // styles it in place.
                if node.restyled {
                    return None;
                }
                let mut start = node.start;
                let mut earlier = earlier;
                if node.name == "blockquote" {
                    if let Some((&prev, rest)) = earlier.split_last() {
                        let p = &self.nodes[prev];
                        // An element or bare text ("Ben wrote:<br><blockquote>").
                        let attribution = has_class(&p.class, "moz-cite-prefix")
                            || matches!(p.last_char, Some(':' | '\u{FF1A}'));
                        if attribution {
                            if p.restyled {
                                return None;
                            }
                            start = p.start;
                            earlier = rest;
                        }
                    }
                }
                // Nothing but a quote: shown whole.
                if !before && earlier.is_empty() {
                    return None;
                }
                let end = node.end;
                let mut around: Vec<(usize, usize)> = beside
                    .iter()
                    .map(|&c| &self.nodes[c])
                    .filter(|c| {
                        // A `<head>` html5ever ignores holds body content:
                        // that isn't setup (#2961 review).
                        let setup = SETUP.contains(&c.name.as_str()) && !c.visible;
                        !setup && (c.end <= start || c.start >= end)
                    })
                    .map(|c| (c.start, c.end))
                    .collect();
                around.sort_unstable();
                return Some(Found { start, end, around });
            }
            if node.name != "div" {
                return None;
            }
            before |= !earlier.is_empty();
            children = &node.children;
        }
        None
    }
}

/// Whether the class list holds `class`.
fn has_class(list: &str, class: &str) -> bool {
    list.split_ascii_whitespace().any(|c| c == class)
}

fn is_alpha(b: Option<&u8>) -> bool {
    b.is_some_and(u8::is_ascii_alphabetic)
}

/// Past the first `pat` at or after `from`, or the end of the source.
fn find_or_end(lower: &str, from: usize, pat: &str, len: usize) -> usize {
    lower
        .get(from..)
        .and_then(|r| r.find(pat))
        .map_or(lower.len(), |at| from + at + len)
}

/// Past the end of the comment that starts at `at` (`<!--`), as the HTML
/// tokenizer reads it: `<!-->` and `<!--->` end at once, and `--!>` ends one
/// as `-->` does. Unclosed, it runs to the end of the source. One forward
/// scan that stops at the first end, so many comments stay linear (#1603
/// review, as #1273 for the nesting scan).
fn comment_end(lower: &str, at: usize) -> usize {
    let bytes = lower.as_bytes();
    match bytes.get(at + 4) {
        Some(b'>') => return at + 5,
        Some(b'-') if bytes.get(at + 5) == Some(&b'>') => return at + 6,
        _ => {}
    }
    let mut from = at + 4;
    while let Some(dashes) = lower
        .get(from..)
        .and_then(|r| r.find("--"))
        .map(|p| from + p)
    {
        match bytes.get(dashes + 2) {
            Some(b'>') => return dashes + 3,
            Some(b'!') if bytes.get(dashes + 3) == Some(&b'>') => return dashes + 4,
            _ => from = dashes + 1,
        }
    }
    lower.len()
}

/// Where the content of raw-text element `name` that starts at `from` ends:
/// at its end tag, or the end of the source.
fn raw_text_end(lower: &str, from: usize, name: &str) -> usize {
    if name == "plaintext" {
        return lower.len();
    }
    let close = format!("</{name}");
    let mut at = from;
    while let Some(found) = lower.get(at..).and_then(|r| r.find(&close)) {
        let pos = at + found;
        let after = lower.as_bytes().get(pos + close.len());
        if matches!(
            after,
            None | Some(b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
        ) {
            return pos;
        }
        at = pos + close.len();
    }
    lower.len()
}

/// Reads the start or end tag at `at` (a `<`), or `None` when none starts there.
fn read_tag(src: &str, lower: &str, at: usize) -> Option<Tag> {
    let bytes = lower.as_bytes();
    let mut i = at + 1;
    let end_tag = bytes.get(i) == Some(&b'/');
    if end_tag {
        i += 1;
    }
    if !is_alpha(bytes.get(i)) {
        return None;
    }
    let name_start = i;
    while i < bytes.len()
        && !matches!(
            bytes[i],
            b'\t' | b'\n' | b'\x0c' | b'\r' | b' ' | b'/' | b'>'
        )
    {
        i += 1;
    }
    let name = lower.get(name_start..i)?.to_owned();
    let formatting = !end_tag && FORMATTING.contains(&name.as_str());
    let mut class = String::new();
    let mut sizing = Vec::new();
    let mut attrs: Vec<(String, String)> = Vec::new();
    let mut self_closing = false;
    loop {
        while i < bytes.len() && matches!(bytes[i], b'\t' | b'\n' | b'\x0c' | b'\r' | b' ') {
            i += 1;
        }
        match bytes.get(i) {
            None => break,
            Some(b'>') => {
                i += 1;
                break;
            }
            Some(b'/') => {
                self_closing = bytes.get(i + 1) == Some(&b'>');
                i += 1;
                continue;
            }
            _ => {}
        }
        self_closing = false;
        let attr_start = i;
        // An attribute name may start with `=`; it ends at space, `/`, `>` or `=`.
        i += 1;
        while i < bytes.len()
            && !matches!(
                bytes[i],
                b'\t' | b'\n' | b'\x0c' | b'\r' | b' ' | b'/' | b'>' | b'='
            )
        {
            i += 1;
        }
        let attr = lower.get(attr_start..i).unwrap_or_default();
        let mut j = i;
        while j < bytes.len() && matches!(bytes[j], b'\t' | b'\n' | b'\x0c' | b'\r' | b' ') {
            j += 1;
        }
        if bytes.get(j) != Some(&b'=') {
            // No value is an empty one, and it is still the first copy the
            // parser keeps (#2939 self-review).
            if matches!(attr, "width" | "height" | "style" | "size") && !end_tag {
                sizing.push((attr.to_owned(), String::new()));
            }
            if formatting {
                attrs.push((attr.to_owned(), String::new()));
            }
            continue;
        }
        i = j + 1;
        while i < bytes.len() && matches!(bytes[i], b'\t' | b'\n' | b'\x0c' | b'\r' | b' ') {
            i += 1;
        }
        let (value_start, value_end) = match bytes.get(i) {
            Some(&q @ (b'"' | b'\'')) => {
                let from = i + 1;
                let to = lower
                    .get(from..)
                    .and_then(|r| r.find(q as char))
                    .map_or(lower.len(), |at| from + at);
                i = (to + 1).min(lower.len());
                (from, to)
            }
            _ => {
                let from = i;
                while i < bytes.len()
                    && !matches!(bytes[i], b'\t' | b'\n' | b'\x0c' | b'\r' | b' ' | b'>')
                {
                    i += 1;
                }
                (from, i)
            }
        };
        let value = src.get(value_start..value_end).unwrap_or_default();
        if attr == "class" && class.is_empty() && !end_tag {
            class = value.to_owned();
        }
        if matches!(attr, "width" | "height" | "style" | "size") && !end_tag {
            sizing.push((attr.to_owned(), value.to_owned()));
        }
        if formatting {
            attrs.push((attr.to_owned(), value.to_owned()));
        }
    }
    // The tokenizer keeps an attribute's first copy: a stable sort by name
    // keeps it first among its repeats.
    attrs.sort_by(|a, b| a.0.cmp(&b.0));
    attrs.dedup_by(|later, first| later.0 == first.0);
    Some(Tag {
        name,
        class,
        end_tag,
        self_closing,
        sizing,
        attrs,
        next: i,
    })
}

/// The last character of `text` that shows, whitespace and the common
/// no-break-space references aside; `None` when nothing shows.
fn last_visible_char(text: &str) -> Option<char> {
    let mut t = text;
    loop {
        let trimmed = t.trim_end_matches(|c: char| c.is_whitespace() || c == '\u{a0}');
        let stripped = ["&nbsp;", "&#160;", "&#xa0;", "&#xA0;"]
            .iter()
            .find_map(|e| trimmed.strip_suffix(e));
        match stripped {
            Some(s) => t = s,
            None => return trimmed.chars().next_back(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> (String, Option<String>) {
        split_plain_quote(text)
    }

    fn html(src: &str) -> (String, Option<String>) {
        let (rest, quote) = split_html_quote(&UnsanitisedHtml::new(src.to_owned()));
        (
            rest.into_unsanitised_string(),
            quote.map(UnsanitisedHtml::into_unsanitised_string),
        )
    }

    /// The forward's first line is where the writer's own text ends
    /// (#3019), in any of the known languages and in any case.
    #[test]
    fn forward_marker_start_finds_the_first_marker_line() {
        let text = "See below.\n\n---------- Forwarded message ---------\nFrom: a@example.org\n";
        assert_eq!(forward_marker_start(text), Some(12));
        assert_eq!(
            forward_marker_start("Hi\n-------- MESSAGE TRANSFÉRÉ --------\nx"),
            Some(3)
        );
        assert_eq!(forward_marker_start("Hi\nDoorgestuurd bericht:"), Some(3));
        assert_eq!(forward_marker_start("Begin forwarded message:\n"), Some(0));
        assert_eq!(forward_marker_start("Hi\nno marker here\n"), None);
        assert_eq!(forward_marker_start(""), None);
        // The writer's own lines (#3019 review): a sentence, a divider, a quote.
        assert_eq!(
            forward_marker_start("Please read the forwarded message from Ann.\n"),
            None
        );
        assert_eq!(forward_marker_start("----------\nSlides attached\n"), None);
        assert_eq!(
            forward_marker_start("> ---------- Forwarded message ---------\n"),
            None
        );
    }

    #[test]
    fn plain_trailing_quote_with_attribution() {
        let (text, quote) = plain("Thanks!\n\nOn Tue, Ben wrote:\n> line 1\n> line 2\n");
        assert_eq!(text, "Thanks!");
        assert_eq!(
            quote.as_deref(),
            Some("On Tue, Ben wrote:\n> line 1\n> line 2")
        );
    }

    #[test]
    fn plain_crlf_nested_and_no_space() {
        let src = "Sure.\r\n\r\nAm Dienstag schrieb Ben:\r\n\r\n>line 1\r\n>> older\r\n>\r\n> line 3\r\n\r\n";
        let (text, quote) = plain(src);
        assert_eq!(text, "Sure.");
        assert_eq!(
            quote.as_deref(),
            Some("Am Dienstag schrieb Ben:\r\n\r\n>line 1\r\n>> older\r\n>\r\n> line 3")
        );
    }

    #[test]
    fn plain_right_to_left_attribution() {
        let (text, quote) = plain("شكرا\n\nكتب بن:\n> سطر\n");
        assert_eq!(text, "شكرا");
        assert_eq!(quote.as_deref(), Some("كتب بن:\n> سطر"));
    }

    #[test]
    fn plain_attribution_needs_a_colon() {
        let (text, quote) = plain("Thanks!\nBen said\n> line 1\n");
        assert_eq!(text, "Thanks!\nBen said");
        assert_eq!(quote.as_deref(), Some("> line 1"));
    }

    #[test]
    fn plain_inline_reply_is_not_split() {
        let src = "> question\nanswer\n> question 2\nanswer 2\n";
        assert_eq!(plain(src), (src.to_owned(), None));
    }

    #[test]
    fn plain_quote_then_signature_is_not_split() {
        let src = "Thanks!\n> line 1\n\n-- \nBen\n";
        assert_eq!(plain(src), (src.to_owned(), None));
    }

    #[test]
    fn plain_only_a_quote_is_not_split() {
        for src in [
            "> line 1\n> line 2\n",
            "On Tue, Ben wrote:\n> line 1\n",
            "\n\n> first line\n",
        ] {
            assert_eq!(plain(src), (src.to_owned(), None), "{src:?}");
        }
    }

    #[test]
    fn plain_no_quote() {
        for src in ["", "Hello", "a > b\n", "Hello\n\n\n"] {
            assert_eq!(plain(src), (src.to_owned(), None), "{src:?}");
        }
    }

    #[test]
    fn plain_one_megabyte_quote() {
        let mut src = String::from("New\n\nBen wrote:\n");
        while src.len() < 1_000_000 {
            src.push_str("> some quoted text here\n");
        }
        let (text, quote) = plain(&src);
        assert_eq!(text, "New");
        assert_eq!(
            quote.map(|q| q.len()),
            Some(src.trim_end().len() - "New\n\n".len())
        );
    }

    #[test]
    fn html_gmail_quote() {
        let (rest, quote) = html(concat!(
            r#"<html><body><div dir="ltr">Thanks!</div><br>"#,
            r#"<div class="gmail_quote gmail_quote_container"><div class="gmail_attr">On Tue, Ben wrote:<br></div>"#,
            r#"<blockquote class="gmail_quote">line 1</blockquote></div></body></html>"#,
        ));
        assert_eq!(
            rest,
            r#"<html><body><div dir="ltr">Thanks!</div><br></body></html>"#
        );
        assert_eq!(
            quote.as_deref(),
            Some(concat!(
                r#"<html><body><div class="gmail_quote gmail_quote_container"><div class="gmail_attr">On Tue, Ben wrote:<br></div>"#,
                r#"<blockquote class="gmail_quote">line 1</blockquote></div></body></html>"#,
            ))
        );
    }

    #[test]
    fn html_apple_cite_in_a_wrapper() {
        let (rest, quote) = html(concat!(
            r#"<html><head><style>p{}</style></head><body>Thanks!<br><div><br>"#,
            r#"<blockquote type="cite"><div>On 4 Dec, Ben wrote:</div><div>line 1</div></blockquote></div><br></body></html>"#,
        ));
        assert_eq!(
            rest,
            r#"<html><head><style>p{}</style></head><body>Thanks!<br><div><br></div><br></body></html>"#
        );
        // The quote keeps the head and its wrapper; the new text and the
        // line breaks around it go.
        assert_eq!(
            quote.as_deref(),
            Some(concat!(
                r#"<html><head><style>p{}</style></head><body><div>"#,
                r#"<blockquote type="cite"><div>On 4 Dec, Ben wrote:</div><div>line 1</div></blockquote></div></body></html>"#,
            ))
        );
    }

    /// A `<head>` that holds body text is no setup: its text is new text,
    /// and the quote leaves it out (#2961 review).
    #[test]
    fn html_head_with_body_text_stays_out_of_the_quote() {
        let (rest, quote) = html("<head><div>Hi Ben,</div></head><blockquote>q</blockquote>");
        assert_eq!(rest, "<head><div>Hi Ben,</div></head>");
        assert_eq!(quote.as_deref(), Some("<blockquote>q</blockquote>"));
    }

    #[test]
    fn html_thunderbird_cite_prefix() {
        let (rest, quote) = html(concat!(
            "<p>Thanks!</p>\n",
            r#"<div class="moz-cite-prefix">On 12/4/26 10:00, Ben wrote:<br></div>"#,
            "\n<blockquote type=\"cite\">line 1</blockquote>\n",
        ));
        assert_eq!(rest, "<p>Thanks!</p>\n\n");
        assert_eq!(
            quote.as_deref(),
            Some(concat!(
                "\n",
                r#"<div class="moz-cite-prefix">On 12/4/26 10:00, Ben wrote:<br></div>"#,
                "\n<blockquote type=\"cite\">line 1</blockquote>\n",
            ))
        );
    }

    #[test]
    fn html_attribution_with_nbsp_and_unclosed_p() {
        let (rest, quote) = html("<p>Thanks!<p>Ben wrote:&nbsp;<blockquote>q</blockquote>");
        assert_eq!(rest, "<p>Thanks!");
        assert_eq!(
            quote.as_deref(),
            Some("<p>Ben wrote:&nbsp;<blockquote>q</blockquote>")
        );
    }

    #[test]
    fn html_not_split() {
        for src in [
            // Text after the quote.
            "<p>a</p><blockquote>q</blockquote><p>b</p>",
            "<p>a</p><blockquote>q</blockquote>after",
            // In a table cell.
            "<p>a</p><table><tr><td><blockquote>q</blockquote></td></tr></table>",
            // Nothing but a quote, with or without attribution.
            "<blockquote>q</blockquote>",
            "<div>Ben wrote:</div><blockquote>q</blockquote>",
            "<div><blockquote>q</blockquote></div>",
            // Markup inside a comment, script, or attribute value.
            "<p>a</p><!-- <blockquote>q</blockquote> -->",
            "<p>a</p><script>'<blockquote>q</blockquote>'</script>",
            "<p>a</p><textarea><blockquote>q</blockquote></textarea>",
            r#"<p>a</p><img alt="<blockquote>q</blockquote>">"#,
            // A short comment or `--!>` ends the comment, so the text after the
            // quote shows (self-review).
            "<p>a</p><blockquote>q<!--></blockquote><p>my reply</p>",
            "<p>a</p><blockquote>q<!---></blockquote><p>my reply</p>",
            "<p>a</p><blockquote>q<!-- x --!></blockquote><p>my reply</p>",
            // A forward with a note: the forwarded message is the point.
            concat!(
                r#"<div dir="ltr">FYI<br><div class="gmail_quote"><div class="gmail_attr">"#,
                "---------- Forwarded message ---------<br>From: Ben</div><div>details</div></div></div>",
            ),
            "<p>FYI</p><blockquote type=\"cite\"><div>Begin forwarded message:</div><div>x</div></blockquote>",
            // No quote.
            "",
            "plain text",
            "<p>a</p><div>b</div>",
        ] {
            assert_eq!(html(src), (src.to_owned(), None), "{src:?}");
        }
    }

    #[test]
    fn html_empty_elements_after_the_quote_are_ignored() {
        let (rest, quote) = html(
            "<p>a</p><blockquote>q</blockquote><p>&nbsp;</p><div><br></div><style>x{}</style> ",
        );
        assert_eq!(
            rest,
            "<p>a</p><p>&nbsp;</p><div><br></div><style>x{}</style> "
        );
        assert_eq!(
            quote.as_deref(),
            Some("<blockquote>q</blockquote><style>x{}</style> ")
        );
    }

    #[test]
    fn html_an_image_is_content() {
        let src = r#"<img src="cid:a"><blockquote>q</blockquote>"#;
        let (rest, quote) = html(src);
        assert_eq!(rest, r#"<img src="cid:a">"#);
        assert_eq!(quote.as_deref(), Some("<blockquote>q</blockquote>"));
    }

    #[test]
    fn html_unclosed_quote_runs_to_the_end() {
        let (rest, quote) = html("<p>a</p><blockquote>q <b>bold");
        assert_eq!(rest, "<p>a</p>");
        assert_eq!(quote.as_deref(), Some("<blockquote>q <b>bold"));
    }

    #[test]
    fn plain_forward_is_not_split() {
        let src = "FYI\n\nBegin forwarded message:\n\n> From: Ben\n> details\n";
        assert_eq!(plain(src), (src.to_owned(), None));
    }

    #[test]
    fn html_a_wrapper_that_hides_the_quote_still_hides_it() {
        // Cut out alone, the quote would lose the `display:none` around it
        // and show (self-review). It keeps its wrappers.
        let (rest, quote) =
            html(r#"<div style="display:none"><p>x</p><blockquote>hidden</blockquote></div>"#);
        assert_eq!(rest, r#"<div style="display:none"><p>x</p></div>"#);
        assert_eq!(
            quote.as_deref(),
            Some(r#"<div style="display:none"><blockquote>hidden</blockquote></div>"#)
        );
        let (_, quote) = html(r#"<div dir="rtl">شكرا<blockquote>q</blockquote></div>"#);
        assert_eq!(
            quote.as_deref(),
            Some(r#"<div dir="rtl"><blockquote>q</blockquote></div>"#)
        );
    }

    #[test]
    fn html_a_formatting_element_active_at_the_quote_keeps_it_shown() {
        // #2979 self-review: html5ever puts a copy of the font in the quote,
        // which the quote's document alone would leave out: the hidden text
        // would show once the quote is opened.
        for src in [
            "<p>New<font style=\"display:none\">x<blockquote>secret</blockquote>",
            "<div>New<font style=\"display:none\"></div><blockquote>secret</blockquote>",
            "<p>New</p><p>Ben<b> wrote:</p><blockquote>q</blockquote>",
        ] {
            assert_eq!(html(src), (src.to_owned(), None), "{src}");
        }
    }

    #[test]
    fn html_bare_text_attribution_goes_with_the_quote() {
        let (rest, quote) =
            html("Thanks!<br><br>On Tue, Ben wrote:<br><blockquote type=cite>q</blockquote>");
        assert_eq!(rest, "Thanks!<br><br>");
        assert_eq!(
            quote.as_deref(),
            Some("On Tue, Ben wrote:<br><blockquote type=cite>q</blockquote>")
        );
    }

    #[test]
    fn html_a_tracking_pixel_after_the_quote_is_not_content() {
        let (rest, quote) = html(concat!(
            "<p>Thanks</p><blockquote>q</blockquote>",
            r#"<img src="https://t.example.com/o.gif" width="1" height="1">"#,
        ));
        assert_eq!(
            rest,
            r#"<p>Thanks</p><img src="https://t.example.com/o.gif" width="1" height="1">"#
        );
        // The pixel stays with the new text only, so it is counted once.
        assert_eq!(quote.as_deref(), Some("<blockquote>q</blockquote>"));
        // A real image after the quote is content: not split.
        let src = r#"<p>Thanks</p><blockquote>q</blockquote><img src="cid:a" width="300">"#;
        assert_eq!(html(src), (src.to_owned(), None));
    }

    #[test]
    fn a_pixel_sized_by_its_ancestors_is_not_content() {
        // #2939: an `em` or `%` size resolves against the image's own open
        // ancestors, as in the sanitiser, so the pixel after the quote is
        // not content and the quote folds.
        let pixel = |wrapped: &str| {
            let src = format!("<p>Thanks</p><blockquote>q</blockquote>{wrapped}");
            html(&src).1.is_some()
        };
        let img = r#"<img src="https://t.example.com/o.gif" style="width:1em;height:1em">"#;
        assert!(pixel(&format!(r#"<div style="font-size:0">{img}</div>"#)));
        assert!(pixel(&format!(
            r#"<div style="font-size:0"><span>{img}</span></div>"#
        )));
        assert!(pixel(&format!(
            r#"<font size="1" style="font-size:0">{img}</font>"#
        )));
        // `<font size="1">` is 10 px: 0.15em is 1.5 px (2.4 px at 16 px).
        assert!(pixel(
            r#"<font size="1"><img src="https://t.example.com/o.gif" style="width:0.15em"></font>"#
        ));
        let share = r#"<img src="https://t.example.com/o.gif" style="width:100%">"#;
        assert!(pixel(&format!(r#"<div style="width:2px">{share}</div>"#)));
        assert!(pixel(&format!(
            r#"<div style="width:2px"><div>{share}</div></div>"#
        )));
        // Read as the sanitiser's style filter leaves it: `calc()` is dropped,
        // so the zero before it is the font.
        assert!(pixel(&format!(
            r#"<div style="font-size:0;font-size:calc(1em)">{img}</div>"#
        )));
        // The image's own style is filtered too: a dropped `calc()` minimum
        // holds nothing open.
        assert!(pixel(
            r#"<img src="https://t.example.com/o.gif" style="width:1px;min-width:calc(100px)">"#
        ));
        // Under a 20 px font or a 300 px box the image is seen: no fold.
        assert!(!pixel(&format!(
            r#"<div style="font-size:20px">{img}</div>"#
        )));
        assert!(!pixel(&format!(
            r#"<div style="width:300px">{share}</div>"#
        )));
        // A wrapper hidden by `visibility` keeps its size once the image
        // undoes it; a tag the sanitiser strips takes its style with it.
        assert!(pixel(
            r#"<div style="width:2px;visibility:hidden"><img src="https://t.example.com/o.gif" style="visibility:visible;width:100%"></div>"#
        ));
        assert!(!pixel(&format!(
            r#"<x-wrap style="font-size:0">{img}</x-wrap>"#
        )));
        // A closed wrapper no longer applies.
        assert!(!pixel(&format!(r#"<div style="font-size:0"></div>{img}"#)));
    }

    fn quick(started: std::time::Instant) {
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(5), "{took:?}");
    }

    /// #1603 review: elements nothing closes (`<li>` here) used to cost a
    /// scan of every open one per tag. Past [`MAX_OPEN`] the split gives up.
    /// (Each `</li>` is never reached; the next test has end tags.)
    #[test]
    fn many_unclosed_elements_scan_quickly_and_dont_split() {
        let mut src = String::from("<p>New</p><blockquote>q");
        src.push_str(&"<li>".repeat(100_000));
        src.push_str(&"</li>".repeat(100_000));
        src.push_str("</blockquote>");
        let started = std::time::Instant::now();
        let (rest, quote) = html(&src);
        quick(started);
        assert_eq!((rest, quote), (src, None));
    }

    /// End tags with nothing open by that name, under elements just short of
    /// [`MAX_OPEN`], cost nothing each (#1603 review).
    #[test]
    fn many_unmatched_end_tags_scan_quickly() {
        let mut src = String::from("<p>New</p><blockquote>");
        src.push_str(&"<li>".repeat(MAX_OPEN - 2));
        src.push_str(&"</x>".repeat(250_000));
        src.push_str("q</blockquote>");
        let started = std::time::Instant::now();
        let (rest, quote) = html(&src);
        quick(started);
        assert_eq!(rest, "<p>New</p>");
        assert!(quote.is_some());
    }

    /// #1603 review: each comment used to search the rest of the input for a
    /// `--!>` that wasn't there.
    #[test]
    fn many_short_comments_scan_quickly() {
        let mut src = String::from("<p>New</p>");
        src.push_str(&"<!--x-->".repeat(128 * 1024));
        src.push_str("<blockquote>q</blockquote>");
        let started = std::time::Instant::now();
        let (rest, quote) = html(&src);
        quick(started);
        assert!(rest.starts_with("<p>New</p>") && !rest.contains("<blockquote>"));
        assert!(quote.is_some_and(|q| q.ends_with("<blockquote>q</blockquote>")));
    }

    /// Every `<p> </p>` rebuilds the 63 formatting elements `</div>` closed:
    /// the rebuild budget keeps that linear (#2954).
    #[test]
    fn many_rebuilt_formatting_elements_scan_quickly() {
        let mut src = String::from("<p>New</p><blockquote>q</blockquote><div>");
        for n in 0..MAX_ACTIVE - 1 {
            src.push_str(&format!("<font id=\"{n}\">"));
        }
        src.push_str("</div>");
        // More is too costly to sanitise, and isn't split.
        let paragraphs = 1_000;
        src.push_str(&"<p> </p>".repeat(paragraphs));
        let started = std::time::Instant::now();
        let (rest, quote) = html(&src);
        quick(started);
        assert!(rest.starts_with("<p>New</p><div>") && !rest.contains("<blockquote>"));
        assert_eq!(
            quote.as_deref().map(|q| q.ends_with("q</blockquote>")),
            Some(true)
        );
        let tree = Tree::parse(&src).map(|t| t.nodes.len()).unwrap_or_default();
        // 63,000 copies without the budget.
        let most = 2 * paragraphs + MAX_ACTIVE + (src.len() + REBUILD_ALLOWANCE) / REBUILD_COST;
        assert!(tree <= most, "{tree} nodes, {most} at most");
    }

    /// More formatting elements active than [`MAX_ACTIVE`]: the split stops
    /// following them, so an image after them never folds the quote.
    #[test]
    fn a_long_list_of_active_formatting_elements_is_not_followed() {
        let mut src = String::from("<p>New</p><blockquote>q</blockquote><div>");
        src.push_str(r#"<font style="font-size:0">"#);
        for n in 0..MAX_ACTIVE {
            src.push_str(&format!("<font id=\"{n}\">"));
        }
        src.push_str(r#"</div><img src="https://t.example.com/o.gif" style="width:1em">"#);
        assert_eq!(html(&src).1, None);
    }

    /// Under `<svg>`, `<style>` is an ordinary element, not raw text: a
    /// `<p>` in it is a tag, which ends the `<svg>`, so its text shows after
    /// the quote (#1603 review). The sanitiser removes the `<svg>` and
    /// anything still in it (#2961).
    #[test]
    fn html_style_inside_svg_is_not_raw_text() {
        let src = "<p>New</p><blockquote>q</blockquote><svg><style><p>reply</p></style></svg>";
        assert_eq!(html(src), (src.to_owned(), None));
        let (_, quote) =
            html("<p>New</p><blockquote>q</blockquote><svg><style>reply</style></svg>");
        assert!(quote.is_some());
    }

    #[test]
    fn html_one_megabyte_quote() {
        let mut src = String::from("<p>New</p><blockquote>");
        while src.len() < 1_000_000 {
            src.push_str("<div>some quoted <b>text</b> here</div>\n");
        }
        src.push_str("</blockquote>");
        let (rest, quote) = html(&src);
        assert_eq!(rest, "<p>New</p>");
        assert_eq!(quote.map(|q| q.len()), Some(src.len() - "<p>New</p>".len()));
    }

    /// Pieces the split reacts to, so random messages hit its edge cases.
    const PIECES: &[&str] = &[
        "<p>",
        "</p>",
        "<div>",
        "</div>",
        "<blockquote>",
        "</blockquote>",
        r#"<div class="gmail_quote">"#,
        r#"<div class="moz-cite-prefix">"#,
        "<!--",
        "-->",
        "<!-->",
        "--!>",
        "<script>",
        "</script>",
        "<style>",
        "</style>",
        r#"<img width="1">"#,
        "<img>",
        "<br>",
        "<body>",
        "</body>",
        "<",
        ">",
        "\"",
        "'",
        "=",
        "text",
        " ",
        "\n",
        "\r\n",
        ":",
        "wrote:",
        "> ",
        ">",
        "-- \n",
        "é",
        "\u{FF1A}",
        "&nbsp;",
        "----------",
    ];

    fn message() -> impl Strategy<Value = String> {
        prop::collection::vec(prop::sample::select(PIECES), 0..80).prop_map(|p| p.concat())
    }

    use proptest::prelude::*;

    proptest! {
        // AGENTS.md §3: the split reads hostile bodies.
        #[test]
        fn plain_split_keeps_the_text_in_order(text in prop_oneof![message(), any::<String>()]) {
            let (new_text, quote) = split_plain_quote(&text);
            match quote {
                None => prop_assert_eq!(new_text, text),
                Some(quote) => {
                    prop_assert!(!new_text.is_empty() && !quote.is_empty());
                    prop_assert!(text.starts_with(&new_text));
                    prop_assert!(text.get(new_text.len()..).is_some_and(|r| r.contains(&quote)));
                }
            }
        }

        #[test]
        fn html_split_cuts_one_range_and_never_grows(src in prop_oneof![message(), any::<String>()]) {
            let (rest, quote) = html(&src);
            match quote {
                None => prop_assert_eq!(rest, src),
                Some(quote) => {
                    prop_assert!(!quote.is_empty() && quote.len() < src.len());
                    prop_assert!(rest.len() < src.len());
                    // The new text is the source less one range.
                    let cut = src.len() - rest.len();
                    let (s, r) = (src.as_bytes(), rest.as_bytes());
                    let p = s.iter().zip(r).take_while(|(a, b)| a == b).count();
                    prop_assert_eq!(s.get(p + cut..), r.get(p..));
                }
            }
        }
    }
}
