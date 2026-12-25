//! Finding the quoted tail of a reply, so the reader can fold it (#1376).
//!
//! Only the **trailing** quote is split off: a quote with new text after it
//! (an inline or interleaved reply) stays where it is, since hiding it would
//! hide the reply. A message that is only a quote isn't split either.
//!
//! Both functions are pure and linear in the input. The HTML parts are still
//! unsanitised: each goes through [`crate::sanitize_html`] on its own, and
//! nothing is spliced after sanitising.

use std::collections::HashMap;

use crate::sanitize::{self, SizeContext};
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
    [
        "forwarded message",
        "----------",
        "weitergeleitete",
        "message transféré",
        "mensaje reenviado",
        "messaggio inoltrato",
        "doorgestuurd bericht",
    ]
    .iter()
    .any(|m| head.contains(m))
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
/// nothing but a quote, a forwarded message ([`is_forward`]), or the HTML is
/// too costly to sanitise (it's shown as plain text whole).
pub fn split_html_quote(html: &UnsanitisedHtml) -> (UnsanitisedHtml, Option<UnsanitisedHtml>) {
    let src = html.as_unsanitised_str();
    if crate::sanitize::too_costly(src) {
        return (html.clone(), None);
    }
    let Some(found) = Tree::parse(src).and_then(|tree| tree.trailing_quote()) else {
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
    (
        UnsanitisedHtml::new(format!("{before}{after}")),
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
    /// It has text or an image, so it isn't empty.
    visible: bool,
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
/// Raw-text elements whose text is shown.
const SHOWN_RAW_TEXT: &[&str] = &["textarea", "xmp", "plaintext"];
/// Elements shown even with no text.
const MEDIA: &[&str] = &[
    "img", "video", "audio", "svg", "canvas", "object", "embed", "picture", "input", "iframe",
];
/// Elements that style or set up the document: kept around the quote.
const SETUP: &[&str] = &["head", "style", "meta", "link", "base"];
/// Elements never shown.
const HIDDEN: &[&str] = &[
    "head", "title", "style", "script", "template", "meta", "link", "base", "noscript",
];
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
    "hr",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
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
/// would only mark more HTML as diverged, which is safe.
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
    "iframe",
    "img",
    "input",
    "keygen",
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
    "search",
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

/// Whether html5ever may answer start tag `name` by closing, moving or
/// ignoring elements the split's plain stack keeps (#2953 review): an
/// implied end (`<li>` in an open `<li>`), a table's foster-parenting, a
/// breakout of foreign content, the adoption agency's `<a>`. From there on
/// the split's ancestors may not be html5ever's. It may say yes when
/// html5ever agrees after all: that only costs a fold.
fn start_diverges(name: &str, tree: &Tree, stack: &[usize], open: &HashMap<String, usize>) -> bool {
    let is_open = |n: &str| open.get(n).is_some_and(|&c| c > 0);
    let top = stack.last().map(|&s| &tree.nodes[s]);
    let top_name = top.map(|t| t.name.as_str());
    if top.is_some_and(|t| t.foreign) && BREAKS_FOREIGN.contains(&name) {
        return true;
    }
    if is_open("select") && !matches!(name, "option" | "optgroup") {
        return true;
    }
    if matches!(top_name, Some("table" | "tbody" | "thead" | "tfoot" | "tr"))
        && !IN_TABLE.contains(&name)
    {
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
        for &s in stack.iter().rev() {
            let n = tree.nodes[s].name.as_str();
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
    // the top one only outside quirks mode.
    if p_closer
        && is_open("p")
        && (top_name != Some("p") || !CLOSES_P.contains(&name) || name == "table")
    {
        return true;
    }
    match name {
        "option" | "optgroup" => matches!(top_name, Some("option" | "optgroup")),
        "a" | "nobr" | "button" | "form" => is_open(name),
        "image" => true,
        n if HEADINGS.contains(&n) => top_name.is_some_and(|t| HEADINGS.contains(&t)),
        _ => false,
    }
}

/// One fewer element named `name` is open.
fn closed_one(open: &mut HashMap<String, usize>, name: &str) {
    if let Some(count) = open.get_mut(name) {
        *count = count.saturating_sub(1);
    }
}

impl Tree {
    /// The element tree of `src`, or `None` when more than [`MAX_OPEN`]
    /// elements are open at once.
    fn parse(src: &str) -> Option<Self> {
        let bytes = src.as_bytes();
        let lower = src.to_ascii_lowercase();
        let mut tree = Tree {
            nodes: Vec::new(),
            root: Vec::new(),
        };
        let mut stack: Vec<usize> = Vec::new();
        // How many of each element are open, so an end tag with none open
        // costs nothing and one with some costs only what it closes: linear
        // overall (#1603 review).
        let mut open: HashMap<String, usize> = HashMap::new();
        // The stack may differ from html5ever's from here on: images are
        // then priced with no ancestors (#2953 review).
        let mut diverged = false;
        let mut i = 0;
        let mut text_from = 0;
        while let Some(&b) = bytes.get(i) {
            if b != b'<' {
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
                tree.text(src, text_from, markup, &stack);
                i = next;
                text_from = next;
                continue;
            }
            let Some(tag) = read_tag(src, &lower, i) else {
                // `<` that starts no tag is text.
                i += 1;
                continue;
            };
            tree.text(src, text_from, markup, &stack);
            i = tag.next;
            text_from = i;
            if tag.end_tag {
                // `</body>` and `</html>` end the content.
                if matches!(tag.name.as_str(), "body" | "html") {
                    // html5ever keeps them open: what follows stays inside.
                    diverged |= !stack.is_empty();
                    while let Some(n) = stack.pop() {
                        tree.close(n, markup);
                    }
                    open.clear();
                    continue;
                }
                if open.get(&tag.name).is_some_and(|&count| count > 0) {
                    if let Some(at) = stack.iter().rposition(|&n| tree.nodes[n].name == tag.name) {
                        // Closing more than the top is where html5ever's
                        // rules (special elements, formatting elements
                        // rebuilt) part from a plain stack.
                        diverged |= at + 1 != stack.len();
                        while stack.len() > at {
                            if let Some(n) = stack.pop() {
                                closed_one(&mut open, &tree.nodes[n].name);
                                tree.close(n, if stack.len() == at { i } else { markup });
                            }
                        }
                    }
                }
                // `</h1>` closes an open `<h2>`; `</br>` and `</p>` end foreign content.
                let top = stack.last().map(|&s| &tree.nodes[s]);
                let other_heading_open = HEADINGS.contains(&tag.name.as_str())
                    && HEADINGS
                        .iter()
                        .any(|&h| h != tag.name && open.get(h).is_some_and(|&c| c > 0));
                diverged |= other_heading_open
                    || top.is_some_and(|t| t.foreign && matches!(tag.name.as_str(), "br" | "p"));
                continue;
            }
            diverged |= start_diverges(&tag.name, &tree, &stack, &open);
            match tag.name.as_str() {
                // Transparent: their content is the document's.
                "html" | "body" => {
                    // Their own sizes aren't read here: html5ever applies them.
                    // A style that sets no size (`margin:0`) is no matter.
                    diverged |= tag.sizing.iter().any(|(attr, value)| {
                        attr != "style" || {
                            let v = value.to_ascii_lowercase();
                            ["font", "width", "height", "zoom"]
                                .iter()
                                .any(|k| v.contains(k))
                        }
                    });
                    // `<body>` ends an open `<head>`; another one inside the content is ignored.
                    if tag.name == "body" {
                        if let [n] = stack[..] {
                            if tree.nodes[n].name == "head" {
                                stack.pop();
                                closed_one(&mut open, "head");
                                tree.close(n, markup);
                            }
                        }
                    }
                    continue;
                }
                name if CLOSES_P.contains(&name) => {
                    if let Some(&top) = stack.last() {
                        if tree.nodes[top].name == "p" {
                            stack.pop();
                            closed_one(&mut open, "p");
                            tree.close(top, markup);
                        }
                    }
                }
                _ => {}
            }
            let foreign = stack.last().is_some_and(|&s| tree.nodes[s].foreign);
            let n = tree.open(tag.name, tag.class, markup, &stack);
            tree.nodes[n].foreign =
                foreign || matches!(tree.nodes[n].name.as_str(), "svg" | "math");
            // Sizes resolve against the open ancestors, as in the sanitiser's
            // tracker pass (#2939): an `em` image in a `font-size:0` wrapper,
            // a `%` one in a 2 px box.
            let parent = if diverged {
                SizeContext::UNSURE
            } else {
                stack
                    .last()
                    .map_or(SizeContext::ROOT, |&s| tree.nodes[s].size)
            };
            let attrs: Vec<(&str, &str)> = tag
                .sizing
                .iter()
                .map(|(a, v)| (a.as_str(), v.as_str()))
                .collect();
            if tree.nodes[n].name == "img" {
                tree.nodes[n].tracker = sanitize::is_tracker_sized(&attrs, parent);
            } else {
                tree.nodes[n].size = sanitize::size_context(&tree.nodes[n].name, &attrs, parent);
            }
            if VOID.contains(&tree.nodes[n].name.as_str()) || (tag.self_closing && foreign) {
                tree.close(n, i);
            } else if !foreign && RAW_TEXT.contains(&tree.nodes[n].name.as_str()) {
                let name = tree.nodes[n].name.clone();
                let content_end = raw_text_end(&lower, i, &name);
                if SHOWN_RAW_TEXT.contains(&name.as_str()) {
                    tree.text(src, i, content_end, &[n]);
                }
                let after = if content_end < lower.len() {
                    find_or_end(&lower, content_end, ">", 1)
                } else {
                    content_end
                };
                tree.close(n, after);
                i = after;
                text_from = after;
            } else {
                stack.push(n);
                *open.entry(tree.nodes[n].name.clone()).or_default() += 1;
                if stack.len() > MAX_OPEN {
                    return None;
                }
            }
        }
        tree.text(src, text_from, bytes.len(), &stack);
        while let Some(n) = stack.pop() {
            tree.close(n, bytes.len());
        }
        Some(tree)
    }

    fn open(&mut self, name: String, class: String, start: usize, stack: &[usize]) -> usize {
        let n = self.nodes.len();
        self.nodes.push(Node {
            name,
            class,
            start,
            end: start,
            children: Vec::new(),
            visible: false,
            last_char: None,
            tracker: false,
            size: SizeContext::ROOT,
            foreign: false,
        });
        match stack.last() {
            Some(&parent) => self.nodes[parent].children.push(n),
            None => self.root.push(n),
        }
        n
    }

    /// Ends element `n` at `end`, and works out whether it shows anything.
    fn close(&mut self, n: usize, end: usize) {
        let name = self.nodes[n].name.as_str();
        let (visible, last_char) = if HIDDEN.contains(&name) {
            (false, None)
        } else {
            let media = MEDIA.contains(&name) && !self.nodes[n].tracker;
            let children = &self.nodes[n].children;
            let visible = media || children.iter().any(|&c| self.nodes[c].visible);
            let last = children.iter().rev().find_map(|&c| self.nodes[c].last_char);
            (visible, last)
        };
        let node = &mut self.nodes[n];
        node.end = end;
        node.visible = visible;
        node.last_char = last_char;
    }

    /// Adds the text in `start..end`, if any shows, under the innermost open element.
    fn text(&mut self, src: &str, start: usize, end: usize, stack: &[usize]) {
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
            last_char: Some(last_char),
            tracker: false,
            size: SizeContext::ROOT,
            foreign: false,
        });
        match stack.last() {
            Some(&parent) => self.nodes[parent].children.push(n),
            None => self.root.push(n),
        }
    }

    /// The trailing quote and its attribution, if any.
    fn trailing_quote(&self) -> Option<Found> {
        let mut children = &self.root;
        let mut before = false;
        // Every node beside the path down to the quote.
        let mut beside: Vec<usize> = Vec::new();
        for _ in 0..=MAX_WRAPPERS {
            let shown: Vec<usize> = children
                .iter()
                .copied()
                .filter(|&c| self.nodes[c].visible)
                .collect();
            let (&last, earlier) = shown.split_last()?;
            beside.extend(children.iter().copied().filter(|&c| c != last));
            let node = &self.nodes[last];
            let gmail = node.name == "div" && has_class(&node.class, "gmail_quote");
            if node.name == "blockquote" || gmail {
                let mut start = node.start;
                let mut earlier = earlier;
                if node.name == "blockquote" {
                    if let Some((&prev, rest)) = earlier.split_last() {
                        let p = &self.nodes[prev];
                        // An element or bare text ("Ben wrote:<br><blockquote>").
                        let attribution = has_class(&p.class, "moz-cite-prefix")
                            || matches!(p.last_char, Some(':' | '\u{FF1A}'));
                        if attribution {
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
                        !SETUP.contains(&c.name.as_str()) && (c.end <= start || c.start >= end)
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
    let mut class = String::new();
    let mut sizing = Vec::new();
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
    }
    Some(Tag {
        name,
        class,
        end_tag,
        self_closing,
        sizing,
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

    /// Under `<svg>`, `<style>` is an ordinary element: its text shows, so
    /// it's new text after the quote, not hidden raw text (#1603 review).
    #[test]
    fn html_style_inside_svg_is_not_raw_text() {
        let src = "<p>New</p><blockquote>q</blockquote><svg><style>reply</style></svg>";
        assert_eq!(html(src), (src.to_owned(), None));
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
