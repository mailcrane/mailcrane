//! List markers drawn as letters (#2295).
//!
//! A list item's marker is text a browser makes from the item's number,
//! text no text node holds, so the link-text check (#976) never reads it. In
//! an alphabetic style the number is spelled as letters (CSS Counter Styles 3
//! §6.1: `lower-alpha` is bijective base 26, so item 2431 is `com` and 36203
//! is `bank`), and in a Roman style as numerals (item 6 is `vi`, 30 `xxx`,
//! both top-level domains). #2294 keeps `ol start` and `li value` from 0 to
//! 99, but items without a number count up from the one before (HTML
//! §4.4.8: the ordinal value), so a long list still spells a word, and its
//! filler items can be hidden (`font-size:0`) and still count.
//!
//! So a list whose markers can pass what a style spells safely loses that
//! style and draws plain digits: the `ol type` attribute goes, and so does
//! every letter `list-style-type` declaration that styles its items. What a
//! style spells safely, at most: `lower-alpha` `ab` (28; 29 is `ac`, a
//! country code, and 93 `co`, 99 `cu`), `lower-roman` `v` (5; 6 is `vi`),
//! `lower-greek` one letter (24). Decimal markers spell no word and are left
//! alone.
//!
//! This runs on ammonia's output, before hidden subtrees go: a hidden item
//! has a number all the same, and once it's gone the browser's numbers are
//! lower, never higher. The numbers here are an upper bound of a browser's:
//! - every item counts for the nearest `ol` or `ul` around it, or, outside
//!   any, for one list holding them all, as a browser numbers list items
//!   that aren't in a list per parent; an `li` counts, and so does any
//!   element styled `display:list-item`;
//! - an item's number is the larger of its `value` and the number before
//!   plus one, so it never goes down (`reversed` isn't kept, policy.rs);
//! - a letter style set anywhere in a list applies to that list: a browser
//!   gives `ol` and `ul` their own `list-style-type` (HTML §15.3.8), so a
//!   style set outside a list never reaches the items inside it.
//!
//! Two linear passes, one counting and one rewriting the tags that name a
//! letter style; a stack of open elements bounded by the nesting limit. On
//! output that doesn't parse as expected, every letter style goes.

use std::borrow::Cow;

use super::{hidden, list_number, parse_tag, squash, unescape};

/// The highest number `lower-alpha` (and `upper-`, `-latin`) spells as no
/// top-level domain: `ab`.
const ALPHA_LIMIT: u32 = 28;
/// The same for `lower-roman` (and `upper-`): `v`.
const ROMAN_LIMIT: u32 = 5;
/// The same for `lower-greek`: one letter.
const GREEK_LIMIT: u32 = 24;

/// Elements with no end tag in the serialised output.
const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// The highest safe number of a `list-style-type` keyword, if it spells.
fn style_limit(keyword: &str) -> Option<u32> {
    match keyword {
        "lower-alpha" | "upper-alpha" | "lower-latin" | "upper-latin" => Some(ALPHA_LIMIT),
        "lower-roman" | "upper-roman" => Some(ROMAN_LIMIT),
        "lower-greek" => Some(GREEK_LIMIT),
        _ => None,
    }
}

/// The highest safe number of an `ol type` value. Only `1`, `a`, `A`, `i`
/// and `I` map to a style (HTML §15.3.8); any other value is read as the
/// strictest, so a parser reading it differently can't spell more.
fn type_limit(value: &str) -> Option<u32> {
    match value.trim() {
        "1" => None,
        "a" | "A" => Some(ALPHA_LIMIT),
        _ => Some(ROMAN_LIMIT),
    }
}

/// A declaration's name, lowercased, and its value squashed as
/// `keyword_allowed` reads it, without `!important`.
fn declaration(d: &str) -> Option<(String, String)> {
    let (name, value) = d.split_once(':')?;
    let value = squash(value);
    let value = value.strip_suffix("!important").unwrap_or(&value);
    Some((name.trim().to_ascii_lowercase(), value.to_owned()))
}

/// The safe limit of a letter `list-style-type` declaration.
fn letter_limit(d: &str) -> Option<u32> {
    declaration(d)
        .filter(|(name, _)| name == "list-style-type")
        .and_then(|(_, value)| style_limit(&value))
}

/// A style, hidden mark apart: the mark, and the declarations after it.
fn split_mark(style: &str) -> (&str, &str) {
    for mark in [hidden::VISIBILITY_MARK, hidden::HIDDEN_MARK] {
        if let Some(rest) = style.strip_prefix(mark) {
            return (mark, rest);
        }
    }
    ("", style)
}

/// A style's declarations, split as a browser splits them (#2459): a `;`
/// inside a quoted string doesn't end one. A style the splitter can't read
/// (never one the CSS filter kept) is split on every `;`, which can only find
/// more letter styles, never fewer.
fn pieces(declarations: &str) -> Vec<&str> {
    hidden::split_or_plain(declarations).all
}

/// What a `style` tells this pass: the element is a list item, and it names
/// a letter style.
fn read_style(style: &str) -> (bool, bool) {
    let (_, declarations) = split_mark(style);
    let mut item = false;
    let mut letters = false;
    for d in pieces(declarations) {
        item |= declaration(d).is_some_and(|(n, v)| n == "display" && v == "list-item");
        letters |= letter_limit(d).is_some();
    }
    (item, letters)
}

/// An attribute value escaped as the HTML serialiser escapes one.
fn escape_attr(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

/// One list's numbering.
struct List {
    /// The first item's number when it has no `value`.
    start: u32,
    /// The last item's number, the highest so far.
    last: Option<u32>,
}

impl List {
    fn count(&mut self, value: Option<u32>) {
        let next = self.last.map_or(self.start, |n| n.saturating_add(1));
        self.last = Some(value.map_or(next, |v| v.max(next)));
    }
}

/// A list number attribute as a browser reads it, below 0 as 0.
fn number(attrs: &[(&str, &str)], name: &str) -> Option<u32> {
    attrs
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .and_then(|(_, v)| list_number(&unescape(v)))
        .map(|n| u32::try_from(n).unwrap_or(0))
}

/// `html` with every letter list style that could spell past its limit
/// removed; `None` when nothing changes.
pub(super) fn limit_list_markers(html: &str) -> Option<String> {
    if !html.contains("list-style-type") && !html.contains(" type=") {
        return None;
    }
    // List 0 holds the items outside any `ol` or `ul`.
    let mut lists = vec![List {
        start: 1,
        last: None,
    }];
    // Open elements, and the list each one's content counts for.
    let mut stack: Vec<(&str, usize)> = Vec::new();
    // Tags naming a letter style: where each starts, its list, and the list
    // it is an item of, if it is one: an `ol` styled `display:list-item`
    // draws its own marker, numbered in the list around it (#2295
    // self-review).
    let mut lettered: Vec<(usize, usize, Option<usize>)> = Vec::new();
    let mut broken = false;
    let mut pos = 0;
    while let Some(rel) = html.get(pos..).and_then(|rest| rest.find('<')) {
        let lt = pos.saturating_add(rel);
        let Some(tag) = parse_tag(html, lt) else {
            let rest = html.get(lt..).unwrap_or_default();
            let Some(after) = rest.strip_prefix("</") else {
                // Text's `<` is escaped in the output: this isn't it.
                broken = true;
                pos = lt.saturating_add(1);
                continue;
            };
            let name: String = after
                .chars()
                .take_while(char::is_ascii_alphanumeric)
                .collect();
            match stack
                .iter()
                .rposition(|(n, _)| n.eq_ignore_ascii_case(&name))
            {
                Some(at) => {
                    broken |= at.saturating_add(1) != stack.len();
                    stack.truncate(at);
                }
                None => broken = true,
            }
            pos = lt.saturating_add(rest.find('>').map_or(rest.len(), |i| i.saturating_add(1)));
            continue;
        };
        pos = tag.end;
        let parent = stack.last().map_or(0, |(_, list)| *list);
        let is = |name: &str| tag.name.eq_ignore_ascii_case(name);
        let (styled_item, letters) = tag
            .attrs
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case("style"))
            .map_or((false, false), |(_, v)| read_style(&unescape(v)));
        let item = is("li") || styled_item;
        if item {
            if let Some(list) = lists.get_mut(parent) {
                list.count(number(&tag.attrs, "value"));
            }
        }
        let own = if is("ol") || is("ul") {
            lists.push(List {
                start: if is("ol") {
                    number(&tag.attrs, "start").unwrap_or(1)
                } else {
                    1
                },
                last: None,
            });
            lists.len().saturating_sub(1)
        } else {
            parent
        };
        let typed = is("ol")
            && tag
                .attrs
                .iter()
                .any(|(n, _)| n.eq_ignore_ascii_case("type"));
        if letters || typed {
            lettered.push((lt, own, item.then_some(parent)));
        }
        if !VOID.iter().any(|v| is(v)) {
            stack.push((tag.name, own));
        }
    }
    let highest = |list: usize| {
        if broken {
            u32::MAX
        } else {
            lists.get(list).and_then(|l| l.last).unwrap_or(0)
        }
    };
    let mut out = String::new();
    let mut copied = 0;
    for (lt, list, item_of) in lettered {
        let Some(tag) = parse_tag(html, lt) else {
            continue;
        };
        let max = highest(list).max(item_of.map_or(0, highest));
        let mut rebuilt = format!("<{}", tag.name);
        let mut changed = false;
        for (name, raw) in &tag.attrs {
            let value = if tag.name.eq_ignore_ascii_case("ol") && name.eq_ignore_ascii_case("type")
            {
                if type_limit(&unescape(raw)).is_some_and(|limit| max > limit) {
                    changed = true;
                    continue;
                }
                Cow::Borrowed(*raw)
            } else if name.eq_ignore_ascii_case("style") {
                let style = unescape(raw);
                let (mark, declarations) = split_mark(&style);
                let all = pieces(declarations);
                let count = all.len();
                let kept: Vec<&str> = all
                    .into_iter()
                    .filter(|d| !letter_limit(d).is_some_and(|limit| max > limit))
                    .collect();
                if kept.len() == count {
                    Cow::Borrowed(*raw)
                } else {
                    changed = true;
                    let kept = kept.join(";");
                    if mark.is_empty() && kept.trim().is_empty() {
                        continue;
                    }
                    Cow::Owned(escape_attr(&format!("{mark}{kept}")))
                }
            } else {
                Cow::Borrowed(*raw)
            };
            rebuilt.push(' ');
            rebuilt.push_str(name);
            rebuilt.push_str("=\"");
            rebuilt.push_str(&value);
            rebuilt.push('"');
        }
        if !changed {
            continue;
        }
        rebuilt.push('>');
        out.push_str(html.get(copied..lt).unwrap_or_default());
        out.push_str(&rebuilt);
        copied = tag.end;
    }
    if copied == 0 {
        return None;
    }
    out.push_str(html.get(copied..).unwrap_or_default());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_count_saturates() {
        let mut list = List {
            start: u32::MAX - 1,
            last: None,
        };
        for _ in 0..3 {
            list.count(None);
        }
        assert_eq!(list.last, Some(u32::MAX));
        list.count(Some(5));
        assert_eq!(list.last, Some(u32::MAX));
    }

    #[test]
    fn output_that_does_not_nest_drops_every_letter_style() {
        let html = "<ol type=\"a\"><li>x</li></b></ol>";
        let out = limit_list_markers(html);
        assert_eq!(out.as_deref(), Some("<ol><li>x</li></b></ol>"));
        assert_eq!(limit_list_markers("<ol type=\"a\"><li>x</li></ol>"), None);
    }

    /// #2459: a `;` inside a quoted string doesn't end a declaration, so a
    /// letter style written inside a font name is no letter style, and the
    /// style is left as it is; a real one beside the string still goes.
    #[test]
    fn a_letter_style_inside_a_string_is_not_read() {
        let items = "<li>x</li>".repeat(30);
        let quoted =
            format!("<ol style=\"font-family:'a;list-style-type:lower-roman;b'\">{items}</ol>");
        assert_eq!(limit_list_markers(&quoted), None);
        let real =
            format!("<ol style=\"font-family:'a;b';list-style-type:lower-roman\">{items}</ol>");
        assert_eq!(
            limit_list_markers(&real),
            Some(format!("<ol style=\"font-family:'a;b'\">{items}</ol>"))
        );
    }

    /// #2463: a `;` inside a `(` block doesn't end a declaration either, so
    /// the block is kept whole when the letter style beside it goes.
    #[test]
    fn a_block_is_kept_whole() {
        let items = "<li>x</li>".repeat(30);
        let html = format!("<ol style=\"a:x(;);list-style-type:lower-roman\">{items}</ol>");
        assert_eq!(
            limit_list_markers(&html),
            Some(format!("<ol style=\"a:x(;)\">{items}</ol>"))
        );
    }
}
