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
//! In ammonia's attribute filter, such an element's `style` becomes
//! [`HIDDEN_MARK`], a value with no `:` that [`super::filter_style`] never
//! produces, so message HTML can't forge it. The second stage
//! ([`drop_hidden`]) then removes each marked element and its subtree from the
//! canonical output, before the image stage, so nothing inside it is fetched,
//! blocked or counted. A tag that isn't on the allow-list never reaches the
//! attribute filter (ammonia keeps only its content), so it isn't seen.
//!
//! **Fail safe:** anything this can't read (a value it can't parse, a display
//! it doesn't know) counts as not hidden, which is the behaviour from before.
//! An `<img>` is never marked: its own hiding styles go to the tracker check.

use super::css_number::single;
use super::{parse_tag, split_important};

/// The `style` value that marks a hidden element. It has no `:`, so no
/// filtered style can equal it.
pub(super) const HIDDEN_MARK: &str = "mailcrane-hidden";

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

/// The declarations of one inline style, the winning value per property:
/// the last one, unless an earlier one is `!important` and it isn't.
fn declarations(style: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String, bool)> = Vec::new();
    for declaration in style.split(';') {
        let Some((name, value)) = declaration.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        let (value, important) = split_important(value.trim());
        let value = value.trim().to_ascii_lowercase();
        if name.is_empty() || value.is_empty() {
            continue;
        }
        match out.iter_mut().find(|(n, _, _)| *n == name) {
            Some(slot) if important || !slot.2 => *slot = (name, value, important),
            Some(_) => {}
            None => out.push((name, value, important)),
        }
    }
    out.into_iter().map(|(n, v, _)| (n, v)).collect()
}

/// Whether `value` is a zero length. `None` when it can't be read.
fn zero_length(value: &str) -> Option<bool> {
    let d = single(value)?;
    if !LENGTH_UNITS.contains(&d.unit.as_str()) {
        return None;
    }
    Some(d.value == 0.0)
}

/// Whether an element with this inline style is hidden, with all its content.
/// Only what certainly hides it counts; anything unreadable doesn't (fail safe).
pub(super) fn hides_element(element: &str, style: &str) -> bool {
    if element.eq_ignore_ascii_case("img") {
        return false;
    }
    let decls = declarations(style);
    let get = |name: &str| {
        decls
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    };
    if get("display") == Some("none") {
        return true;
    }
    // A descendant can set `visibility:visible` again, but the CSS filter strips
    // `visibility` everywhere, so in this output it could only be unhidden.
    if matches!(get("visibility"), Some("hidden" | "collapse")) {
        return true;
    }
    // Outlook's own way to hide a preheader.
    if get("mso-hide") == Some("all") {
        return true;
    }
    // A browser takes a percentage and clamps below 0 to 0 (#1105).
    if get("opacity")
        .and_then(single)
        .is_some_and(|d| (d.unit.is_empty() || d.unit == "%") && d.value <= 0.0)
    {
        return true;
    }
    collapsed_box(element, get("display"), &get)
}

/// A block box held at zero height (or width) whose overflow is clipped.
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
    let axis = |size: &str, max: &str, min: &str| {
        // A minimum above zero wins over both; an unreadable one counts as above.
        let min_zero = match get(min) {
            None => true,
            Some(v) => zero_length(v) == Some(true),
        };
        let zero = |p: &str| get(p).and_then(zero_length) == Some(true);
        min_zero && (zero(size) || zero(max))
    };
    (clipped(y) && axis("height", "max-height", "min-height"))
        || (clipped(x) && axis("width", "max-width", "min-width"))
}

/// Removes every element marked [`HIDDEN_MARK`], with its whole subtree,
/// from ammonia's canonical output: well formed, every non-void element
/// closed, and `<` escaped in text.
pub(super) fn drop_hidden(html: &str) -> String {
    if !html.contains(HIDDEN_MARK) {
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
            if skipping == 0 {
                out.push('<');
            }
            pos = lt.saturating_add(1);
            continue;
        };
        let whole = html.get(lt..tag.end).unwrap_or_default();
        pos = tag.end;
        let void = VOID_TAGS.iter().any(|v| tag.name.eq_ignore_ascii_case(v));
        let marked = tag
            .attrs
            .iter()
            .any(|(name, raw)| *name == "style" && *raw == HIDDEN_MARK);
        if skipping > 0 || marked {
            if !void {
                skipping = skipping.saturating_add(1);
            }
            continue;
        }
        out.push_str(whole);
    }
    if skipping > 0 {
        // Unbalanced, which ammonia's output never is: keep everything (fail
        // safe). The marks left behind are styles a browser ignores.
        return html.to_owned();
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
        assert!(!hides_element("img", "display:none"));
        assert!(!hides_element("IMG", "visibility:hidden"));
        assert!(hides_element("div", "display:none"));
    }

    #[test]
    fn drop_hidden_removes_the_whole_subtree_and_nothing_else() {
        let html = format!(
            "<p>a</p><div style=\"{HIDDEN_MARK}\"><div><img src=\"x\"><br>b</div>c</div><p>d</p>"
        );
        assert_eq!(drop_hidden(&html), "<p>a</p><p>d</p>");
        // Two in a row, and a void one.
        let html = format!(
            "<span style=\"{HIDDEN_MARK}\">a</span><hr style=\"{HIDDEN_MARK}\"><span style=\"{HIDDEN_MARK}\">b</span>e"
        );
        assert_eq!(drop_hidden(&html), "e");
    }

    #[test]
    fn drop_hidden_keeps_everything_without_a_mark_or_when_unbalanced() {
        let plain = "<p title=\"a<b\">x &lt; y</p>";
        assert_eq!(drop_hidden(plain), plain);
        // Fail safe: an unclosed subtree is never taken to the end of the message.
        let open = format!("<div style=\"{HIDDEN_MARK}\">a<p>b</p>c");
        assert_eq!(drop_hidden(&open), open);
    }
}
