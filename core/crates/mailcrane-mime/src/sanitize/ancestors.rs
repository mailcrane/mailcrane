//! The elements an `<img>` sits in, for the tracker size check (#2932, #2933).
//!
//! `process_images` keeps a stack of the open elements. Each carries the
//! three things a child's size can depend on, resolved once when it opens, so
//! a deep tree is read in linear time and no image walks upward:
//!
//! - its font size in px (`em`, `ex` and `ch` are shares of it, and a
//!   `font-size:0` wrapper shrinks every `em` image inside it to nothing);
//! - the definite width a `%` width resolves against;
//! - the definite height a `%` height resolves against.
//!
//! Every number here is for "is this tiny?", so an unreadable value leaves
//! the parent's context alone and a box the browser would size differently
//! (a floated, positioned or inline wrapper) is read like any other sized
//! one. That can remove an image drawn at 2 px or less at most, which was
//! not visible anyway.

use super::visible::{font_attr_size, tracker_font_set, FontSet};
use super::{
    css_number, dimension_px_at, hidden, holds_open, html_dimension, split_important, unescape,
};

/// What a child of one element inherits or resolves against.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Context {
    /// The computed font size in px.
    pub(super) font_px: f32,
    /// The definite width in px a `%` width resolves against, if any. A
    /// wrapper with no width of its own passes its parent's on, since an
    /// auto-width block takes its parent's width.
    pub(super) width_px: Option<f32>,
    /// The definite height in px a `%` height resolves against. An auto-height
    /// element has none: the percentage then computes to `auto`, and the walk
    /// stops (CSS 2.1 §10.5).
    pub(super) height_px: Option<f32>,
}

impl Context {
    /// The root: the default 16 px font (a message can't set the root's), no
    /// definite size.
    pub(crate) const ROOT: Self = Self {
        font_px: 16.0,
        width_px: None,
        height_px: None,
    };

    /// Ancestors the reader can't be sure of: a huge font and a huge box, so
    /// only a size that is tiny whatever the ancestors are prices as tiny
    /// (an `em` or a `%` never does). The quote split prices images in it
    /// once its rough stack may differ from html5ever's (#2953 review).
    pub(crate) const UNSURE: Self = Self {
        font_px: 1.0e6,
        width_px: Some(1.0e6),
        height_px: Some(1.0e6),
    };
}

/// The open elements, innermost last.
#[derive(Debug, Default)]
pub(super) struct Stack {
    frames: Vec<(String, Context)>,
}

impl Stack {
    /// The context of the innermost open element, the root's with none.
    pub(super) fn top(&self) -> Context {
        self.frames.last().map_or(Context::ROOT, |(_, c)| *c)
    }

    pub(super) fn open(&mut self, name: &str, context: Context) {
        if !is_void(name) {
            self.frames.push((name.to_ascii_lowercase(), context));
        }
    }

    /// A close tag pops the innermost element when it is that one. ammonia's
    /// output is balanced, so this is always so; a stray close tag in a
    /// hand-built input is ignored, never an underflow, and costs no scan.
    pub(super) fn close(&mut self, name: &str) {
        if self
            .frames
            .last()
            .is_some_and(|(open, _)| open.eq_ignore_ascii_case(name))
        {
            self.frames.pop();
        }
    }
}

/// Elements with no close tag (HTML §13.1.2).
fn is_void(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

/// One declaration of an inline style.
struct Decl<'a> {
    prop: String,
    value: &'a str,
    important: bool,
}

/// The winning value among the declarations of `props`: the last one, unless
/// an earlier `!important` one beats it. `None` is no declaration at all;
/// `Some(None)` is a winner `read` can't price (`auto`, `calc()`, `inherit`, an
/// invalid value), which the caller must treat as unknown, never as absent:
/// an earlier tiny value must not show through it (#2941 review).
fn winner<T>(
    decls: &[Decl<'_>],
    props: &[&str],
    read: impl Fn(&str, &str) -> Option<T>,
) -> Option<Option<T>> {
    winning(decls, |d| {
        props
            .contains(&d.prop.as_str())
            .then(|| read(&d.prop, d.value))
    })
}

/// The cascade [`winner`] runs, over the declarations `read` takes (`Some`):
/// the last one, unless an earlier `!important` one beats it. A declaration
/// `read` skips (`None`) is one a browser drops, so it never wins.
fn winning<T>(decls: &[Decl<'_>], read: impl Fn(&Decl<'_>) -> Option<T>) -> Option<T> {
    let mut best: Option<(T, bool)> = None;
    for d in decls {
        if matches!(best, Some((_, true))) && !d.important {
            continue;
        }
        if let Some(v) = read(d) {
            best = Some((v, d.important));
        }
    }
    best.map(|(v, _)| v)
}

/// Elements whose `width` and `height` CSS ignores (inline boxes): a child's
/// `%` is measured against the block around them, so they pass the parent's
/// size through.
fn is_inline(name: &str) -> bool {
    matches!(
        name,
        "a" | "abbr"
            | "acronym"
            | "b"
            | "bdi"
            | "bdo"
            | "big"
            | "cite"
            | "code"
            | "dfn"
            | "em"
            | "font"
            | "i"
            | "kbd"
            | "label"
            | "mark"
            | "q"
            | "s"
            | "samp"
            | "small"
            | "span"
            | "strike"
            | "strong"
            | "sub"
            | "sup"
            | "time"
            | "tt"
            | "u"
            | "var"
    )
}

/// Table parts: a table grows past its cells' `width`, so no size here is
/// definite for a `%` child.
fn is_table_part(name: &str) -> bool {
    matches!(
        name,
        "table" | "thead" | "tbody" | "tfoot" | "tr" | "td" | "th" | "caption" | "col" | "colgroup"
    )
}

/// Elements whose own margin or padding narrows an auto-width box by the
/// browser's default styles.
fn has_default_inset(name: &str) -> bool {
    matches!(
        name,
        "blockquote" | "ul" | "ol" | "dd" | "menu" | "dir" | "fieldset" | "figure" | "body"
    )
}

/// Whether a declaration takes room inside or around the box in a way this
/// doesn't subtract: padding, border or margin that isn't zero, or that this
/// can't read. Then the content box is unknown, which is main's bound.
fn takes_room(decls: &[Decl<'_>]) -> bool {
    decls.iter().any(|d| {
        let boxy = ["padding", "border", "margin"]
            .iter()
            .any(|p| d.prop.starts_with(p));
        boxy && !d
            .value
            .split(css_number::is_css_space)
            .filter(|t| !t.is_empty())
            .all(|t| {
                matches!(t.to_ascii_lowercase().as_str(), "none" | "auto" | "hidden")
                    || css_number::single(t).is_some_and(|n| n.value == 0.0)
            })
    })
}

/// A box that is not an ordinary block in flow: shrink-to-fit or out of flow,
/// so its auto width isn't its parent's.
fn leaves_flow(decls: &[Decl<'_>]) -> bool {
    decls.iter().any(|d| match d.prop.as_str() {
        "display" => !matches!(
            d.value.trim().to_ascii_lowercase().as_str(),
            "block" | "list-item" | "flow-root"
        ),
        "float" => !d.value.trim().eq_ignore_ascii_case("none"),
        "position" => matches!(
            d.value.trim().to_ascii_lowercase().as_str(),
            "absolute" | "fixed"
        ),
        _ => false,
    })
}

/// The context of the element `name` with these attributes inside `parent`.
/// Where it can't tell a size, that size is unknown (`None`), and a `%` below
/// it is read as the check read it before this module (#2941 review).
pub(super) fn context_of(name: &str, attrs: &[(&str, &str)], parent: Context) -> Context {
    let name = name.to_ascii_lowercase();
    let attr = |n: &str| {
        attrs
            .iter()
            .find(|(k, _)| *k == n)
            .map(|(_, raw)| unescape(raw))
    };
    let style = attr("style").unwrap_or_default();
    // Split as the size check splits it (#2459, #2463).
    let closed = hidden::split_or_plain(&style).closed();
    let decls: Vec<Decl<'_>> = closed
        .iter()
        .filter_map(|d| d.split_once(':'))
        .map(|(prop, value)| {
            let (value, important) = split_important(value.trim());
            Decl {
                prop: prop.trim().to_ascii_lowercase(),
                value,
                important,
            }
        })
        .collect();

    // Read as the visible-text check reads it (#2945), but for a viewport unit
    // (#2939): `<font size>`, then the style's `font-size` and `font`, which
    // win over it.
    let font_px = match winning(&decls, |d| tracker_font_set(&d.prop, d.value)) {
        Some(FontSet::Size(size) | FontSet::AtLeast(size)) => {
            css_number::saturate(size.px(parent.font_px))
        }
        Some(FontSet::Parent) => parent.font_px,
        // Declared and not readable: the root's, as the check read it before.
        Some(FontSet::Unknown) => Context::ROOT.font_px,
        None => attr("size")
            .filter(|_| name == "font")
            .and_then(|s| font_attr_size(&s))
            .map_or(parent.font_px, |size| size.px(parent.font_px)),
    };

    // An inline box has no size of its own: its children measure against the
    // block around it.
    if is_inline(&name) {
        return Context { font_px, ..parent };
    }
    let unknown = Context {
        font_px,
        width_px: None,
        height_px: None,
    };
    if is_table_part(&name) || leaves_flow(&decls) || takes_room(&decls) {
        return unknown;
    }

    let held = |axis: &str| {
        let min = format!("min-{axis}");
        decls
            .iter()
            .any(|d| d.prop == min && holds_open(d.value, axis, font_px))
    };
    // A declared length in px, a `%` against the parent's definite size.
    let length = |v: &str, of: Option<f32>| -> Option<f32> {
        let d = css_number::single(v)?;
        if d.value < 0.0 {
            return None;
        }
        if d.unit == "%" {
            return of.map(|p| css_number::saturate(d.value * p / 100.0));
        }
        dimension_px_at(&d, font_px)
    };
    // `None`: nothing declared. `Some(None)`: declared and not readable.
    let declared = |axis: &str, of: Option<f32>| -> Option<Option<f32>> {
        match winner(&decls, &[axis], |_, v| length(v, of)) {
            Some(w) => Some(w),
            // The HTML attribute counts only where the style says nothing.
            None if name == "img" => {
                attr(axis)
                    .and_then(|a| html_dimension(&a))
                    .map(|(n, percent)| {
                        if percent {
                            of.map(|p| css_number::saturate(n * p / 100.0))
                        } else {
                            Some(n)
                        }
                    })
            }
            None => None,
        }
    };
    // The cap `max-` sets: nothing, a length, or unknown.
    let cap = |axis: &str, of: Option<f32>| -> Option<Option<f32>> {
        winner(&decls, &[axis], |_, v| length(v, of))
    };
    let capped = |size: Option<f32>, cap: Option<Option<f32>>| -> Option<f32> {
        match cap {
            None => size,
            Some(None) => None,
            Some(Some(m)) => size.map(|s| s.min(m)),
        }
    };

    let width_px = if held("width") {
        None
    } else {
        let max = cap("max-width", parent.width_px);
        match declared("width", parent.width_px) {
            Some(w) => capped(w, max),
            // Auto width: the parent's, less what a default style takes.
            None if has_default_inset(&name) => None,
            None => capped(parent.width_px, max).or_else(|| match max {
                Some(Some(m)) if parent.width_px.is_none() => Some(m),
                _ => None,
            }),
        }
    };
    let height_px = if held("height") {
        None
    } else {
        let max = cap("max-height", parent.height_px);
        // An auto height has no definite size.
        declared("height", parent.height_px).and_then(|h| capped(h, max))
    };

    Context {
        font_px,
        width_px,
        height_px,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(style: &str, parent: Context) -> Context {
        context_of("div", &[("style", style)], parent)
    }

    /// Hand-computed: 16 px root; `em` and `%` are shares of the parent's font.
    #[test]
    fn the_font_size_is_resolved_down_the_stack() {
        let root = Context::ROOT;
        assert_eq!(ctx("", root).font_px, 16.0);
        assert_eq!(ctx("font-size:0", root).font_px, 0.0);
        assert_eq!(ctx("font-size:10px", root).font_px, 10.0);
        assert_eq!(ctx("font-size:0.5em", root).font_px, 8.0);
        assert_eq!(ctx("font-size:50%", root).font_px, 8.0);
        let ten = ctx("font-size:10px", root);
        assert_eq!(ctx("font-size:2em", ten).font_px, 20.0);
        // An em chain under a zero font stays zero.
        let zero = ctx("font-size:0", root);
        assert_eq!(ctx("font-size:2em", zero).font_px, 0.0);
        assert_eq!(ctx("font-size:1e30em", zero).font_px, 0.0);
        // The last one wins. A value that may be valid but can't be priced makes the
        // font unknown, the root's: an earlier 0 never shows through it (#2941 review).
        assert_eq!(ctx("font-size:0;font-size:12px", root).font_px, 12.0);
        assert_eq!(ctx("font-size:0;font-size:calc(1px)", ten).font_px, 16.0);
        assert_eq!(ctx("font-size:0;font-size:2lh", ten).font_px, 16.0);
        // One no browser reads is dropped, as CSS drops it: the one before stands
        // (#2945 review).
        assert_eq!(ctx("font-size:0;font-size:-1px", root).font_px, 0.0);
        assert_eq!(ctx("font-size:0;font-size:12", root).font_px, 0.0);
        assert_eq!(ctx("font-size:abc", ten).font_px, 10.0);
        assert_eq!(
            ctx("font-size:0 !important;font-size:abc !important", ten).font_px,
            0.0
        );
        // A global keyword is the parent's font, as the visible-text check reads it (#2945).
        assert_eq!(ctx("font-size:inherit", ten).font_px, 10.0);
        assert_eq!(ctx("font:inherit", zero).font_px, 0.0);
        assert_eq!(ctx("font-size:unset", zero).font_px, 0.0);
        // `!important` beats a later plain one.
        assert_eq!(
            ctx("font-size:0 !important;font-size:12px", root).font_px,
            0.0
        );
        assert_eq!(ctx("FONT-SIZE : 0", root).font_px, 0.0);
        assert_eq!(ctx("font-size:large", root).font_px, 18.0);
        // The shorthand: the size before the `/`, not the weight or family.
        assert_eq!(ctx("font:bold 12px/1.5 serif", root).font_px, 12.0);
        assert_eq!(ctx("font:0px serif", root).font_px, 0.0);
        assert_eq!(ctx("font:700 italic 20px 'a/b'", root).font_px, 20.0);
        // #2945: a shorthand with no family is dropped, so it never wins.
        assert_eq!(ctx("font:0px", root).font_px, 16.0);
        assert_eq!(ctx("font-size:0;font:0px", root).font_px, 0.0);
        // Keywords relative to the parent.
        assert_eq!(ctx("font-size:smaller", ten).font_px, 10.0 * 0.83);
        assert_eq!(ctx("font-size:larger", ten).font_px, 12.0);
    }

    fn font(size: &str, style: &str, parent: Context) -> f32 {
        context_of("font", &[("size", size), ("style", style)], parent).font_px
    }

    /// #2945: `<font size>` sets the font as HTML's legacy table does, and a
    /// style beats it.
    #[test]
    fn a_font_element_size_sets_the_font() {
        let root = Context::ROOT;
        for (size, px) in [
            ("1", 10.0),
            ("2", 13.0),
            ("3", 16.0),
            ("4", 18.0),
            ("5", 24.0),
            ("6", 32.0),
            ("7", 48.0),
            ("+1", 18.0),
            ("-1", 13.0),
            ("7\u{a0}", 48.0),
            ("7x", 48.0),
            ("0", 10.0),
        ] {
            assert_eq!(font(size, "", root), px, "{size:?}");
        }
        // Not a number: the parent's.
        assert_eq!(font("x", "", root), 16.0);
        // The style wins, and a dropped shorthand doesn't.
        assert_eq!(font("7", "font-size:0", root), 0.0);
        assert_eq!(font("1", "font:0px", root), 10.0);
        assert_eq!(font("1", "font-size:inherit", root), 16.0);
        // Only `<font>` reads the attribute.
        assert_eq!(context_of("div", &[("size", "1")], root).font_px, 16.0);
    }

    /// Hand-computed definite sizes: a `%` of a `%`, an auto box passing the
    /// width on and stopping the height, `min-` and `max-`.
    #[test]
    fn the_definite_size_is_resolved_down_the_stack() {
        let root = Context::ROOT;
        let two = ctx("width:2px;height:2px", root);
        assert_eq!((two.width_px, two.height_px), (Some(2.0), Some(2.0)));
        let half = ctx("width:50%;height:50%", two);
        assert_eq!((half.width_px, half.height_px), (Some(1.0), Some(1.0)));
        // An auto box passes the width on and ends the height.
        let auto = ctx("", two);
        assert_eq!((auto.width_px, auto.height_px), (Some(2.0), None));
        // Nothing definite at the top: nothing below it is.
        let pct = ctx("width:100%;height:100%", root);
        assert_eq!((pct.width_px, pct.height_px), (None, None));
        // `max-width` caps the width; alone it is the bound.
        assert_eq!(ctx("width:600px;max-width:2px", root).width_px, Some(2.0));
        assert_eq!(ctx("max-width:2px", root).width_px, Some(2.0));
        assert_eq!(
            ctx("max-width:2px", ctx("width:1px", root)).width_px,
            Some(1.0)
        );
        // A `min-` that holds it open makes it not definite; a negative size is ignored.
        assert_eq!(ctx("width:2px;min-width:300px", root).width_px, None);
        assert_eq!(ctx("width:-2px", root).width_px, None);
        // Other units, `!important`, and em of the element's own font.
        assert_eq!(ctx("width:1pt", root).width_px, Some(4.0 / 3.0));
        assert_eq!(
            ctx("width:1in !important;width:2px", root).width_px,
            Some(96.0)
        );
        assert_eq!(ctx("font-size:10px;width:0.1em", root).width_px, Some(1.0));
        // An HTML attribute, overridden by a style.
        let img = context_of("img", &[("width", "2"), ("height", "2")], root);
        assert_eq!((img.width_px, img.height_px), (Some(2.0), Some(2.0)));
        let styled = context_of("img", &[("width", "2"), ("style", "width:9px")], root);
        assert_eq!(styled.width_px, Some(9.0));
        // A style that can't be priced hides the attribute too.
        let auto = context_of("img", &[("width", "2"), ("style", "width:auto")], root);
        assert_eq!(auto.width_px, None);
        // A table, its cells, a floated box and a box with padding have no definite size;
        // an inline box passes its parent's through.
        let two = ctx("width:2px;height:2px", root);
        for name in ["table", "td", "tr"] {
            let c = context_of(name, &[("width", "9")], two);
            assert_eq!((c.width_px, c.height_px), (None, None), "{name}");
        }
        assert_eq!(ctx("width:2px;float:left", root).width_px, None);
        assert_eq!(ctx("width:2px;padding:1px", root).width_px, None);
        assert_eq!(
            ctx("width:2px;padding:0;border:none", root).width_px,
            Some(2.0)
        );
        let span = context_of("span", &[("style", "width:100px")], two);
        assert_eq!((span.width_px, span.height_px), (Some(2.0), Some(2.0)));
        assert_eq!(context_of("blockquote", &[], two).width_px, None);
        // On a `div` the attribute is not a size.
        let div = context_of("div", &[("width", "2")], root);
        assert_eq!(div.width_px, None);
    }

    /// A stray close tag never underflows, and one for another element is ignored.
    #[test]
    fn a_stray_close_tag_pops_nothing() {
        let mut stack = Stack::default();
        stack.close("div");
        assert_eq!(stack.top(), Context::ROOT);
        let two = ctx("width:2px", Context::ROOT);
        stack.open("div", two);
        stack.open("br", Context::ROOT);
        stack.close("span");
        assert_eq!(stack.top(), two);
        stack.close("DIV");
        assert_eq!(stack.top(), Context::ROOT);
    }
}
