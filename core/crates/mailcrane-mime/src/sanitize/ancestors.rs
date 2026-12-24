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

use super::{
    css_number, dimension_px_at, hidden, holds_open, html_dimension, split_important, unescape,
};

/// What a child of one element inherits or resolves against.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Context {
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
    pub(super) const ROOT: Self = Self {
        font_px: 16.0,
        width_px: None,
        height_px: None,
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

/// The winning value among the declarations of `props`: the last one that
/// `read` accepts, unless an earlier accepted one is `!important` and it
/// isn't. An invalid value is dropped, as a browser drops it.
fn winner<T>(
    decls: &[Decl<'_>],
    props: &[&str],
    read: impl Fn(&str, &str) -> Option<T>,
) -> Option<T> {
    let mut best: Option<(T, bool)> = None;
    for d in decls.iter().filter(|d| props.contains(&d.prop.as_str())) {
        let Some(v) = read(&d.prop, d.value) else {
            continue;
        };
        if matches!(best, Some((_, true))) && !d.important {
            continue;
        }
        best = Some((v, d.important));
    }
    best.map(|(v, _)| v)
}

/// The context of an element with these attributes inside `parent`.
pub(super) fn context_of(attrs: &[(&str, &str)], parent: Context) -> Context {
    let attr = |name: &str| {
        attrs
            .iter()
            .find(|(n, _)| *n == name)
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

    let font_px = winner(&decls, &["font-size", "font"], |prop, v| {
        if prop == "font" {
            font_shorthand_size(v, parent.font_px)
        } else {
            font_size_of(v, parent.font_px)
        }
    })
    .map_or(parent.font_px, css_number::saturate);

    let held = |axis: &str| {
        let min = format!("min-{axis}");
        decls
            .iter()
            .any(|d| d.prop == min && holds_open(d.value, axis))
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
    // An HTML `width`/`height` attribute, which a style overrides.
    let attribute = |name: &str, of: Option<f32>| -> Option<f32> {
        let (n, percent) = html_dimension(&attr(name)?)?;
        if percent {
            of.map(|p| css_number::saturate(n * p / 100.0))
        } else {
            Some(n)
        }
    };
    let declared = |axis: &str, of: Option<f32>| {
        winner(&decls, &[axis], |_, v| length(v, of)).or_else(|| attribute(axis, of))
    };

    let max_width = winner(&decls, &["max-width"], |_, v| length(v, parent.width_px));
    let width_px = if held("width") {
        None
    } else {
        match declared("width", parent.width_px) {
            Some(w) => Some(max_width.map_or(w, |m| w.min(m))),
            None => match (parent.width_px, max_width) {
                (Some(p), Some(m)) => Some(p.min(m)),
                (p, m) => p.or(m),
            },
        }
    };
    let max_height = winner(&decls, &["max-height"], |_, v| length(v, parent.height_px));
    let height_px = if held("height") {
        None
    } else {
        declared("height", parent.height_px).map(|h| max_height.map_or(h, |m| h.min(m)))
    };

    Context {
        font_px,
        width_px,
        height_px,
    }
}

/// A `font-size` value in px for an element whose parent's font is
/// `parent_px`, or `None` for one a browser ignores or this doesn't read (the
/// parent's stands): a negative or unitless non-zero size, `calc()`, `var()`,
/// a global keyword, `smaller` and `larger`.
fn font_size_of(value: &str, parent_px: f32) -> Option<f32> {
    let value = value.trim().to_ascii_lowercase();
    if let Some(px) = keyword_px(&value) {
        return Some(px);
    }
    let d = css_number::single(&value)?;
    if d.value < 0.0 {
        return None;
    }
    match d.unit.as_str() {
        "" => (d.value == 0.0).then_some(0.0),
        "%" => Some(d.value * parent_px / 100.0),
        _ => dimension_px_at(&d, parent_px),
    }
}

/// The fixed font-size keywords at a 16 px medium (CSS Fonts 4 §2.5).
fn keyword_px(value: &str) -> Option<f32> {
    Some(match value {
        "xx-small" => 9.0,
        "x-small" => 10.0,
        "small" => 13.0,
        "medium" => 16.0,
        "large" => 18.0,
        "x-large" => 24.0,
        "xx-large" => 32.0,
        "xxx-large" => 48.0,
        _ => return None,
    })
}

/// The size in a `font` shorthand: the first length with a unit (or a bare
/// `0`) before any `/`; the weight is a bare number and the family follows.
pub(super) fn font_shorthand_size(value: &str, parent_px: f32) -> Option<f32> {
    let before_slash = value.split('/').next().unwrap_or_default();
    before_slash
        .split(css_number::is_css_space)
        .find_map(|token| {
            let d = css_number::single(token)?;
            (!d.unit.is_empty() || d.value == 0.0).then(|| font_size_of(token, parent_px))
        })
        .flatten()
        .or_else(|| {
            // A keyword size (`font:large serif`).
            before_slash
                .split(css_number::is_css_space)
                .find_map(|t| keyword_px(&t.to_ascii_lowercase()))
        })
}
