//! Content the sender hid stays hidden (#1188).
//!
//! The CSS filter strips `display:none`, `visibility`, `opacity` and every
//! `overflow` but `visible` (#958, #967: a hidden wrapper could hide a remote
//! image from the tracker check). Stripping that CSS would *reveal* what it
//! hid: a marketing mail's preheader, meant only for the inbox preview, then
//! lays out in its zero-width box as a column of single letters. So an element
//! whose inline style hides it is removed, with everything inside it, before
//! the CSS filter runs: it's never unhidden, and a removed image loads nothing.
//!
//! In ammonia's attribute filter, such an element's `style` becomes a mark
//! ([`HIDDEN_MARK`] or [`VISIBILITY_MARK`]) followed by the filtered style.
//! [`super::filter_style`] only ever produces allow-listed declarations, so
//! message HTML can't forge a mark. The second stage ([`drop_hidden`]) then
//! removes each marked element and its subtree from the canonical output,
//! before the image stage, so nothing inside it is fetched, blocked or counted.
//! A tag that isn't on the allow-list never reaches the attribute filter
//! (ammonia keeps only its content), so it isn't seen (#1190).
//!
//! `visibility:hidden` is the one hiding style a descendant can undo
//! (`visibility:visible`). So an element hidden only that way is removed only
//! when no style in the whole message sets `visibility` to anything else;
//! otherwise it keeps its filtered style, as before.
//!
//! A table part or list item goes only on `display:none`: hidden any other
//! way it still holds its place, and removing it would shift the row's cells
//! or renumber the list (#1197 review).
//!
//! **Fail safe:** anything this can't read (a value it can't parse, a display
//! it doesn't know, a style with a comment or a block) counts as not hidden,
//! which is the behaviour from before.
//! If the second stage can't read the output, it keeps every element and only
//! takes the marks off. An `<img>` is never marked: its own hiding styles go to
//! the tracker check. `mso-hide:all` alone isn't hiding: only Outlook reads it
//! (a bulletproof button's HTML link carries it, for every other client), and
//! a real preheader pairs it with `display:none`.

use std::collections::HashMap;
use std::iter::Peekable;
use std::str::CharIndices;

use super::css_number::single;
use super::{parse_tag, split_important};

/// The start of the `style` value of an element that's certainly hidden; its
/// filtered style follows. No allow-listed property starts like this.
pub(super) const HIDDEN_MARK: &str = "mailcrane-hidden ";

/// The same, for an element hidden only by `visibility`.
pub(super) const VISIBILITY_MARK: &str = "mailcrane-hidden-v ";

/// How an inline style hides its element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Hiding {
    /// It doesn't, or this can't tell (fail safe).
    No,
    /// Certainly, with all its content.
    Yes,
    /// By `visibility`, which a descendant can undo.
    Visibility,
}

/// Elements whose default box is a block, so a zero `height` or `width` with
/// clipped overflow hides them (#1188). Inline elements and table parts take
/// no such size: a `<td>`'s width is a minimum, and a `<span>`'s is ignored.
const BLOCK_TAGS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "center",
    "dd",
    "details",
    "dialog",
    "div",
    "dl",
    "dt",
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
    "li",
    "main",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "summary",
    "ul",
];

/// Elements with no content and no closing tag in ammonia's output.
const VOID_TAGS: &[&str] = &["br", "hr", "img", "col", "wbr"];

/// Length units a zero can carry (a zero with another unit is invalid, and the
/// browser ignores the declaration).
const LENGTH_UNITS: &[&str] = &[
    "", "%", "px", "em", "rem", "ex", "ch", "pt", "pc", "cm", "mm", "q", "in", "vw", "vh", "vmin",
    "vmax",
];

/// Table parts and list items: hidden other than by `display:none`, they still
/// take their place in the layout, so they're never removed for it (#1197).
const PLACE_HOLDING_TAGS: &[&str] = &[
    "caption", "col", "colgroup", "li", "tbody", "td", "tfoot", "th", "thead", "tr",
];

/// CSS whitespace (CSS Syntax §4.2); other Unicode spaces aren't.
fn css_trim(s: &str) -> &str {
    s.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'))
}

/// A style's declarations, split where a browser splits them.
pub(super) struct Declarations<'a> {
    /// Every declaration, the one left open included.
    pub(super) all: Vec<&'a str>,
    /// Whether the last one ends inside a string that never closes: a
    /// browser reads that string to the end of the style (CSS Syntax 3
    /// §4.3.5), so every `;` after its quote is part of it (#2459).
    pub(super) open: bool,
    /// Per declaration, whether it holds a string a newline ended (LF, CR or
    /// FF not escaped): CSS makes that a bad string, which no property
    /// accepts, so the browser drops that declaration, and the `;` after the
    /// newline splits again (CSS Syntax 3 §4.3.5, #2459 review).
    pub(super) bad: Vec<bool>,
}

impl<'a> Declarations<'a> {
    /// The declarations a browser can apply: without the one left open and
    /// without those holding a bad string, which the CSS filter drops too
    /// (#2459).
    pub(super) fn closed(&self) -> Vec<&'a str> {
        let n = self.all.len().saturating_sub(usize::from(self.open));
        self.all
            .iter()
            .zip(&self.bad)
            .take(n)
            .filter(|(_, bad)| !**bad)
            .map(|(declaration, _)| *declaration)
            .collect()
    }
}

/// Whether `c` is a newline to the CSS tokeniser, after its preprocessing
/// (CSS Syntax 3 §3.3: CR, FF and CR LF become LF).
fn is_css_newline(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\x0c')
}

/// How deep `(`, `[` and `{` blocks may nest before the rest of a style is
/// read as one open declaration (fail safe), so a style of 100,000 `(` stays
/// linear in time and memory (#2463).
const MAX_BLOCK_DEPTH: usize = 256;

/// Whether `c` is a CSS name code point (CSS Syntax 3 §4.2).
fn is_name_code_point(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_') || !c.is_ascii()
}

/// The code point of an escape whose `\` and a first character that is no
/// newline are already known (CSS Syntax 3 §4.3.7): up to six hex digits and
/// one whitespace after them (CR LF as one), or that one character.
fn consume_escape(chars: &mut Peekable<CharIndices<'_>>) -> char {
    let Some((_, first)) = chars.next() else {
        return '\u{FFFD}';
    };
    let Some(mut value) = first.to_digit(16) else {
        return first;
    };
    for _ in 0..5 {
        let Some(digit) = chars.peek().and_then(|&(_, h)| h.to_digit(16)) else {
            break;
        };
        value = value.saturating_mul(16).saturating_add(digit);
        chars.next();
    }
    match chars.peek().map(|&(_, w)| w) {
        Some(' ' | '\t' | '\n' | '\x0c') => {
            chars.next();
        }
        Some('\r') => {
            chars.next();
            if chars.peek().is_some_and(|&(_, n)| n == '\n') {
                chars.next();
            }
        }
        _ => {}
    }
    char::from_u32(value)
        .filter(|&c| c != '\0')
        .unwrap_or('\u{FFFD}')
}

/// The name being read, to tell the url token (`url(` with no quote after
/// it) from a function or a block: only its first three code points are
/// kept, lower case, with whether it can be an ident at all (not after `#`
/// or `@`, not a number's unit).
#[derive(Default)]
struct NameRun {
    first: [char; 3],
    len: usize,
    ident: bool,
}

impl NameRun {
    fn push(&mut self, c: char, before: Option<char>) {
        if self.len == 0 {
            self.ident = !matches!(before, Some('#' | '@')) && !c.is_ascii_digit();
        }
        if let Some(slot) = self.first.get_mut(self.len) {
            *slot = c.to_ascii_lowercase();
        }
        self.len = self.len.saturating_add(1);
    }

    fn reset(&mut self) {
        self.len = 0;
    }

    fn is_url(&self) -> bool {
        self.ident && self.len == 3 && self.first == ['u', 'r', 'l']
    }
}

/// The declarations of a style, split where a browser's tokeniser ends them
/// (CSS Syntax 3 §4.3, §5.4), in one pass: the one splitter for every style
/// reader (#2459). A `;` splits only outside strings, unquoted urls, comments
/// and `(`, `[` or `{` blocks (#2463). A block closes only at its own closer;
/// another closer inside it, or one with no block, does nothing. A newline not
/// escaped ends a string as a bad one; a newline doesn't end a block. A
/// string, url or block still open at the end leaves the last declaration
/// open. Escapes are read as CSS reads them (hex digits and the whitespace
/// after them included), so an escaped quote, bracket or `;` is none of them.
/// `None` only when a slice can't be taken, which a valid `&str` never gives.
pub(super) fn split_declarations(style: &str) -> Option<Declarations<'_>> {
    let mut all = Vec::new();
    let mut bad = Vec::new();
    let mut is_bad = false;
    let mut start = 0;
    let mut quote: Option<char> = None;
    let mut in_url = false;
    let mut in_comment = false;
    let mut closers: Vec<char> = Vec::new();
    let mut too_deep = false;
    let mut name = NameRun::default();
    // The code point before this one, outside strings, urls and comments.
    let mut before: Option<char> = None;
    let mut chars = style.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if in_comment {
            if c == '*' && chars.peek().is_some_and(|&(_, n)| n == '/') {
                chars.next();
                in_comment = false;
            }
            continue;
        }
        if c == '\\' {
            let outside = quote.is_none() && !in_url;
            match chars.peek().map(|&(_, n)| n) {
                None => {}
                Some(n) if is_css_newline(n) => {
                    // In a string an escaped newline continues it; elsewhere
                    // the `\` is no escape, and the newline is read next.
                    if quote.is_some() {
                        chars.next();
                        if n == '\r' && chars.peek().is_some_and(|&(_, l)| l == '\n') {
                            chars.next();
                        }
                    } else if outside {
                        name.reset();
                    }
                }
                Some(_) => {
                    let code_point = consume_escape(&mut chars);
                    if outside {
                        name.push(code_point, before);
                    }
                }
            }
            if outside {
                before = Some('\\');
            }
            continue;
        }
        if in_url {
            // An unquoted url, good or bad, runs to its `)` or the end:
            // a quote, bracket or `;` in it is none of them.
            if c == ')' {
                in_url = false;
            }
            continue;
        }
        if let Some(open) = quote {
            if c == open {
                quote = None;
            } else if is_css_newline(c) {
                quote = None;
                is_bad = true;
            }
            continue;
        }
        let closer = match c {
            '(' => Some(')'),
            '[' => Some(']'),
            '{' => Some('}'),
            _ => None,
        };
        match (c, closer) {
            ('/', _) if chars.peek().is_some_and(|&(_, n)| n == '*') => {
                chars.next();
                in_comment = true;
                name.reset();
            }
            ('"' | '\'', _) => {
                quote = Some(c);
                name.reset();
            }
            ('(', _) if name.is_url() && !quote_follows(style, i) => {
                in_url = true;
                name.reset();
            }
            (_, Some(closer)) => {
                if closers.len() >= MAX_BLOCK_DEPTH {
                    too_deep = true;
                    break;
                }
                closers.push(closer);
                name.reset();
            }
            (')' | ']' | '}', _) => {
                if closers.last() == Some(&c) {
                    closers.pop();
                }
                name.reset();
            }
            (';', _) if closers.is_empty() => {
                all.push(style.get(start..i)?);
                bad.push(std::mem::take(&mut is_bad));
                start = i.saturating_add(1);
                name.reset();
            }
            _ if is_name_code_point(c) => name.push(c, before),
            _ => name.reset(),
        }
        before = Some(c);
    }
    all.push(style.get(start..)?);
    bad.push(is_bad);
    Some(Declarations {
        all,
        open: quote.is_some() || in_url || !closers.is_empty() || too_deep,
        bad,
    })
}

/// Whether the first code point after the CSS whitespace past the `(` at `i`
/// is a quote: then `url(` is a function holding a string, not the url
/// token (CSS Syntax 3 §4.3.4).
fn quote_follows(style: &str, i: usize) -> bool {
    let first = style
        .get(i.saturating_add(1)..)
        .unwrap_or_default()
        .trim_start_matches([' ', '\t', '\n', '\r', '\x0c'])
        .chars()
        .next();
    matches!(first, Some('"' | '\''))
}

/// [`split_declarations`], or, should it ever fail to slice, a split on every
/// `;` (the reading before #2459), for the readers that drop or size by
/// declaration: each piece is still checked on its own. Comments and blocks
/// are read by the splitter itself since #2463.
pub(super) fn split_or_plain(style: &str) -> Declarations<'_> {
    split_declarations(style).unwrap_or_else(|| {
        let all: Vec<&str> = style.split(';').collect();
        let bad = vec![false; all.len()];
        Declarations {
            all,
            open: false,
            bad,
        }
    })
}

/// The declarations of one inline style, the winning value per property:
/// the last one, unless an earlier one is `!important` and it isn't. One
/// lookup per declaration, so a huge style costs linear time. `None` when
/// the style can't be read (fail safe): one with a comment or a `{` block,
/// whose names and values this doesn't take apart, as before #2463 (a
/// comment inside `visibility:/**/visible` would hide the `visible`).
fn declarations(style: &str) -> Option<HashMap<String, (String, bool)>> {
    if style.contains("/*") || style.contains('{') {
        return None;
    }
    let mut out: HashMap<String, (String, bool)> = HashMap::new();
    for declaration in split_declarations(style)?.closed() {
        let Some((name, value)) = declaration.split_once(':') else {
            continue;
        };
        let name = css_trim(name).to_ascii_lowercase();
        let (value, important) = split_important(css_trim(value));
        let value = css_trim(value).to_ascii_lowercase();
        if name.is_empty() || value.is_empty() {
            continue;
        }
        if !matches!(out.get(&name), Some((_, true)) if !important) {
            out.insert(name, (value, important));
        }
    }
    Some(out)
}

/// Whether `value` is a zero length. `None` when it can't be read.
fn zero_length(value: &str) -> Option<bool> {
    let d = single(value)?;
    if !LENGTH_UNITS.contains(&d.unit.as_str()) {
        return None;
    }
    Some(d.value == 0.0)
}

/// How an element with this inline style is hidden, with all its content.
/// Only what certainly hides it counts; anything unreadable doesn't (fail safe).
pub(super) fn hides_element(element: &str, style: &str) -> Hiding {
    if element.eq_ignore_ascii_case("img") {
        return Hiding::No;
    }
    let Some(decls) = declarations(style) else {
        return Hiding::No;
    };
    let get = |name: &str| decls.get(name).map(|(v, _)| v.as_str());
    if get("display") == Some("none") {
        return Hiding::Yes;
    }
    // A table part or list item hidden any other way still holds its place:
    // removing it would shift the row's cells or renumber the list (#1197).
    let lower = element.to_ascii_lowercase();
    if PLACE_HOLDING_TAGS.contains(&lower.as_str()) {
        return Hiding::No;
    }
    // A browser takes a percentage and clamps below 0 to 0 (#1105).
    if get("opacity")
        .and_then(single)
        .is_some_and(|d| (d.unit.is_empty() || d.unit == "%") && d.value <= 0.0)
    {
        return Hiding::Yes;
    }
    if collapsed_box(element, get("display"), &get) {
        return Hiding::Yes;
    }
    if matches!(get("visibility"), Some("hidden" | "collapse")) {
        return Hiding::Visibility;
    }
    Hiding::No
}

/// Whether this inline style could make content visible inside an element
/// hidden by `visibility`: any `visibility` but `hidden` or `collapse`, or a
/// property name with a CSS escape, which this doesn't read (fail safe).
pub(super) fn may_unhide(style: &str) -> bool {
    let Some(decls) = declarations(style) else {
        // Unreadable, so it might (fail safe).
        return true;
    };
    decls.iter().any(|(name, (value, _))| {
        name.contains('\\')
            || (name == "visibility" && !matches!(value.as_str(), "hidden" | "collapse"))
    })
}

/// A block box held at zero height (or width) whose overflow is clipped, with
/// no padding on that axis.
fn collapsed_box<'a>(
    element: &str,
    display: Option<&str>,
    get: &dyn Fn(&str) -> Option<&'a str>,
) -> bool {
    let block = match display {
        None => BLOCK_TAGS.contains(&element.to_ascii_lowercase().as_str()),
        Some(d) => matches!(d, "block" | "inline-block" | "list-item" | "flow-root"),
    };
    if !block {
        return false;
    }
    // `overflow` is one value for both axes or `x y`; the longhands override it.
    let (mut x, mut y) = match get("overflow").map(|v| v.split_whitespace().collect::<Vec<_>>()) {
        Some(parts) => match parts.as_slice() {
            [both] => (Some(*both), Some(*both)),
            [x, y] => (Some(*x), Some(*y)),
            _ => (None, None),
        },
        None => (None, None),
    };
    if let Some(v) = get("overflow-x") {
        x = Some(v);
    }
    if let Some(v) = get("overflow-y") {
        y = Some(v);
    }
    let clipped = |v: Option<&str>| matches!(v, Some("hidden" | "clip"));
    // Absent, or certainly zero; anything else (unreadable too) isn't.
    let none_or_zero = |p: &str| match get(p) {
        None => true,
        Some(v) => zero_length(v) == Some(true),
    };
    // Overflow is clipped at the padding edge, so padding keeps content in
    // sight (the responsive `height:0;padding-bottom:56%` box). The shorthand
    // must be zero on every side.
    let no_padding = get("padding").is_none_or(|v| {
        v.split_whitespace()
            .all(|side| zero_length(side) == Some(true))
    });
    let zero = |p: &str| get(p).and_then(zero_length) == Some(true);
    // A minimum above zero wins over both the size and the maximum.
    let axis = |size: &str, max: &str, min: &str, pad: [&str; 2]| {
        none_or_zero(min) && pad.iter().all(|p| none_or_zero(p)) && (zero(size) || zero(max))
    };
    let height = || {
        axis(
            "height",
            "max-height",
            "min-height",
            ["padding-top", "padding-bottom"],
        )
    };
    let width = || {
        axis(
            "width",
            "max-width",
            "min-width",
            ["padding-left", "padding-right"],
        )
    };
    no_padding && ((clipped(y) && height()) || (clipped(x) && width()))
}

/// Which mark a tag carries, with its raw `style` value and the filtered style
/// after the mark.
fn mark_of<'a>(attrs: &[(&str, &'a str)]) -> Option<(Hiding, &'a str, &'a str)> {
    let (_, raw) = attrs.iter().find(|(name, _)| *name == "style")?;
    if let Some(rest) = raw.strip_prefix(VISIBILITY_MARK) {
        return Some((Hiding::Visibility, raw, rest));
    }
    raw.strip_prefix(HIDDEN_MARK)
        .map(|rest| (Hiding::Yes, *raw, rest))
}

/// The tag with its mark taken off: the filtered style, or no `style`.
fn unmarked(whole: &str, raw: &str, rest: &str) -> String {
    let kept = if rest.is_empty() {
        String::new()
    } else {
        format!(" style=\"{rest}\"")
    };
    whole.replacen(&format!(" style=\"{raw}\""), &kept, 1)
}

/// Removes every marked element, with its whole subtree, from ammonia's
/// canonical output: well formed, every non-void element closed, and `<`
/// escaped in text. Elements marked for `visibility` only go when
/// `drop_visibility`; otherwise they lose the mark and keep their style.
pub(super) fn drop_hidden(html: &str, drop_visibility: bool) -> String {
    if !html.contains(HIDDEN_MARK.trim_end()) {
        return html.to_owned();
    }
    let mut out = String::with_capacity(html.len());
    let mut pos = 0;
    // Elements open inside the subtree being removed; 0 when none is.
    let mut skipping: usize = 0;
    while let Some(rel) = html.get(pos..).and_then(|rest| rest.find('<')) {
        let lt = pos.saturating_add(rel);
        if skipping == 0 {
            out.push_str(html.get(pos..lt).unwrap_or_default());
        }
        if html.as_bytes().get(lt.saturating_add(1)) == Some(&b'/') {
            // A closing tag: `</name>`.
            let rest = html.get(lt..).unwrap_or_default();
            let len = rest.find('>').map_or(rest.len(), |gt| gt.saturating_add(1));
            pos = lt.saturating_add(len);
            if skipping > 0 {
                skipping = skipping.saturating_sub(1);
            } else {
                out.push_str(html.get(lt..pos).unwrap_or_default());
            }
            continue;
        }
        let Some(tag) = parse_tag(html, lt) else {
            // Every `<` in ammonia's output starts a tag; one this can't read
            // would throw the count off, so keep everything (fail safe).
            return unmark_all(html);
        };
        let whole = html.get(lt..tag.end).unwrap_or_default();
        pos = tag.end;
        let void = VOID_TAGS.iter().any(|v| tag.name.eq_ignore_ascii_case(v));
        let mark = mark_of(&tag.attrs);
        let drop = match mark {
            Some((Hiding::Visibility, ..)) => drop_visibility,
            Some(_) => true,
            None => false,
        };
        if skipping > 0 || drop {
            if !void {
                skipping = skipping.saturating_add(1);
            }
            continue;
        }
        match mark {
            Some((_, raw, rest)) => out.push_str(&unmarked(whole, raw, rest)),
            None => out.push_str(whole),
        }
    }
    if skipping > 0 {
        // Unbalanced, which ammonia's output never is: keep everything.
        return unmark_all(html);
    }
    out.push_str(html.get(pos..).unwrap_or_default());
    out
}

/// Every element kept, with the marks taken off: the output from before #1188.
fn unmark_all(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut pos = 0;
    while let Some(rel) = html.get(pos..).and_then(|rest| rest.find('<')) {
        let lt = pos.saturating_add(rel);
        out.push_str(html.get(pos..lt).unwrap_or_default());
        let Some(tag) = parse_tag(html, lt) else {
            out.push('<');
            pos = lt.saturating_add(1);
            continue;
        };
        let whole = html.get(lt..tag.end).unwrap_or_default();
        pos = tag.end;
        match mark_of(&tag.attrs) {
            Some((_, raw, rest)) => out.push_str(&unmarked(whole, raw, rest)),
            None => out.push_str(whole),
        }
    }
    out.push_str(html.get(pos..).unwrap_or_default());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_is_never_marked() {
        // Its own hiding styles go to the tracker check instead.
        assert_eq!(hides_element("img", "display:none"), Hiding::No);
        assert_eq!(hides_element("IMG", "visibility:hidden"), Hiding::No);
        assert_eq!(hides_element("div", "display:none"), Hiding::Yes);
        assert_eq!(
            hides_element("div", "visibility:hidden"),
            Hiding::Visibility
        );
    }

    #[test]
    fn a_semicolon_in_a_comment_or_string_hides_nothing() {
        // #1197 review: a browser reads these as one declaration, or skips a comment.
        for style in [
            "color:red;/*;display:none;*/",
            "font-family:\"a;display:none\"",
            "font-family:'a\\';display:none'",
            "color:red{display:none}",
        ] {
            assert_eq!(hides_element("div", style), Hiding::No, "{style}");
        }
        // An unreadable style may unhide (fail safe).
        assert!(may_unhide("color:red/*x*/"));
        // #2463: the splitter reads comments and `{` blocks now, but this
        // reader still doesn't take their declarations apart.
        assert!(may_unhide("visibility:/**/visible"));
        assert!(may_unhide("visibility/**/:visible"));
        assert!(may_unhide("a:{x};visibility:visible"));
        // Only CSS whitespace is trimmed: U+00A0 makes the value unknown.
        assert_eq!(hides_element("div", "display:\u{a0}none"), Hiding::No);
        assert_eq!(hides_element("div", "display:\tnone ;"), Hiding::Yes);
        assert_eq!(
            hides_element("div", "content:\";\";display:none"),
            Hiding::Yes
        );
    }

    #[test]
    fn a_table_part_or_list_item_goes_only_on_display_none() {
        // #1197 review: hidden any other way, it holds its place in the layout.
        for tag in [
            "td", "TH", "tr", "col", "colgroup", "tbody", "li", "caption",
        ] {
            assert_eq!(hides_element(tag, "opacity:0"), Hiding::No, "{tag}");
            assert_eq!(hides_element(tag, "visibility:hidden"), Hiding::No, "{tag}");
            assert_eq!(
                hides_element(tag, "display:block;max-height:0;overflow:hidden"),
                Hiding::No,
                "{tag}"
            );
            assert_eq!(hides_element(tag, "display:none"), Hiding::Yes, "{tag}");
        }
    }

    #[test]
    fn only_another_visibility_may_unhide() {
        assert!(may_unhide("visibility:visible"));
        assert!(may_unhide("color:red;VISIBILITY: inherit"));
        assert!(may_unhide("vis\\69 bility:visible"));
        assert!(!may_unhide("visibility:hidden;overflow:visible"));
        assert!(!may_unhide("color:red"));
    }

    #[test]
    fn many_declarations_parse_in_linear_time() {
        // #1188 self-review: one lookup per declaration, not a scan of the rest.
        let style: String = (0..200_000).map(|i| format!("p{i}:x;")).collect();
        let start = std::time::Instant::now();
        assert_eq!(hides_element("div", &style), Hiding::No);
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn drop_hidden_removes_the_whole_subtree_and_nothing_else() {
        let html = format!(
            "<p>a</p><div style=\"{HIDDEN_MARK}color:red\"><div><img src=\"x\"><br>b</div>c</div><p>d</p>"
        );
        assert_eq!(drop_hidden(&html, true), "<p>a</p><p>d</p>");
        // Two in a row, and a void one.
        let html = format!(
            "<span style=\"{HIDDEN_MARK}\">a</span><hr style=\"{HIDDEN_MARK}\"><span style=\"{HIDDEN_MARK}\">b</span>e"
        );
        assert_eq!(drop_hidden(&html, true), "e");
    }

    #[test]
    fn a_visibility_mark_goes_only_when_nothing_can_unhide() {
        let html = format!(
            "<div style=\"{VISIBILITY_MARK}color:red\">a</div><p style=\"{VISIBILITY_MARK}\">b</p>c"
        );
        assert_eq!(drop_hidden(&html, true), "c");
        assert_eq!(
            drop_hidden(&html, false),
            "<div style=\"color:red\">a</div><p>b</p>c"
        );
    }

    #[test]
    fn drop_hidden_keeps_everything_when_it_cant_read_the_output() {
        let plain = "<p title=\"a<b\">x &lt; y</p>";
        assert_eq!(drop_hidden(plain, true), plain);
        // Fail safe: an unclosed subtree is never taken to the end of the
        // message; every element stays, without its mark.
        let open = format!("<div style=\"{HIDDEN_MARK}color:red\">a<p>b</p>c");
        assert_eq!(
            drop_hidden(&open, true),
            "<div style=\"color:red\">a<p>b</p>c"
        );
        let unreadable = format!("<div style=\"{HIDDEN_MARK}\">a<1>b</div>c");
        assert_eq!(drop_hidden(&unreadable, true), "<div>a<1>b</div>c");
    }
}
