//! What text a reader actually sees (#976), so the link check compares the
//! visible text of a link and not characters hidden inside it.
//!
//! The sanitised HTML is well formed, so a stack of open elements, each with
//! the inline styles that matter, gives every piece of text its inherited
//! style. Text is left out when it can't be seen:
//!
//! - a font smaller than 4.8px (0.3 of the default 16px), from `font-size`,
//!   `font` or `<font size>`, computed down the stack;
//! - a transparent colour, or a colour that looks like the background behind
//!   it (its own, the nearest ancestor's `background-color`, `background` or
//!   `bgcolor`, or the white page);
//! - letters collapsed by `letter-spacing` at or below -3px or -0.3em;
//! - a first line pushed out by `text-indent` at or beyond 100px or 5em;
//! - content moved out of sight by `vertical-align` or a negative margin of
//!   100px or 5em or more, or pushed right or down past `MAX_REACHABLE_PX`
//!   (#1114, #1123), where nobody scrolls, by its element's or an ancestor's
//!   left or top margin, padding or border (top only on a block-level box, a
//!   border only with a style that draws it), `line-height` (also in `font`)
//!   or `border-spacing` (on a table), the last valid declaration that sets
//!   each (a shorthand or `inherit` included; `!important` ones after the
//!   others), at its own element's font (`em`; a unitless line height at the
//!   largest font it is inherited down to), the largest plausible viewport
//!   (`vw`) and a `%` of what it is a share of, as the sanitiser reads it.
//!
//! Whitespace has a lower bar, since a space the reader can't see joins the
//! words on either side. It is also dropped in a font under 8px, under any
//! negative `letter-spacing` or `word-spacing`, inside an element with a
//! negative margin, and just before (or after) an element whose negative
//! left (or right) margin pulls its neighbour over it. Dropping a space can
//! only join two words, which never hides a host from the check.
//!
//! This is a model of a browser, not a browser: it can't know every default
//! style, cascade or dark-mode rendering. So the check never relies on it
//! alone. The link text also carries the full text, every character as
//! written, and core warns if either names another site (#990 self-review).
//! Text this wrongly calls hidden is still in the full text; text it wrongly
//! calls visible is in both, as it was before #976.
//!
//! `CAN_HIDE` and `CANT_HIDE` classify every allowed property, and a test
//! fails if the allow-list gains one that's in neither list.

use std::borrow::Cow;

use super::colour::{parse_colour, parse_legacy_colour, Paint, Rgba, Role};
use super::css_number::{components, is_css_space, saturate, trim_css, Component, Dimension};
use super::{blank_in_link_text, hidden, invisible_in_link_text, split_important};

/// Elements that never have content or a closing tag.
const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// Elements that start a new line: text either side of them is separate.
const BLOCK: &[&str] = &[
    "address",
    "blockquote",
    "caption",
    "center",
    "dd",
    "div",
    "dl",
    "dt",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "li",
    "ol",
    "p",
    "pre",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
];

/// Properties [`Frame::read_style`] reads because they can hide text.
#[cfg(test)]
const CAN_HIDE: &[&str] = &[
    "font",
    "font-size",
    "color",
    "background-color",
    "background",
    "letter-spacing",
    "word-spacing",
    "text-indent",
    "vertical-align",
    "margin",
    "margin-left",
    "margin-right",
    // Far right or down (#1123).
    "margin-top",
    "padding",
    "padding-top",
    "padding-left",
    "border",
    "border-top",
    "border-left",
    "border-width",
    "border-spacing",
    "line-height",
];

/// Allowed properties that can't hide text, with the reason in a word:
/// sizes and overflow leave text spilling out visibly (`overflow` is never
/// `hidden` or `clip`); `display` is never `none`; the rest only shape or
/// align text that stays drawn. A right or bottom margin, padding or border,
/// and a size, move only what follows (#1118 review), which the sanitiser
/// caps (`pulls_out_of_reach`; #1123).
#[cfg(test)]
const CANT_HIDE: &[&str] = &[
    "font-family",
    "font-style",
    "font-variant",
    "font-weight",
    "text-align",
    "text-decoration",
    "text-transform",
    "white-space",
    "direction",
    "margin-bottom",
    "padding-right",
    "padding-bottom",
    "border-right",
    "border-bottom",
    "border-color",
    "border-style",
    "border-radius",
    "border-collapse",
    "width",
    "height",
    "min-width",
    "max-width",
    "min-height",
    "max-height",
    // Keyword only, draws a symbol (#2267).
    "list-style-type",
    "table-layout",
    "display",
    "float",
    "clear",
    "box-sizing",
    "overflow",
    "overflow-x",
    "overflow-y",
    "word-break",
    "overflow-wrap",
];

/// The default font size, in px.
const DEFAULT_FONT_PX: f32 = 16.0;
/// Text in a font smaller than this can't be read.
const TINY_FONT_PX: f32 = 4.8;
/// A space in a font smaller than this is too narrow to see.
const NARROW_SPACE_FONT_PX: f32 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Len {
    Px(f32),
    Em(f32),
    /// Of the containing block's width, taken as a phone's 400px.
    Percent(f32),
}

impl Len {
    fn px(self, font_px: f32) -> f32 {
        // Saturated: a clamped `f32::MAX` length mustn't become infinite or
        // NaN here (#1105).
        saturate(match self {
            Self::Px(p) => p,
            Self::Em(e) => e * font_px,
            Self::Percent(p) => p * 4.0,
        })
    }

    fn em(self, font_px: f32) -> f32 {
        let px = self.px(font_px);
        match self {
            Self::Em(e) => e,
            _ if font_px > 0.0 => px / font_px,
            _ => px,
        }
    }

    /// At or beyond 100px or 5em away, in either direction.
    fn far(self, font_px: f32) -> bool {
        self.px(font_px).abs() >= 100.0 || self.em(font_px).abs() >= 5.0
    }
}

/// A length: a number with a unit, a percentage, or a bare 0. The number is
/// read by the one CSS tokenizer (`css_number`, CSS Syntax §4.3; #1037), so
/// `0e0px` is 0px and `0-9999px` isn't one length.
fn parse_len(v: &str) -> Option<Len> {
    len_of(&super::css_number::single(v)?)
}

/// The length a number and unit stand for: the one unit table (#1095).
fn len_of(d: &Dimension) -> Option<Len> {
    let n = d.value;
    let len = match d.unit.as_str() {
        "" if n == 0.0 => Some(Len::Px(0.0)),
        "%" => Some(Len::Percent(n)),
        "px" => Some(Len::Px(n)),
        "pt" => Some(Len::Px(n * 4.0 / 3.0)),
        "pc" => Some(Len::Px(n * 16.0)),
        "in" => Some(Len::Px(n * 96.0)),
        "cm" => Some(Len::Px(n * 96.0 / 2.54)),
        "mm" => Some(Len::Px(n * 96.0 / 25.4)),
        "q" => Some(Len::Px(n * 96.0 / 101.6)),
        "em" => Some(Len::Em(n)),
        "ex" | "ch" => Some(Len::Em(n / 2.0)),
        "rem" => Some(Len::Px(n * DEFAULT_FONT_PX)),
        // A phone's viewport: 1vw or 1vh is about 4px.
        "vw" | "vh" | "vmin" | "vmax" => Some(Len::Px(n * 4.0)),
        _ => None,
    };
    // A clamped number times a unit's factor stays finite (#1105).
    len.map(|l| match l {
        Len::Px(p) => Len::Px(saturate(p)),
        Len::Em(e) => Len::Em(saturate(e)),
        Len::Percent(p) => Len::Percent(saturate(p)),
    })
}

/// A font size, as an element's own declaration or `<font size>` gives it.
/// The tracker size check (`ancestors`) reads it here too, so the two never
/// disagree on a font (#2945).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum FontSize {
    Px(f32),
    /// A multiple of the parent's size (`em`, `%`, `smaller`).
    Times(f32),
}

impl FontSize {
    /// In px, for an element whose parent's font is `parent_px`.
    pub(super) fn px(self, parent_px: f32) -> f32 {
        match self {
            Self::Px(p) => p,
            Self::Times(t) => saturate(parent_px * t),
        }
    }
}

/// What one `font-size` or `font` declaration does to the font size (#2945).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum FontSet {
    /// Sets this size.
    Size(FontSize),
    /// Takes the parent's: `inherit`, `unset`, `revert`, `math`.
    Parent,
    /// Sets one at least this big, by the tracker check's lower bounds:
    /// `cap` and `ic` at half an `em`, `rcap`, `ric`, `rex` and `rch` at half
    /// the 16 px root. Right for "is this image tiny?", wrong for "is this
    /// text too small to read?" (`0.5ic` is about 8 px, not 4), so the
    /// visible-text check leaves the size as it was (#2945 review).
    AtLeast(FontSize),
    /// Sets one this can't read but a browser may: `calc()`, `var()`, a
    /// non-zero length in a unit with no price here (`2lh`), a system font
    /// (`font:caption`).
    Unknown,
}

/// The font size one declaration sets, read the one way the visible-text
/// check and the tracker size check share (#2945). `None` when it sets none:
/// another property, a `font` shorthand a browser drops (`font:0px` with
/// no family, `font:100 serif` with no size), or a `font-size` no browser
/// reads (a negative size, a non-zero number with no unit, a word that is no
/// keyword), which CSS drops so the declaration before it stands (CSS Syntax
/// 3 §8: an invalid declaration is ignored; #2945 review).
pub(super) fn font_set(name: &str, value: &str) -> Option<FontSet> {
    let value = trim_css(value).to_ascii_lowercase();
    if !matches!(name, "font-size" | "font") {
        return None;
    }
    match font_global(&value) {
        Some(Some(size)) => return Some(FontSet::Size(size)),
        Some(None) => return Some(FontSet::Parent),
        None => {}
    }
    if name == "font-size" {
        return size_set(&value);
    }
    // A shorthand a browser keeps sets its size even when the size has no
    // exact price here (`font:0.01cap serif`, #2952 review): the visible-text
    // check's `font()` drops those, so read the shape again with any size a
    // browser may read.
    match font_parts(&value, |size| size_set(size).is_some()) {
        (Declared::Kept(_), Some(size)) => size_set(&size),
        (Declared::Kept(_), None) => Some(FontSet::Unknown),
        _ => None,
    }
}

/// What one `font-size` value sets, by [`font_set`]'s rules: `None` for a
/// value no browser reads.
fn size_set(value: &str) -> Option<FontSet> {
    if let Some(size) = parse_font_size(value) {
        Some(FontSet::Size(size))
    } else if invalid_font_size(value) {
        None
    } else if let Some(size) = font_size_bound(value) {
        Some(FontSet::AtLeast(size))
    } else {
        Some(FontSet::Unknown)
    }
}

/// [`font_set`] as the tracker size check reads it (#2939): a size in a
/// viewport unit, in `font-size` or the `font` shorthand, is at least its
/// share of the 320 px viewport the check prices every viewport unit at. The
/// visible-text check keeps its own reading (`len_of`: a plain `vw` at 4 px,
/// a prefixed one unknown).
pub(super) fn tracker_font_set(name: &str, value: &str) -> Option<FontSet> {
    let set = font_set(name, value)?;
    let viewport = |word: &str| {
        super::css_number::single(word)
            .filter(|d| d.value >= 0.0 && super::is_viewport_unit(&d.unit))
            .and_then(|d| super::dimension_px_at(&d, DEFAULT_FONT_PX))
    };
    let value = trim_css(value).to_ascii_lowercase();
    let px = match (name, set) {
        ("font-size", _) => viewport(&value),
        // The shorthand's size is its first word that reads as one, as
        // `font_shorthand_size` finds it.
        ("font", FontSet::Size(_) | FontSet::Unknown) => value
            .split(is_css_space)
            .filter(|word| !word.is_empty())
            .filter_map(|word| word.split('/').next())
            .find_map(|word| {
                viewport(word)
                    .map(Some)
                    .or_else(|| parse_font_size(word).map(|_| None))
            })
            .flatten(),
        _ => None,
    };
    Some(px.map_or(set, |px| FontSet::AtLeast(FontSize::Px(px))))
}

/// A `font-size` value [`parse_font_size`] can't read that no browser reads
/// either: a negative number, a non-zero number with no unit, a number in a
/// unit that is no CSS length (`1foo`, #2952 review), or an identifier that
/// is no keyword. A length in a unit with no price here (`2lh`), a function,
/// or a vendor keyword (`-moz-foo`: Chromium has its own, #2952 review) may
/// be valid, so it isn't one.
fn invalid_font_size(value: &str) -> bool {
    match super::css_number::single(value) {
        Some(d) => {
            let zero = super::css_number::Dimension {
                value: 0.0,
                unit: d.unit.clone(),
            };
            d.value < 0.0
                || d.unit.is_empty()
                || super::dimension_px_at(&zero, DEFAULT_FONT_PX).is_none()
        }
        // Not one number: a function, a vendor keyword, or nothing a browser
        // reads (a keyword parse_font_size lacks, `0\u{a0}`).
        None => {
            !(value.contains('(')
                || value.starts_with('-')
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
        }
    }
}

/// A `font-size` value. Percentages go through `parse_len` like every other
/// length (#1096): `1 %` and `5.%` aren't sizes. A zero in any length unit
/// the tracker check knows (`0lh`, `0svw`, `0cap`) is 0 (#2945).
fn parse_font_size(v: &str) -> Option<FontSize> {
    let v = trim_css(v);
    let keyword = match v {
        "xx-small" => Some(FontSize::Px(9.0)),
        "x-small" => Some(FontSize::Px(10.0)),
        "small" => Some(FontSize::Px(13.0)),
        "medium" => Some(FontSize::Px(16.0)),
        "large" => Some(FontSize::Px(18.0)),
        "x-large" => Some(FontSize::Px(24.0)),
        "xx-large" => Some(FontSize::Px(32.0)),
        // Chromium's name for it, which the WebView reads (#2952 review).
        "xxx-large" | "-webkit-xxx-large" => Some(FontSize::Px(48.0)),
        "smaller" => Some(FontSize::Times(0.83)),
        "larger" => Some(FontSize::Times(1.2)),
        _ => None,
    };
    keyword.or_else(|| {
        // A negative size is invalid: a browser drops it and keeps the inherited
        // size (#1114). `-0` is 0, which is valid.
        let d = super::css_number::single(v)?;
        len_of(&d)
            .map(|l| match l {
                Len::Px(p) => FontSize::Px(p),
                Len::Em(e) => FontSize::Times(e),
                Len::Percent(p) => FontSize::Times(p / 100.0),
            })
            .or_else(|| {
                (d.value == 0.0 && super::dimension_px_at(&d, DEFAULT_FONT_PX).is_some())
                    .then_some(FontSize::Px(0.0))
            })
            .filter(|s| match s {
                FontSize::Px(n) | FontSize::Times(n) => *n >= 0.0,
            })
    })
}

/// A lower bound for a `font-size` in a unit [`parse_font_size`] has no
/// exact price for, as the tracker check prices it ([`FontSet::AtLeast`]).
fn font_size_bound(v: &str) -> Option<FontSize> {
    let d = super::css_number::single(v)?;
    let size = match d.unit.as_str() {
        "cap" | "ic" => FontSize::Times(saturate(d.value / 2.0)),
        "rcap" | "ric" | "rex" | "rch" => {
            FontSize::Px(super::dimension_px_at(&d, DEFAULT_FONT_PX)?)
        }
        _ => return None,
    };
    match size {
        FontSize::Px(n) | FontSize::Times(n) if n >= 0.0 => Some(size),
        _ => None,
    }
}

/// `font-size` or `font` set to a global keyword (#1748 review): the
/// parent's size (`None`) for `inherit`, and for `unset` and `revert` too, as
/// the size is inherited, and for `math`, outside MathML; `medium` for
/// `initial`. The outer `None`: not a
/// global keyword.
fn font_global(value: &str) -> Option<Option<FontSize>> {
    match value {
        "inherit" | "unset" | "revert" | "revert-layer" | "math" => Some(None),
        "initial" => Some(Some(FontSize::Px(DEFAULT_FONT_PX))),
        _ => None,
    }
}

/// The `background` words (CSS Backgrounds 3 §2: image, repeat style,
/// attachment, position; Backgrounds 4 §2.1: the `text` clip, which
/// Chromium reads in the shorthand) the sanitiser keeps, letters only, that make a
/// valid shorthand naming no colour (#2406). [`background_shorthand`] reads
/// them; the tests check each one alone.
#[cfg(test)]
const BACKGROUND_WORDS: &[&str] = &[
    "none", "repeat", "space", "round", "scroll", "fixed", "local", "left", "right", "top",
    "bottom", "center", "text",
];

/// The colour a `background` shorthand sets (CSS Backgrounds 3 §3.10):
/// `Some(None)` for a valid one naming no colour (transparent), `None` for
/// an invalid one, which a browser drops whole (#2406). The sanitiser keeps
/// only letter words here, so each part is one of [`BACKGROUND_WORDS`] or a
/// colour keyword: at most one image (`none`), colour, attachment and clip
/// (`text`; the box words that also set it have a hyphen), one
/// repeat style of one or two adjacent words, and one position of one or
/// two adjacent words, not both horizontal nor both vertical.
fn background_shorthand(value: &str) -> Option<Option<Paint>> {
    #[derive(PartialEq)]
    enum Part {
        Image,
        Repeat,
        Attachment,
        Clip,
        Position,
        Colour,
    }
    let words: Vec<&str> = value
        .split(is_css_space)
        .filter(|w| !w.is_empty())
        .collect();
    let mut colour = None;
    let mut seen: Vec<Part> = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let word = words[i];
        let part = match word {
            "none" => Part::Image,
            "repeat" | "space" | "round" => Part::Repeat,
            "scroll" | "fixed" | "local" => Part::Attachment,
            "text" => Part::Clip,
            "left" | "right" | "top" | "bottom" | "center" => Part::Position,
            _ => {
                colour = Some(parse_colour(word)?);
                Part::Colour
            }
        };
        if seen.contains(&part) {
            return None;
        }
        // A repeat style or a position takes the next word of its kind too.
        let next = words.get(i + 1).copied();
        match (&part, next) {
            (Part::Repeat, Some("repeat" | "space" | "round")) => i += 1,
            (Part::Position, Some(second @ ("left" | "right" | "top" | "bottom" | "center"))) => {
                let side = |w: &str| match w {
                    "left" | "right" => 1,
                    "top" | "bottom" => 2,
                    _ => 0,
                };
                if side(word) != 0 && side(word) == side(second) {
                    return None;
                }
                i += 1;
            }
            _ => {}
        }
        seen.push(part);
        i += 1;
    }
    // A colour clipped to the text is painted only under the glyphs, which
    // the text is drawn over: around them what is behind shows through.
    if seen.contains(&Part::Clip) {
        return Some(None);
    }
    Some(colour)
}

/// A CSS-wide keyword (CSS Cascade 4 §7.3): `Some(true)` for `initial`,
/// `Some(false)` for the ones that inherit or roll back, `None` otherwise.
fn css_wide(value: &str) -> Option<bool> {
    match value {
        "initial" => Some(true),
        "inherit" | "unset" | "revert" | "revert-layer" => Some(false),
        _ => None,
    }
}

/// The `<font size>` attribute, by HTML's rules for parsing a legacy font
/// size (HTML §15.3.4; #1100 review): leading ASCII whitespace skipped, an
/// optional `+` or `-` (relative to 3), the digits, and whatever follows
/// ignored, clamped to 1 to 7. So `7&nbsp;` and `7x` are 7, and `+1` is 4.
pub(super) fn font_attr_size(v: &str) -> Option<FontSize> {
    let v = v.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let (sign, rest) = match v.as_bytes().first() {
        Some(b'+') => (1, v.get(1..)?),
        Some(b'-') => (-1, v.get(1..)?),
        _ => (0, v),
    };
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    let n: i64 = rest.get(..end)?.get(..end.min(6))?.parse().ok()?;
    let size = match sign {
        1 => 3 + n,
        -1 => 3 - n,
        _ => n,
    }
    .clamp(1, 7);
    let px = match size {
        1 => 10.0,
        2 => 13.0,
        3 => 16.0,
        4 => 18.0,
        5 => 24.0,
        6 => 32.0,
        _ => 48.0,
    };
    Some(FontSize::Px(px))
}

/// The left and right values of a `margin` shorthand: 1 to 4 sides, each a
/// length or `auto` (`None` here), split as the tokenizer splits them, so
/// `0-9999px` is two sides (#1095). Anything else in it, or 0 or more than
/// 4 sides, and a browser drops the declaration: `(None, None)`.
fn margin_sides(v: &str) -> (Option<Len>, Option<Len>) {
    let Some(components) = components(v, &[]) else {
        return (None, None);
    };
    let mut parts: Vec<Option<Len>> = Vec::with_capacity(4);
    for c in &components {
        let side = match c {
            Component::Dimension(d) => match len_of(d) {
                Some(len) => Some(len),
                None => return (None, None),
            },
            Component::Ident(word) if word == "auto" => None,
            _ => return (None, None),
        };
        parts.push(side);
    }
    match parts.as_slice() {
        [all] => (*all, *all),
        [_, lr] | [_, lr, _] => (*lr, *lr),
        [_, right, _, left] => (*left, *right),
        _ => (None, None),
    }
}

/// Where a length moves an element's own text (#1123).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    /// Right, inline: a left margin, padding or border.
    Left,
    /// Down: a top margin, padding or border, which moves nothing on a
    /// plain inline element.
    Top,
    /// Down, between table cells: `border-spacing`, only on a table.
    Table,
    /// Down the line: `line-height`.
    Line,
}

/// One length that moves an element's own text (#1123), under the longhand
/// it sets (`padding-left` for the left side of `padding`), so a later
/// declaration of that longhand or of a shorthand that resets it replaces it.
#[derive(Clone, Debug)]
struct Offset {
    longhand: &'static str,
    side: Side,
    reach: super::Reach,
}

/// A length's longhand, side and reach.
type OwnOffset = (&'static str, Side, super::Reach);

/// What a browser makes of one declaration, for the offsets that move an
/// element's own text (#1123, #1716 self-review).
#[derive(Debug)]
enum Declared {
    /// It keeps it: these lengths replace every longhand the property sets.
    Kept(Vec<OwnOffset>),
    /// `inherit`: each longhand it sets takes the parent's value.
    Inherit,
    /// It drops it, so it replaces nothing. Only what this reads as surely
    /// valid is kept: taking a dropped declaration as kept would let it
    /// clear a length past reach.
    Dropped,
    /// A browser may keep it, but this can't tell (a border with a colour
    /// this doesn't read, such as `currentcolor`): its lengths count, but it
    /// replaces nothing, so it can push text out of reach but never bring it
    /// back (#1744 self-review).
    Unsure(Vec<OwnOffset>),
}

/// A global keyword: `inherit` (see [`Declared::Inherit`]), or one that
/// sets the initial value here (`unset` and `revert` too: of these
/// properties only `line-height` and `border-spacing` are inherited; the
/// parent's frame already counts a line height, and [`declared`] reads
/// these two as `inherit` on `border-spacing`; a browser's own margins are
/// small).
fn global_keyword(value: &str) -> Option<Declared> {
    match value {
        "inherit" => Some(Declared::Inherit),
        "initial" | "unset" | "revert" | "revert-layer" => Some(Declared::Kept(Vec::new())),
        _ => None,
    }
}

/// A length a browser keeps: a number with a unit it knows (`%` only where
/// `percent`, negative only where `negative`), or a bare 0, as in standards
/// mode, where every shown message is (`<!DOCTYPE html>`).
fn length(c: &Component, percent: bool, negative: bool) -> Option<Dimension> {
    let Component::Dimension(d) = c else {
        return None;
    };
    let known = match d.unit.as_str() {
        "" => d.value == 0.0,
        "%" => percent,
        _ => super::reach_px(d, DEFAULT_FONT_PX, DEFAULT_FONT_PX).is_some(),
    };
    (known && (negative || d.value >= 0.0)).then(|| d.clone())
}

/// Whether a component is one of `keywords`.
fn keyword(c: &Component, keywords: &[&str]) -> bool {
    matches!(c, Component::Ident(s) if keywords.contains(&s.as_str()))
}

/// The border width keywords.
const WIDTH_KEYWORDS: &[&str] = &["thin", "medium", "thick"];

/// `border-style`'s keywords.
const BORDER_STYLES: &[&str] = &[
    "none", "hidden", "dotted", "dashed", "solid", "double", "groove", "ridge", "inset", "outset",
];

/// The words of a value split at CSS whitespace outside brackets and
/// strings, so `rgb(0, 0, 0)` and `"Univers LT"` are one each.
fn words(value: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut quote, mut start) = (0usize, None, None);
    for (i, c) in value.char_indices() {
        let split = quote.is_none() && depth == 0 && is_css_space(c);
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => depth = depth.saturating_sub(1),
            _ => {}
        }
        if split {
            if let Some(s) = start.take() {
                out.extend(value.get(s..i));
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        out.extend(value.get(s..));
    }
    out
}

/// How a browser reads one declaration (lowercase name and value, without
/// `!important`), for the lengths that move the element's own text right or
/// down (#1123): the top and left sides of `margin`, `padding` and
/// `border-width` (by CSS's 1-to-4-value rule), the width in `border`,
/// `border-top` and `border-left`, `margin-top`, `margin-left`,
/// `padding-top`, `padding-left`, `line-height`, also in `font`, and
/// `border-spacing`. Each length goes under the longhand it sets
/// (`padding-left` for the left side of `padding`). A positive
/// `letter-spacing` or `word-spacing` moves only what follows the first
/// letter or word, so it's not one (#1716 review).
///
/// The value must be one the property takes, as a browser checks it (#1716
/// self-review): `padding-left:0 0` or `font:16px` (no family) is dropped
/// and replaces nothing. That also bounds the lengths kept per element.
fn declared(name: &str, value: &str) -> Declared {
    if resets(name).is_empty() {
        return Declared::Dropped;
    }
    if let Some(global) = global_keyword(value) {
        // `border-spacing` is inherited, so `unset` and `revert` take the
        // parent's (#1744 self-review).
        if name == "border-spacing" && matches!(value, "unset" | "revert" | "revert-layer") {
            return Declared::Inherit;
        }
        return global;
    }
    let kept = |v: Option<Vec<OwnOffset>>| v.map_or(Declared::Dropped, Declared::Kept);
    let one = |longhand, side, percent, negative, keywords: &[&str]| {
        kept(components(value, &[]).and_then(|c| {
            match c.as_slice() {
                [c] if keyword(c, keywords) => Some(Vec::new()),
                [c] => length(c, percent, negative)
                    .map(|d| vec![(longhand, side, super::Reach::offset(d))]),
                _ => None,
            }
        }))
    };
    match name {
        "margin" => box_sides(value, ["margin-top", "margin-left"], true, true, &["auto"]),
        "padding" => box_sides(value, ["padding-top", "padding-left"], true, false, &[]),
        "border-width" => box_sides(
            value,
            ["border-top-width", "border-left-width"],
            false,
            false,
            WIDTH_KEYWORDS,
        ),
        "margin-top" => one("margin-top", Side::Top, true, true, &["auto"]),
        "margin-left" => one("margin-left", Side::Left, true, true, &["auto"]),
        "padding-top" => one("padding-top", Side::Top, true, false, &[]),
        "padding-left" => one("padding-left", Side::Left, true, false, &[]),
        "border-top" => border(value, &["border-top-width"]),
        "border-left" => border(value, &["border-left-width"]),
        "border" => border(value, &["border-top-width", "border-left-width"]),
        "border-spacing" => kept(components(value, &[]).and_then(|c| {
            match c.as_slice() {
                [_] | [_, _] => c
                    .iter()
                    .map(|c| {
                        length(c, false, false)
                            .map(|d| ("border-spacing", Side::Table, super::Reach::offset(d)))
                    })
                    .collect(),
                _ => None,
            }
        })),
        "line-height" => kept(components(value, &[]).and_then(|c| match c.as_slice() {
            [c] if keyword(c, &["normal"]) => Some(Vec::new()),
            [c] => line_height(c).map(|r| vec![("line-height", Side::Line, r)]),
            _ => None,
        })),
        "font" => font(value),
        _ => Declared::Dropped,
    }
}

/// A line height a browser keeps: a number (a multiple of the font), a
/// length or a percentage, none negative.
fn line_height(c: &Component) -> Option<super::Reach> {
    match c {
        Component::Dimension(d) if d.unit.is_empty() && d.value >= 0.0 => {
            Some(super::Reach::line_height(d.clone()))
        }
        c => length(c, true, false).map(super::Reach::line_height),
    }
}

/// The top and left sides of a box shorthand: 1 to 4 sides, each a length
/// or one of `keywords`, under the `longhands` they set.
fn box_sides(
    value: &str,
    longhands: [&'static str; 2],
    percent: bool,
    negative: bool,
    keywords: &[&str],
) -> Declared {
    let Some(parts) = components(value, &[]) else {
        return Declared::Dropped;
    };
    // `Some(None)` is a keyword side, `None` an invalid one.
    let sides: Option<Vec<Option<Dimension>>> = parts
        .iter()
        .map(|c| {
            if keyword(c, keywords) {
                Some(None)
            } else {
                length(c, percent, negative).map(Some)
            }
        })
        .collect();
    let (top, left) = match sides.as_deref() {
        Some([all]) => (all.clone(), all.clone()),
        Some([top, left] | [top, left, _] | [top, _, _, left]) => (top.clone(), left.clone()),
        _ => return Declared::Dropped,
    };
    let reach =
        |longhand, side, d: Option<Dimension>| d.map(|d| (longhand, side, super::Reach::offset(d)));
    Declared::Kept(
        reach(longhands[0], Side::Top, top)
            .into_iter()
            .chain(reach(longhands[1], Side::Left, left))
            .collect(),
    )
}

/// `border`, `border-top` or `border-left`: 1 to 3 words, at most one
/// width, one style and one colour, in any order; the width under each of
/// `longhands`. One this doesn't read whole (a colour it doesn't know, or
/// words written together, `solid#000`) is [`Declared::Unsure`] with every
/// length in it (#1744 self-review).
fn border(value: &str, longhands: &[&'static str]) -> Declared {
    let unsure = || {
        Declared::Unsure(
            loose_words(value)
                .filter_map(|w| {
                    let d = super::css_number::single(w)?;
                    length(&Component::Dimension(d), false, false)
                })
                .flat_map(|d| {
                    longhands
                        .iter()
                        .map(move |&l| (l, border_side(l), super::Reach::offset(d.clone())))
                })
                .collect(),
        )
    };
    let words = words(value);
    if words.is_empty() || words.len() > 3 {
        return unsure();
    }
    let (mut width, mut style, mut colour) = (None, false, false);
    for word in &words {
        let single = components(word, &[]).and_then(|p| match p.as_slice() {
            [c] => Some(c.clone()),
            _ => None,
        });
        let is = |keywords| single.as_ref().is_some_and(|c| keyword(c, keywords));
        let as_length = single.as_ref().and_then(|c| length(c, false, false));
        if width.is_none() && is(WIDTH_KEYWORDS) {
            width = Some(None);
        } else if width.is_none() && as_length.is_some() {
            width = Some(as_length);
        } else if !style && is(BORDER_STYLES) {
            style = true;
        } else if !colour && parse_colour(word).is_some() {
            colour = true;
        } else {
            return unsure();
        }
    }
    Declared::Kept(match width.flatten() {
        Some(d) => longhands
            .iter()
            .map(|&l| (l, border_side(l), super::Reach::offset(d.clone())))
            .collect(),
        None => Vec::new(),
    })
}

/// The side a border width longhand moves text from.
fn border_side(longhand: &str) -> Side {
    if longhand == "border-top-width" {
        Side::Top
    } else {
        Side::Left
    }
}

/// The value's words split at anything but a name or number character, so
/// `2em rgb(0,0,0)solid` gives `2em`, `rgb`, `0`, ... and `solid`: for
/// reading a value this can't parse whole (see [`Declared::Unsure`]).
fn loose_words(value: &str) -> impl Iterator<Item = &str> {
    value
        .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+' | '%' | '_')))
        .filter(|w| !w.is_empty())
}

/// What a word before the size in `font` sets: its style (0), variant
/// (1), weight (2) or stretch (3); `normal` may stand for any of them.
/// None when it can't come before the size.
fn font_prefix(word: &str) -> Option<Option<usize>> {
    Some(match word {
        "normal" => None,
        "italic" | "oblique" => Some(0),
        "small-caps" => Some(1),
        "bold" | "bolder" | "lighter" => Some(2),
        "ultra-condensed" | "extra-condensed" | "condensed" | "semi-condensed"
        | "semi-expanded" | "expanded" | "extra-expanded" | "ultra-expanded" => Some(3),
        w if super::css_number::single(w)
            .is_some_and(|d| d.unit.is_empty() && (1.0..=1000.0).contains(&d.value)) =>
        {
            Some(2)
        }
        _ => return None,
    })
}

/// The angle `oblique` may take in `font` (CSS Fonts 4): -90deg to 90deg.
fn oblique_angle(word: &str) -> bool {
    super::css_number::single(word).is_some_and(|d| {
        let deg = match d.unit.as_str() {
            "deg" => d.value,
            "grad" => d.value * 0.9,
            "rad" => d.value.to_degrees(),
            "turn" => d.value * 360.0,
            _ => return false,
        };
        (-90.0..=90.0).contains(&deg)
    })
}

/// A `font-family` list a browser keeps: names split by commas, each a
/// quoted string or one or more identifiers (`"Univers LT"`, `Times New
/// Roman`, `serif`), and not a number (`1`, `a 1px`).
fn font_family(value: &str) -> bool {
    let mut names = Vec::new();
    let (mut quote, mut start) = (None, 0);
    for (i, c) in value.char_indices() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, ',') => {
                names.extend(value.get(start..i));
                start = i + 1;
            }
            _ => {}
        }
    }
    if quote.is_some() {
        return false;
    }
    names.extend(value.get(start..));
    names.iter().all(|name| {
        let name = trim_css(name);
        let quoted = |q: char| {
            name.len() >= 2
                && name.starts_with(q)
                && name.ends_with(q)
                && name
                    .get(1..name.len() - 1)
                    .is_some_and(|inner| !inner.contains(q))
        };
        quoted('"') || quoted('\'') || components(name, &[]).is_some_and(|c| family_words(&c))
    })
}

/// Words a browser never takes unquoted in a family name (CSS Fonts 4 §2.1;
/// #1748 review): the CSS-wide keywords, and `default`, reserved.
const RESERVED_FAMILY_WORDS: &[&str] = &[
    "inherit",
    "initial",
    "unset",
    "revert",
    "revert-layer",
    "default",
];

/// The generic families (CSS Fonts 4 §2.1.1), a name only on their own.
///
/// The ones Blink reads as generic (Android's WebView shows the mail):
/// `ui-serif`, `emoji`, `fangsong` and the like are ordinary names there.
const GENERIC_FAMILIES: &[&str] = &[
    "serif",
    "sans-serif",
    "cursive",
    "fantasy",
    "monospace",
    "system-ui",
    "math",
    "-webkit-body",
    "-webkit-pictograph",
];

/// An unquoted family name a browser keeps, as Blink reads it: one or more
/// identifiers; a reserved word not as the whole name (`inherit`, but `a
/// inherit` is a name), and a generic family not as the first word of a
/// longer one (`serif a`: the generic is read, then `a` is left over).
fn family_words(words: &[Component]) -> bool {
    let is = |w: &Component, list: &[&str]| match w {
        Component::Ident(s) => list.iter().any(|k| s.eq_ignore_ascii_case(k)),
        _ => false,
    };
    let allowed = match words {
        [] => false,
        [one] => !is(one, RESERVED_FAMILY_WORDS),
        [first, ..] => !is(first, GENERIC_FAMILIES),
    };
    allowed && words.iter().all(|w| matches!(w, Component::Ident(_)))
}

/// The system fonts, which set `font` whole (the line height to `normal`).
const SYSTEM_FONTS: &[&str] = &[
    "caption",
    "icon",
    "menu",
    "message-box",
    "small-caption",
    "status-bar",
];

/// `font`: up to 4 style, variant, weight and stretch words, each kind at
/// most once (`normal` for any), `oblique` with an optional angle, a size,
/// an optional `/line-height`, then a family list (#1744 self-review). It
/// resets the line height, to `normal` when it names none.
fn font(value: &str) -> Declared {
    font_parts(value, |size| parse_font_size(size).is_some()).0
}

/// [`font`], with the sizes it accepts given by `size_ok`, and the size word
/// it read (`None` for a system font).
fn font_parts(value: &str, size_ok: impl Fn(&str) -> bool) -> (Declared, Option<String>) {
    if SYSTEM_FONTS.contains(&value) {
        return (Declared::Kept(Vec::new()), None);
    }
    // `12px / 2 a` is `12px/2 a`.
    let mut joined = String::with_capacity(value.len());
    for word in words(value) {
        if !joined.is_empty() && !joined.ends_with('/') && !word.starts_with('/') {
            joined.push(' ');
        }
        joined.push_str(word);
    }
    let words = words(&joined);
    let (mut at, mut prefixes, mut seen) = (0, 0, [false; 4]);
    while let Some(kind) = words.get(at).and_then(|w| font_prefix(w)) {
        prefixes += 1;
        if prefixes > 4 {
            return (Declared::Dropped, None);
        }
        if let Some(kind) = kind {
            if seen.get(kind).copied().unwrap_or(true) {
                return (Declared::Dropped, None);
            }
            if let Some(slot) = seen.get_mut(kind) {
                *slot = true;
            }
        }
        let oblique = words.get(at) == Some(&"oblique");
        at += 1;
        if oblique && words.get(at).is_some_and(|w| oblique_angle(w)) {
            at += 1;
        }
    }
    let Some(&size_word) = words.get(at) else {
        return (Declared::Dropped, None);
    };
    let (size, line) = match size_word.split_once('/') {
        Some((size, line)) => (size, Some(line)),
        None => (size_word, None),
    };
    let family = words.get(at + 1..).unwrap_or_default().join(" ");
    if family.is_empty() || !font_family(&family) || !size_ok(size) {
        return (Declared::Dropped, None);
    }
    let line = match line {
        None => None,
        Some(line) => match components(line, &[]).as_deref() {
            Some([c]) if keyword(c, &["normal"]) => None,
            Some([c]) => match line_height(c) {
                Some(r) => Some(r),
                None => return (Declared::Dropped, None),
            },
            _ => return (Declared::Dropped, None),
        },
    };
    (
        Declared::Kept(
            line.map(|r| ("line-height", Side::Line, r))
                .into_iter()
                .collect(),
        ),
        Some(size.to_owned()),
    )
}

/// The longhands of [`declared`] a declaration of `name` sets, all of them
/// even when its value names no length (`margin-left:auto`, `font` without
/// a line height, which resets it to `normal`; #1716 review).
fn resets(name: &str) -> &'static [&'static str] {
    match name {
        "margin" => &["margin-top", "margin-left"],
        "padding" => &["padding-top", "padding-left"],
        "border-width" | "border" => &["border-top-width", "border-left-width"],
        "margin-top" => &["margin-top"],
        "padding-top" => &["padding-top"],
        "border-top" => &["border-top-width"],
        "margin-left" => &["margin-left"],
        "padding-left" => &["padding-left"],
        "border-left" => &["border-left-width"],
        "border-spacing" => &["border-spacing"],
        "line-height" | "font" => &["line-height"],
        _ => &[],
    }
}

/// The top and left values of a 1-to-4-value box shorthand, each read by
/// `read`; none when it isn't one.
fn top_and_left_of<T: Clone>(
    v: &str,
    read: impl Fn(&Component) -> Option<T>,
) -> (Option<T>, Option<T>) {
    let Some(components) = components(v, &[]) else {
        return (None, None);
    };
    let sides: Vec<Option<T>> = components.iter().map(read).collect();
    match sides.as_slice() {
        [all] => (all.clone(), all.clone()),
        [top, left] | [top, left, _] | [top, _, _, left] => (top.clone(), left.clone()),
        _ => (None, None),
    }
}

/// One open element and the inline styles of its that matter here.
#[derive(Debug, Default)]
struct Frame {
    name: String,
    font: Option<FontSize>,
    /// Its own text colour, when it sets one (never [`Paint::Current`]: on
    /// `color` that inherits, so it is `None`).
    color: Option<Paint>,
    /// `<a href>`, which the WebView's UA rule `a:-webkit-any-link { color:
    /// -webkit-link }` draws in the link colour (#2408): with no own colour,
    /// that colour, not the inherited one.
    link: bool,
    /// Its last `color` declaration was `inherit`, `unset` or
    /// `currentcolor`: the parent's colour, even on a link (#2408), where
    /// `revert` is the UA rule's link colour.
    color_from_parent: bool,
    /// Its own background colour; [`Paint::Current`] is its text colour,
    /// and [`Paint::FromCurrent`] is computed from it, in
    /// [`Visibility::look`].
    background: Option<Paint>,
    letter_spacing: Option<Len>,
    word_spacing: Option<Len>,
    text_indent: Option<Len>,
    vertical_align: Option<Len>,
    margin_left: Option<Len>,
    margin_right: Option<Len>,
    /// Lengths that move this element's own text right or down (#1123): the
    /// left and top sides of its margin, padding and border, `line-height`
    /// and `border-spacing`. A later declaration that sets the same longhand
    /// replaces an earlier one's (#1716 review).
    reach: Vec<Offset>,
    /// Whether the top and left borders have a style that draws them (not
    /// `none`, the default, or `hidden`): a border without one is 0 wide
    /// (#1716 review).
    border_drawn: [bool; 2],
    /// Its `display`, the last one declared.
    display: Option<String>,
    /// `float:left|right`: block-level whatever its `display` (#1716 review),
    /// and beside what's around it.
    floated: bool,
    /// It sets the direction: a `dir` attribute or a `direction`
    /// declaration (#2303), so its text may be drawn in an order other than
    /// the source's.
    sets_direction: bool,
    /// The direction it sets, when it names one: `Some(true)` for `rtl` (and
    /// `dir="auto"`, which may resolve to it), `Some(false)` for `ltr`.
    own_rtl: Option<bool>,
    /// It isolates what it holds from the text around it: a `dir`
    /// attribute of any value (the HTML UA stylesheet gives `[dir]`
    /// `unicode-bidi: isolate`, HTML §15.3.5; #2303 review). An isolate is
    /// one neutral in the paragraph around it (UAX #9 BD8, N1), so an invisible
    /// right-to-left mark beside it draws it right to left, even when it is
    /// `ltr` among left-to-right text.
    isolates: bool,
    /// Its direction, inherited down the stack and set when the frame is
    /// pushed: right to left, or may be.
    rtl: bool,
    /// The highest place in the stack, at or below this frame, of a frame
    /// that draws what it holds out of source order (#2303): floated, setting
    /// a direction, an isolate, an inline-block, or a table box among
    /// right-to-left text or inside an inline box. Set when the frame is pushed, so the question "has one opened
    /// since this depth?" is O(1).
    nearest_reorder: Option<usize>,
    /// The font size here, in px, inherited down the stack and set when the
    /// frame is pushed (#1530); not yet clamped at 0, as in the fold it
    /// replaced.
    font_px: f32,
}

impl Frame {
    /// `parent`: the frame it opens in, whose values an `inherit` takes.
    fn new(name: &str, attrs: &[(&str, String)], parent: Option<&Frame>) -> Self {
        let mut frame = Self {
            name: name.to_owned(),
            // `:any-link` is an `a` with an `href`, whatever its value; the
            // sanitiser keeps only the ones it allows (#2408).
            link: name == "a" && attrs.iter().any(|(n, _)| n.eq_ignore_ascii_case("href")),
            ..Self::default()
        };
        for (attr, value) in attrs {
            match *attr {
                // HTML attributes, not CSS (#2401): a legacy colour value.
                "bgcolor" => {
                    if let Some(c) = parse_legacy_colour(value) {
                        frame.background = Some(Paint::Known(c));
                    }
                }
                "color" if name == "font" => {
                    if let Some(c) = parse_legacy_colour(value) {
                        frame.color = Some(Paint::Known(c));
                    }
                }
                "size" if name == "font" => frame.font = font_attr_size(value).or(frame.font),
                // A table the old `align` floats (HTML §15.3.8); a style's
                // `float` wins over it, as it's read after (#2303 self-review).
                "align" if name == "table" => {
                    frame.floated =
                        matches!(value.trim().to_ascii_lowercase().as_str(), "left" | "right");
                }
                // Any value counts as setting it: an invalid one is ignored by
                // a browser, so this only ever marks more (#2303).
                "dir" => {
                    frame.sets_direction = true;
                    frame.isolates = true;
                    frame.own_rtl = match value.trim().to_ascii_lowercase().as_str() {
                        "rtl" | "auto" => Some(true),
                        "ltr" => Some(false),
                        _ => frame.own_rtl,
                    };
                }
                _ => {}
            }
        }
        // `border-spacing` is inherited: a table takes its parent's (#1744
        // self-review); its own declaration replaces it.
        frame.inherit(&["border-spacing"], parent);
        // The style attribute wins over the presentational ones.
        if let Some((_, style)) = attrs.iter().find(|(a, _)| *a == "style") {
            frame.read_style(style, parent);
        }
        frame
    }

    fn read_style(&mut self, style: &str, parent: Option<&Frame>) {
        // Split as a browser splits (#2459): a `;` inside a quoted string
        // doesn't end a declaration, and one left open is dropped, as the CSS
        // filter drops it.
        let split = hidden::split_or_plain(style);
        let declarations: Vec<(String, String, bool)> = split
            .closed()
            .into_iter()
            .filter_map(|d| d.split_once(':'))
            .map(|(name, value)| {
                let (value, important) = split_important(trim_css(value));
                (
                    trim_css(name).to_ascii_lowercase(),
                    trim_css(value).to_ascii_lowercase(),
                    important,
                )
            })
            .collect();
        // An `!important` declaration wins over every normal one, wherever it
        // is (#1716 self-review): normal ones first, then important ones.
        let in_order = declarations
            .iter()
            .filter(|d| !d.2)
            .chain(declarations.iter().filter(|d| d.2));
        for (name, value, _) in in_order {
            self.read_declaration(name, value, parent);
        }
    }

    fn read_declaration(&mut self, name: &str, value: &str, parent: Option<&Frame>) {
        let declared = declared(name, value);
        let kept = matches!(declared, Declared::Kept(_) | Declared::Inherit);
        if kept {
            // The last declaration of a longhand wins, as in a browser, and a shorthand sets all
            // of its longhands, to their initial values when it doesn't name them.
            let reset = resets(name);
            self.reach.retain(|o| !reset.contains(&o.longhand));
        }
        match declared {
            Declared::Kept(offsets) | Declared::Unsure(offsets) => {
                for (longhand, side, reach) in offsets {
                    self.add(Offset {
                        longhand,
                        side,
                        reach,
                    });
                }
            }
            Declared::Inherit => self.inherit(resets(name), parent),
            Declared::Dropped => {}
        }
        self.read_border_style(name, value, kept, parent);
        if !kept {
            // A border this can't read draws when it may name a style that
            // draws, and never stops one being drawn (#1744 self-review).
            let sides: &[usize] = match name {
                "border" => &[0, 1],
                "border-top" => &[0],
                "border-left" => &[1],
                _ => &[],
            };
            if loose_words(value)
                .any(|w| BORDER_STYLES.contains(&w) && !matches!(w, "none" | "hidden"))
            {
                for &side in sides {
                    if let Some(drawn) = self.border_drawn.get_mut(side) {
                        *drawn = true;
                    }
                }
            }
        }
        // A `font` a browser drops sets no size either (#1716 self-review);
        // one this can't read leaves the size as it was.
        match font_set(name, value) {
            Some(FontSet::Size(size)) => self.font = Some(size),
            Some(FontSet::Parent) => self.font = None,
            Some(FontSet::AtLeast(_) | FontSet::Unknown) | None => {}
        }
        match name {
            // A valid colour replaces the earlier one even when this can't
            // compute it (#2401); no colour at all is dropped, as a browser
            // drops the declaration. `currentcolor` on `color` is `inherit`
            // (CSS Color 4 §6.4).
            // The CSS-wide keywords replace it too (#2401 self-review):
            // `color` inherits, and its initial value is CanvasText, black
            // here; `background-color` doesn't inherit, so `initial`,
            // `unset` and `revert` show what is behind, and `inherit` takes
            // the parent's own value as it is computed, `currentcolor` still
            // a keyword (CSS Color 4 §6.4; review round 1), so it is this
            // frame's own text colour.
            // On a link (#2408), `inherit`, `unset` and `currentcolor` take
            // the parent's colour; `revert` and `revert-layer` roll back to
            // the UA rule, the link colour (CSS Cascade 4 §7.3).
            "color" => match (css_wide(value), parse_colour(value)) {
                (Some(true), _) => {
                    self.color = Some(Paint::Schemed(Box::new([
                        Paint::Known(Rgba::BLACK),
                        Paint::Known(Rgba::WHITE),
                    ])));
                }
                (Some(false), _) | (None, Some(Paint::Current)) => {
                    self.color = None;
                    self.color_from_parent = !matches!(value, "revert" | "revert-layer");
                }
                (None, Some(c)) => self.color = Some(c),
                (None, None) => {}
            },
            "background-color" | "background" => {
                if value == "inherit" {
                    self.background = parent.and_then(|p| p.background.clone());
                } else if css_wide(value).is_some() {
                    self.background = None;
                } else if let Some(c) = parse_colour(value) {
                    self.background = Some(c);
                } else if name == "background" {
                    // A shorthand naming no colour sets it to its initial
                    // value, transparent (#2406); an invalid one is dropped.
                    if let Some(colour) = background_shorthand(value) {
                        self.background = colour;
                    }
                }
            }
            "letter-spacing" => self.letter_spacing = parse_len(value).or(self.letter_spacing),
            "word-spacing" => self.word_spacing = parse_len(value).or(self.word_spacing),
            "text-indent" => self.text_indent = parse_len(value).or(self.text_indent),
            "vertical-align" => self.vertical_align = parse_len(value).or(self.vertical_align),
            "margin" => {
                let (left, right) = margin_sides(value);
                self.margin_left = left.or(self.margin_left);
                self.margin_right = right.or(self.margin_right);
            }
            "margin-left" => self.margin_left = parse_len(value).or(self.margin_left),
            "margin-right" => self.margin_right = parse_len(value).or(self.margin_right),
            "display" => self.display = Some(value.to_owned()),
            "float" if matches!(value, "left" | "right" | "none") => self.floated = value != "none",
            "direction" => {
                self.sets_direction = true;
                match value {
                    "rtl" => self.own_rtl = Some(true),
                    "ltr" => self.own_rtl = Some(false),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Whether the top and left borders are drawn, from `border-style` and the
    /// `border` shorthands, which reset the style to `none` when they name
    /// none (#1716 review). `kept`: a browser keeps the declaration. `inherit`
    /// takes the parent's; the other global keywords reset it to `none`
    /// (#1716 self-review).
    fn read_border_style(&mut self, name: &str, value: &str, kept: bool, parent: Option<&Frame>) {
        let sides: &[usize] = match name {
            "border-style" | "border" => &[0, 1],
            "border-top" => &[0],
            "border-left" => &[1],
            _ => return,
        };
        if let Some(global) = global_keyword(value) {
            let from = match global {
                Declared::Inherit => parent.map_or([false; 2], |p| p.border_drawn),
                _ => [false; 2],
            };
            for &side in sides {
                if let (Some(drawn), Some(&from)) =
                    (self.border_drawn.get_mut(side), from.get(side))
                {
                    *drawn = from;
                }
            }
            return;
        }
        let drawn = |t: &str| BORDER_STYLES.contains(&t) && !matches!(t, "none" | "hidden");
        let named = || value.split(is_css_space).any(drawn);
        match name {
            // Every value must be a style, or a browser drops it all (#1744
            // self-review).
            "border-style"
                if !components(value, &[]).is_some_and(|c| {
                    (1..=4).contains(&c.len()) && c.iter().all(|c| keyword(c, BORDER_STYLES))
                }) => {}
            "border-style" => {
                let (top, left) = top_and_left_of(value, |c| match c {
                    Component::Ident(s) if BORDER_STYLES.contains(&s.as_str()) => {
                        Some(drawn(s.as_str()))
                    }
                    _ => None,
                });
                if let (Some(top), Some(left)) = (top, left) {
                    self.border_drawn = [top, left];
                }
            }
            "border" if kept => self.border_drawn = [named(); 2],
            "border-top" if kept => {
                let [top, _] = &mut self.border_drawn;
                *top = named();
            }
            "border-left" if kept => {
                let [_, left] = &mut self.border_drawn;
                *left = named();
            }
            _ => {}
        }
    }

    /// `inherit` on a property setting `longhands`: each takes the parent's
    /// computed length (#1716 self-review), in px at the parent's own font,
    /// as an `em` is computed there; a border width only where the parent
    /// draws that border, as it is 0 wide otherwise. A unitless line height
    /// stays a multiple.
    fn inherit(&mut self, longhands: &[&str], parent: Option<&Frame>) {
        let Some(parent) = parent else {
            return;
        };
        let font = parent.own_font_px();
        let [top_drawn, left_drawn] = parent.border_drawn;
        let inherited: Vec<Offset> = parent
            .reach
            .iter()
            .filter(|o| longhands.contains(&o.longhand))
            .filter(|o| match o.longhand {
                "border-top-width" => top_drawn,
                "border-left-width" => left_drawn,
                _ => true,
            })
            .filter_map(|o| {
                let reach = if o.reach.is_factor() {
                    o.reach.clone()
                } else {
                    let px = o.reach.px(o.longhand, font)?;
                    super::Reach::px_length(o.reach.role, px)
                };
                Some(Offset { reach, ..o.clone() })
            })
            .collect();
        for o in inherited {
            self.add(o);
        }
    }

    /// Adds a length, keeping one per longhand and unit: of two in the same
    /// unit only the larger moves text further. Units are a fixed set, so
    /// an element holds a bounded number however many it declares.
    fn add(&mut self, o: Offset) {
        let same = self.reach.iter_mut().find(|r| {
            r.longhand == o.longhand
                && r.reach.role == o.reach.role
                && r.reach.d.unit == o.reach.d.unit
        });
        match same {
            Some(r) if o.reach.d.value > r.reach.d.value => *r = o,
            Some(_) => {}
            None => self.reach.push(o),
        }
    }

    /// It sits beside what's around it instead of starting a new line:
    /// `display:inline|inline-block|table-cell` or `float:left|right`.
    fn inline_level(&self) -> bool {
        self.floated
            || self
                .display
                .as_deref()
                .is_some_and(|d| matches!(d, "inline" | "inline-block" | "table-cell"))
    }

    /// It is an inline box, which a table box inside wraps in an anonymous
    /// `inline-table` (CSS 2.1 §17.2.1): `display:inline`, or no `display`
    /// on an element that isn't a [`BLOCK`] or table one, and not floated.
    fn inline_box(&self) -> bool {
        !self.floated
            && self.display.as_deref().map_or_else(
                || {
                    !BLOCK.contains(&self.name.as_str())
                        && !matches!(
                            self.name.as_str(),
                            "table" | "tr" | "td" | "th" | "thead" | "tbody" | "tfoot" | "caption"
                        )
                },
                |d| d == "inline",
            )
    }

    /// Whether a top margin, padding or border moves its text down (#1123
    /// self-review): a float always (#1716 review), else by its `display`,
    /// else a [`BLOCK`] element; not on a plain inline element.
    fn boxed(&self) -> bool {
        self.floated
            || self
                .display
                .as_deref()
                .map_or_else(|| BLOCK.contains(&self.name.as_str()), |d| d != "inline")
    }

    /// Whether `border-spacing` applies: a `<table>`, or by its `display`
    /// (`table`, `inline-table`; #1716 review).
    fn is_table(&self) -> bool {
        self.display.as_deref().map_or(self.name == "table", |d| {
            matches!(d, "table" | "inline-table")
        })
    }

    /// This element's font size in px, not below 0.
    fn own_font_px(&self) -> f32 {
        self.font_px.max(0.0)
    }

    /// Whether this offset moves the element's own text (#1123 self-review):
    /// a top side only on a block-level box, `border-spacing` only on a
    /// table, a border width only where its style draws it (#1716 review).
    fn moves_text(&self, o: &Offset) -> bool {
        let [top_drawn, left_drawn] = self.border_drawn;
        let drawn = match o.longhand {
            "border-top-width" => top_drawn,
            "border-left-width" => left_drawn,
            _ => true,
        };
        drawn
            && match o.side {
                Side::Top => self.boxed(),
                Side::Table => self.is_table(),
                Side::Left | Side::Line => true,
            }
    }

    fn negative_margin(&self) -> bool {
        [self.margin_left, self.margin_right]
            .iter()
            .flatten()
            .any(|m| m.px(DEFAULT_FONT_PX) < 0.0)
    }
}

/// A colour as [`Visibility::look`] resolves it (#2401): numbers, one
/// from the WebView's palette, known only by its text, or one nested too
/// deep to read, which may hide the text (review round 1), or the link
/// colour, one of two (#2408).
#[derive(Clone)]
enum Seen<'a> {
    Rgba(Rgba),
    /// One of two colours, as a link is drawn unvisited or visited
    /// (#2408), which the sender can't know: either may be the one drawn.
    Either(Rgba, Rgba),
    Unpinned(Cow<'a, str>),
    Unreadable,
}

impl<'a> Seen<'a> {
    /// What `paint` draws where the current colour is `current`, in the
    /// light palette or the dark one (#2419).
    fn of(paint: &'a Paint, current: &Seen<'a>, dark: bool) -> Self {
        match paint.in_scheme(dark) {
            Paint::Known(c) => Seen::Rgba(*c),
            Paint::Either(a, b) => Seen::Either(*a, *b),
            Paint::Unpinned(c) => Seen::Unpinned(Cow::Borrowed(c)),
            Paint::Current => current.clone(),
            Paint::FromCurrent(r) => match current {
                Seen::Rgba(c) => r.resolve(*c).map_or(Seen::Unreadable, Seen::Rgba),
                Seen::Either(a, b) => match (r.resolve(*a), r.resolve(*b)) {
                    (Some(a), Some(b)) => Seen::Either(a, b),
                    _ => Seen::Unreadable,
                },
                // From a palette colour: read again with it in place of
                // `currentcolor`, so numbers that ignore it are computed
                // (self-review: `rgb(from currentcolor 255 255 255)`).
                Seen::Unpinned(c) => {
                    let text = r.text_with(c);
                    match parse_colour(&text).as_ref().map(|p| p.in_scheme(dark)) {
                        Some(Paint::Known(c)) => Seen::Rgba(*c),
                        Some(Paint::Unreadable) => Seen::Unreadable,
                        Some(Paint::Unpinned(t)) => Seen::Unpinned(Cow::Owned(t.clone())),
                        _ => Seen::Unpinned(Cow::Owned(text)),
                    }
                }
                Seen::Unreadable => Seen::Unreadable,
            },
            Paint::Unreadable => Seen::Unreadable,
            // `in_scheme` never gives one.
            Paint::Schemed(_) => Seen::Unreadable,
        }
    }

    /// The link colour (#2408): LinkText or VisitedText, or in the dark
    /// palette the WebView's dark link colours (#2419; a plain link is
    /// measured #9E9EFF in #2439).
    fn link(dark: bool) -> Self {
        if dark {
            Seen::Either(Rgba::DARK_LINK_TEXT, Rgba::DARK_VISITED_TEXT)
        } else {
            Seen::Either(Rgba::LINK_TEXT, Rgba::VISITED_TEXT)
        }
    }

    /// What it is drawn in: unvisited outside a link, as it is in one state
    /// only there.
    fn outside_unless(self, in_link: bool) -> Self {
        match self {
            Seen::Either(a, _) if !in_link => Seen::Rgba(a),
            seen => seen,
        }
    }

    /// The colours it may be drawn in, as two, one per link state (the
    /// same twice for one colour); `None` for one known only by its text or
    /// not read.
    fn states(&self) -> Option<[Rgba; 2]> {
        match self {
            Seen::Rgba(c) => Some([*c, *c]),
            Seen::Either(a, b) => Some([*a, *b]),
            Seen::Unpinned(_) | Seen::Unreadable => None,
        }
    }
}

/// The background seen where `drawn` is painted over `under`, in each link
/// state: where it is transparent the one under it shows (#2408
/// self-review), so a background transparent in one state only is the
/// earlier one there and its own in the other.
fn over<'a>(drawn: Seen<'a>, under: Seen<'a>) -> Seen<'a> {
    let Some(d) = drawn.states() else {
        return drawn;
    };
    match d.map(|c| c.is_transparent()) {
        [true, true] => under,
        [false, false] => drawn,
        _ => match under.states() {
            Some(u) => {
                let [a, b] = [0, 1].map(|i| if d[i].is_transparent() { u[i] } else { d[i] });
                if a == b {
                    Seen::Rgba(a)
                } else {
                    Seen::Either(a, b)
                }
            }
            // A palette colour in one state and a number in the other:
            // this can't say both, so it is read as one that may hide the
            // text.
            None => Seen::Unreadable,
        },
    }
}

/// Whether text in `color` on `background` can't be seen, in the light
/// palette or darkened from the dark one (#2419).
///
/// A colour from the WebView's palette is compared only with the same one;
/// with any other, this can't tell, so the text is seen, as before #2401. One
/// nested too deep to read may hide it. A link colour hides the text when
/// either state does (#2408): text and background in the same state, as one
/// link is in one. Darkened, each may be drawn as either of two colours
/// ([`Rgba::darkened`]), and any pair that looks alike hides it.
fn colour_hides(color: &Seen<'_>, background: &Seen<'_>, dark: bool) -> bool {
    match (color, background) {
        (Seen::Unreadable, _) | (_, Seen::Unreadable) => true,
        (Seen::Unpinned(c), Seen::Unpinned(b)) => c == b,
        (c, b) => match (c.states(), b.states()) {
            (Some(c), _) if c.iter().any(|c| c.is_transparent()) => true,
            (Some(c), Some(b)) if dark => c.iter().zip(b).any(|(c, b)| {
                let backgrounds = b.darkened(Role::Background);
                c.darkened(Role::Text)
                    .iter()
                    .any(|c| backgrounds.iter().any(|b| c.looks_like(*b)))
            }),
            (Some(c), Some(b)) => c.iter().zip(b).any(|(c, b)| c.looks_like(b)),
            _ => false,
        },
    }
}

/// How the text at the top of the stack is drawn.
struct Look {
    /// It can't be seen at all.
    hidden: bool,
    /// A space here can't be seen.
    narrow_space: bool,
}

/// The open elements, and whether to drop whitespace that comes next.
#[derive(Debug, Default)]
pub(super) struct Visibility {
    stack: Vec<Frame>,
    /// How many frames, from the bottom, a line break or block has started
    /// inside, so their first line (the one `text-indent` moves) is over. A
    /// break marks every open frame and a pushed frame starts unmarked, so
    /// the marked frames are always the bottom ones (#1530): this is
    /// O(1) where marking each frame walked the whole stack.
    past_first_line: usize,
    /// The element just closed pulled what follows over a space.
    drop_leading_space: bool,
}

impl Visibility {
    /// An opening tag. Returns whether it separates text either side of it
    /// (a block or a line break), and whether its negative left margin pulls
    /// it over the space before it.
    pub(super) fn open(&mut self, name: &str, attrs: &[(&str, String)]) -> Opened {
        let name = name.to_ascii_lowercase();
        let mut frame = Frame::new(&name, attrs, self.stack.last());
        let breaks = breaks_line(&frame);
        if breaks {
            self.past_first_line = self.stack.len();
        }
        let pulls_left = frame
            .margin_left
            .is_some_and(|m| m.px(self.font_px()) < 0.0);
        if VOID.contains(&name.as_str()) {
            return Opened { breaks, pulls_left };
        }
        self.set_font_px(&mut frame);
        self.set_order(&mut frame);
        self.stack.push(frame);
        self.drop_leading_space = false;
        Opened { breaks, pulls_left }
    }

    /// Sets `frame`'s direction and nearest reordering frame from its own
    /// styles and the top of the stack's (#2303). A float is drawn at the
    /// side of the line (CSS 2.1 §9.5); a direction other than left to right
    /// among left-to-right text reorders text and boxes (Unicode
    /// Bidirectional Algorithm, UAX #9); an inline-block is one neutral
    /// object, which a right-to-left character beside it, even an invisible
    /// mark, draws right to left (UAX #9 N1; CSS Writing Modes 3 §2.4), so it
    /// always counts, as does an isolate (a `dir` attribute) that isn't a
    /// block of its own; a table's cells are laid out right to left in a right-to-left table (CSS 2.1 §17.5); and
    /// a table box inside an inline box gets an anonymous `inline-table`
    /// around it (CSS 2.1 §17.2.1), an atomic inline, neutral like an
    /// inline-block (#2303 review).
    fn set_order(&self, frame: &mut Frame) {
        let parent = self.stack.last();
        let parent_rtl = parent.is_some_and(|p| p.rtl);
        frame.rtl = frame.own_rtl.unwrap_or(parent_rtl);
        let (inline_box, table_box) = match frame.display.as_deref() {
            Some(display) => (
                matches!(display, "inline-block" | "inline-table"),
                matches!(display, "table" | "table-row" | "table-cell"),
            ),
            None => (
                false,
                matches!(
                    frame.name.as_str(),
                    "table" | "tr" | "td" | "th" | "thead" | "tbody" | "tfoot" | "caption"
                ),
            ),
        };
        // `ltr` among left-to-right text changes nothing (#2303
        // self-review); an unknown value may be read as anything.
        let direction = frame.sets_direction && (frame.own_rtl != Some(false) || parent_rtl);
        let isolate = frame.isolates && !breaks_line(frame);
        // A table itself is block-level and splits the inline box around it;
        // only a row, cell or group there is wrapped (CSS 2.1 §17.2.1).
        let table_itself = match frame.display.as_deref() {
            Some(display) => display == "table",
            None => frame.name == "table",
        };
        let in_inline = !table_itself && parent.is_some_and(Frame::inline_box);
        let reorders = frame.floated
            || direction
            || isolate
            || inline_box
            || (table_box && (parent_rtl || frame.rtl || in_inline));
        frame.nearest_reorder = if reorders {
            Some(self.stack.len())
        } else {
            parent.and_then(|p| p.nearest_reorder)
        };
    }

    /// How many elements are open.
    pub(super) fn depth(&self) -> usize {
        self.stack.len()
    }

    /// Whether an element open now, opened when `depth` elements or more
    /// were open, draws what it holds out of source order (#2303): text read
    /// here may be drawn elsewhere than where it is read.
    pub(super) fn reorders_since(&self, depth: usize) -> bool {
        self.stack
            .last()
            .and_then(|f| f.nearest_reorder)
            .is_some_and(|at| at >= depth)
    }

    /// Sets `frame`'s font size from its own and the top of the stack's.
    fn set_font_px(&self, frame: &mut Frame) {
        let parent_px = self.stack.last().map_or(DEFAULT_FONT_PX, |f| f.font_px);
        frame.font_px = frame.font.map_or(parent_px, |f| f.px(parent_px));
    }

    /// Appends the part of `text` (already unescaped) a reader can see when
    /// it is drawn by the void element `name` just opened, with its own
    /// style: an image's `alt` (#2279). [`Visibility::open`] keeps no frame
    /// for a void element, so one is pushed for this text and popped after.
    pub(super) fn push_visible_in(
        &mut self,
        name: &str,
        attrs: &[(&str, String)],
        text: &str,
        out: &mut String,
    ) {
        let name = name.to_ascii_lowercase();
        let mut frame = Frame::new(&name, attrs, self.stack.last());
        self.set_font_px(&mut frame);
        self.stack.push(frame);
        self.push_visible(text, out);
        let font_px = self.font_px();
        // Pushing a frame marks nothing, so `past_first_line` is as it was.
        if let Some(frame) = self.stack.pop() {
            // It ends here, as `close` ends an element: a negative right
            // margin pulls what follows over a space.
            if frame.margin_right.is_some_and(|m| m.px(font_px) < 0.0) {
                self.drop_leading_space = true;
            }
        }
    }

    /// A closing tag. Returns whether it ends a line.
    pub(super) fn close(&mut self, name: &str) -> bool {
        let name = name.to_ascii_lowercase();
        let Some(at) = self.stack.iter().rposition(|f| f.name == name) else {
            return false;
        };
        let font_px = self.font_px();
        let closed = self.stack.split_off(at);
        self.past_first_line = self.past_first_line.min(self.stack.len());
        let Some(frame) = closed.first() else {
            return false;
        };
        self.drop_leading_space = frame.margin_right.is_some_and(|m| m.px(font_px) < 0.0);
        if breaks_line(frame) {
            self.past_first_line = self.stack.len();
            return true;
        }
        false
    }

    /// The font size at the top of the stack, in px.
    fn font_px(&self) -> f32 {
        self.stack
            .last()
            .map_or(DEFAULT_FONT_PX, |f| f.font_px)
            .max(0.0)
    }

    /// The fold over the whole stack that [`Visibility::font_px`] replaced
    /// (#1530), the oracle for the running value.
    #[cfg(test)]
    fn font_px_by_fold(&self) -> f32 {
        self.stack
            .iter()
            .fold(DEFAULT_FONT_PX, |px, f| match f.font {
                Some(FontSize::Px(p)) => p,
                Some(FontSize::Times(t)) => saturate(px * t),
                None => px,
            })
            .max(0.0)
    }

    /// The text colour and the background it is drawn on, in the light
    /// palette or the dark one (#2419), before any darkening.
    fn paints(&self, dark: bool) -> (Seen<'_>, Seen<'_>) {
        // From the outermost frame in: the text colour each one inherits or
        // sets, and the nearest background drawn. `currentcolor` as a
        // background is that same frame's text colour, whatever the order of
        // its declarations, resolved before the transparency test (#2401).
        // A relative colour from `currentcolor` is computed against the
        // inherited colour on `color` and the frame's own on a background
        // (review round 1). The page's text is CanvasText, black in the
        // light palette and white in the dark one (#2419 review round 1:
        // -webkit-text, the page's text colour, is measured white there),
        // so a colour computed from it starts from that. Its background is
        // white in both: darkened, #121212 or #1b1b1b, which covers the dark
        // Canvas and is 5 from the app's surface behind the transparent
        // WebView (#121316).
        let mut color = Seen::Rgba(if dark { Rgba::WHITE } else { Rgba::BLACK });
        let mut background = Seen::Rgba(Rgba::WHITE);
        // A link with no colour of its own is drawn in the link colour,
        // not the inherited one (#2408): the UA rule is on the `a`.
        // Outside a link there is one state, unvisited: `-webkit-link` is
        // LinkText there (#2416 self-review).
        let mut in_link = false;
        for f in &self.stack {
            in_link |= f.link;
            if let Some(paint) = &f.color {
                color = Seen::of(paint, &color, dark).outside_unless(in_link);
            } else if f.link && !f.color_from_parent {
                color = Seen::link(dark).outside_unless(in_link);
            }
            let Some(paint) = &f.background else {
                continue;
            };
            background = over(
                Seen::of(paint, &color, dark).outside_unless(in_link),
                background,
            );
        }
        (color, background)
    }

    fn look(&self) -> Look {
        let font_px = self.font_px();
        // Hidden on the page as it is sent, or with "Dark message bodies"
        // on, where the WebView darkens it (#2419): the check can't know
        // the setting, so either hides it.
        let colour_hides = [false, true].into_iter().any(|dark| {
            let (color, background) = self.paints(dark);
            colour_hides(&color, &background, dark)
        });
        let nearest = |get: fn(&Frame) -> Option<Len>| self.stack.iter().rev().find_map(get);
        let letter = nearest(|f| f.letter_spacing);
        let word = nearest(|f| f.word_spacing);
        let indent_out = self
            .stack
            .iter()
            .enumerate()
            .rev()
            .find(|(_, f)| f.text_indent.is_some())
            .is_some_and(|(i, f)| {
                // An `em` is the declaring element's (#1123): its computed length is inherited.
                i >= self.past_first_line && f.text_indent.is_some_and(|t| t.far(f.own_font_px()))
            });
        // A unitless line height is inherited as a multiple: the largest font from its frame
        // down sets it (#1123 self-review). Read from the top, one running maximum, so this is
        // one pass over the stack (#1716 self-review).
        let mut largest_below = 0.0_f32;
        let moved_away = self.stack.iter().rev().any(|f| {
            let own = f.own_font_px();
            largest_below = largest_below.max(own);
            let largest_below = largest_below;
            f.vertical_align.is_some_and(|v| v.far(own))
                || [f.margin_left, f.margin_right]
                    .iter()
                    .flatten()
                    .any(|m| m.px(own) < 0.0 && m.far(own))
                // Past reach right or down, where nobody scrolls (#1114, #1123); a right margin
                // moves only what follows it (left-to-right text, #1118 review). At the largest
                // plausible viewport, as the sanitiser caps it.
                || f.reach.iter().filter(|o| f.moves_text(o)).any(|o| {
                    let font = if o.reach.is_factor() { largest_below } else { own };
                    o.reach
                        .px(o.longhand, font)
                        .is_some_and(|px| px > super::policy::MAX_REACHABLE_PX)
                })
        });
        let collapsed = letter.is_some_and(|l| l.px(font_px) <= -3.0 || l.em(font_px) <= -0.3);
        let hidden =
            font_px < TINY_FONT_PX || colour_hides || collapsed || indent_out || moved_away;
        let narrow_space = font_px < NARROW_SPACE_FONT_PX
            || letter.is_some_and(|l| l.px(font_px) < 0.0)
            || word.is_some_and(|w| w.px(font_px) < 0.0)
            || self.stack.last().is_some_and(Frame::negative_margin);
        Look {
            hidden,
            narrow_space,
        }
    }

    /// Appends the part of `text` (already unescaped) a reader can see.
    pub(super) fn push_visible(&mut self, text: &str, out: &mut String) {
        if text.is_empty() {
            return;
        }
        let look = self.look();
        for c in text.chars() {
            // The override pair is kept even from hidden text: an override
            // runs on past its element, reversing the visible text after it
            // (#990 review). `drawn_order` reads them.
            if matches!(c, '\u{202E}' | '\u{202C}') {
                if !out.ends_with(c) {
                    out.push(c);
                }
                continue;
            }
            // Invisible characters go now, so they can't use up the length
            // budget (#990 self-review).
            if look.hidden || invisible_in_link_text(c) {
                continue;
            }
            if c.is_whitespace() || blank_in_link_text(c) {
                if look.narrow_space || self.drop_leading_space {
                    continue;
                }
                push_space(out);
            } else {
                self.drop_leading_space = false;
                out.push(c);
            }
        }
    }
}

/// Appends one space unless `out` is empty or already ends in whitespace, so
/// padding with spaces can't use up the length budget (#990 review).
pub(super) fn push_space(out: &mut String) {
    if !out.is_empty() && !out.ends_with(char::is_whitespace) {
        out.push(' ');
    }
}

/// Appends a line break (`\n`), in place of any space just before it.
pub(super) fn push_break(out: &mut String) {
    out.truncate(out.trim_end_matches(' ').len());
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

/// Whether the element starts a new line: `<br>`, or a block that isn't made
/// inline-level by its style. Table cells sit side by side, so they don't
/// (#990 review: breaking where the reader sees one line can split a host,
/// and joining across a real break can make one up).
fn breaks_line(frame: &Frame) -> bool {
    frame.name == "br"
        || (BLOCK.contains(&frame.name.as_str())
            && !frame.inline_level()
            && !matches!(frame.name.as_str(), "td" | "th"))
}

/// What an opening tag does to the text around it.
pub(super) struct Opened {
    /// It separates the text either side (a block or `<br>`).
    pub(super) breaks: bool,
    /// Its negative left margin pulls it over the space before it.
    pub(super) pulls_left: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1037's oracle: the old `split_number`-based `parse_len` and the one on
    /// `css_number` agree on every length here. The expected values were
    /// recorded from the old code before the refactor and kept.
    #[test]
    fn lengths_read_as_before_the_shared_tokenizer() {
        let digits = format!("{}px", "9".repeat(60));
        let cases: &[(&str, Option<Len>)] = &[
            ("0", Some(Len::Px(0.0))),
            ("0px", Some(Len::Px(0.0))),
            ("+0px", Some(Len::Px(0.0))),
            ("0e0px", Some(Len::Px(0.0))),
            ("-0", Some(Len::Px(0.0))),
            (".5em", Some(Len::Em(0.5))),
            ("0-9999px", None),
            ("1e3px", Some(Len::Px(1000.0))),
            ("9999999999px", Some(Len::Px(10_000_000_000.0))),
            ("calc(0px)", None),
            ("", None),
            ("\u{660}px", None),
            // #1105: too large for f32 is clamped, not dropped.
            (&digits, Some(Len::Px(f32::MAX))),
            ("-100px", Some(Len::Px(-100.0))),
            ("-99.9px", Some(Len::Px(-99.9))),
            ("5em", Some(Len::Em(5.0))),
            ("-5em", Some(Len::Em(-5.0))),
            ("4.9em", Some(Len::Em(4.9))),
            ("1in", Some(Len::Px(96.0))),
            ("-2.6cm", Some(Len::Px(-2.6 * 96.0 / 2.54))),
            ("50%", Some(Len::Percent(50.0))),
            ("-110%", Some(Len::Percent(-110.0))),
            ("3", None),
            ("5 px", None),
            ("5px junk", None),
            ("1e", None),
            ("1e+2px", Some(Len::Px(100.0))),
            ("-.5em", Some(Len::Em(-0.5))),
            ("+.5em", Some(Len::Em(0.5))),
            ("1.5E+2px", Some(Len::Px(150.0))),
            (".px", None),
            ("-px", None),
            ("100vw", Some(Len::Px(400.0))),
            ("-30vh", Some(Len::Px(-120.0))),
            ("2rem", Some(Len::Px(32.0))),
            ("10q", Some(Len::Px(10.0 * 96.0 / 101.6))),
            ("3pc", Some(Len::Px(48.0))),
            ("12pt", Some(Len::Px(16.0))),
            ("1ex", Some(Len::Em(0.5))),
            ("2ch", Some(Len::Em(1.0))),
        ];
        for (input, want) in cases {
            assert_eq!(parse_len(input), *want, "{input:?}");
        }
    }

    /// #1037: the `margin` shorthand's sides: 1 to 4 values, and a fifth
    /// refused, as before.
    #[test]
    fn margin_shorthand_sides_are_read_as_before() {
        let px = |n: f32| Some(Len::Px(n));
        assert_eq!(margin_sides("-120px"), (px(-120.0), px(-120.0)));
        assert_eq!(margin_sides("0 -120px"), (px(-120.0), px(-120.0)));
        assert_eq!(margin_sides("0 -120px 0"), (px(-120.0), px(-120.0)));
        assert_eq!(margin_sides("0 1px 0 -120px"), (px(-120.0), px(1.0)));
        assert_eq!(margin_sides("0 1px 0 -120px 5px"), (None, None));
        assert_eq!(margin_sides("10px auto"), (None, None));
    }

    /// #1095: the sides are split as the tokenizer splits them. A side
    /// without a space before a negative number is still a side, and
    /// anything a browser would drop the declaration for gives `(None, None)`.
    #[test]
    fn margin_sides_follow_the_tokenizer() {
        type Sides = (Option<Len>, Option<Len>);
        let px = |n: f32| Some(Len::Px(n));
        let cases: &[(&str, Sides)] = &[
            ("0-9999px", (px(-9999.0), px(-9999.0))),
            ("0 0 0-9999px", (px(-9999.0), px(0.0))),
            ("0-9999px auto", (px(-9999.0), px(-9999.0))),
            ("5%-9999px", (px(-9999.0), px(-9999.0))),
            ("0\t-9999px", (px(-9999.0), px(-9999.0))),
            ("0\n-9999px", (px(-9999.0), px(-9999.0))),
            ("0\x0c-9999px", (px(-9999.0), px(-9999.0))),
            ("auto", (None, None)),
            ("10px auto", (None, None)),
            // One dimension whose unit is `px-9999px` (CSS Syntax §4.3.12:
            // a unit takes `-` and digits), so a browser drops it. The spec's
            // table read two sides; the tokenizer doesn't.
            ("-9999px-9999px", (None, None)),
            ("auto-9999px", (None, None)),
            ("1e3px-5px", (None, None)),
            ("0\u{a0}-9999px", (None, None)),
            ("0\u{2003}-9999px", (None, None)),
            // The one intended change besides the fix: an invalid side drops
            // the whole declaration, as a browser does (was -120px).
            ("junk -120px", (None, None)),
            ("0 1px 0 -120px 5px", (None, None)),
            ("calc(0px) -9999px", (None, None)),
            ("0,-9999px", (None, None)),
            ("", (None, None)),
            ("-5em", (Some(Len::Em(-5.0)), Some(Len::Em(-5.0)))),
            (
                "-110%",
                (Some(Len::Percent(-110.0)), Some(Len::Percent(-110.0))),
            ),
            ("+0px", (px(0.0), px(0.0))),
            ("0e0px", (px(0.0), px(0.0))),
        ];
        for (input, want) in cases {
            assert_eq!(margin_sides(input), *want, "{input:?}");
        }
    }

    /// #1105: a huge negative length is far away, and stays finite through every unit.
    #[test]
    fn huge_lengths_stay_finite_and_count_as_far() {
        for v in ["-1e39px", "-1e39vw", "-1e39in", "-1e39%", "-1e39em"] {
            let len = parse_len(v).expect("a length");
            assert!(len.px(DEFAULT_FONT_PX).is_finite(), "{v}");
            assert!(len.far(DEFAULT_FONT_PX), "{v}");
        }
        assert_eq!(parse_len("-1e39vw"), Some(Len::Px(-f32::MAX)));
        assert_eq!(visible(&[("span", "text-indent:-1e39px")], "x"), "");
        assert_eq!(visible(&[("span", "letter-spacing:-1e39px")], "x"), "");
        assert_eq!(
            visible(&[("span", "margin-left:-1e-999px")], "x"),
            "x",
            "-0 isn't negative"
        );
    }

    /// #1114: text pushed past reach to the right counts as hidden; a negative font size is invalid,
    /// so the text keeps its inherited size and shows.
    #[test]
    fn far_right_text_is_hidden_and_a_negative_font_size_is_ignored() {
        assert_eq!(visible(&[("span", "margin-left:20000px")], "x"), "");
        assert_eq!(visible(&[("span", "margin-left:9999px")], "x"), "x");
        // #1118 review: a right margin moves what follows, not the element's own text.
        assert_eq!(visible(&[("span", "margin-right:20000px")], "x"), "x");
        assert_eq!(
            visible(&[("span", "margin-right:-9999px")], "x"),
            "",
            "far left still hides"
        );
        for size in ["-5px", "-5%", "-1em"] {
            assert_eq!(
                visible(&[("span", &format!("font-size:{size}"))], "x"),
                "x",
                "{size}"
            );
        }
        assert_eq!(visible(&[("span", "font-size:-0px")], "x"), "", "-0 is 0");
        assert_eq!(
            visible(&[("span", "font:-5px a")], "x"),
            "x",
            "the shorthand too"
        );
    }

    /// #2945: the visible-text check and the tracker check read one font
    /// size from the same element, through the same readers. Each row is a
    /// wrapper under a 10 px parent: (element, `size`, `style`).
    #[test]
    fn font_reader_agrees() {
        use super::super::ancestors::{context_of, Context};
        let rows = [
            ("div", "", ""),
            ("div", "", "font-size:0"),
            ("div", "", "font-size:2em"),
            ("div", "", "font-size:50%"),
            ("div", "", "font-size:large"),
            ("div", "", "font-size:smaller"),
            ("div", "", "font-size:larger"),
            ("div", "", "font-size:inherit"),
            ("div", "", "font-size:unset"),
            ("div", "", "font-size:2ex"),
            ("div", "", "font-size:0cap"),
            ("div", "", "font-size:0;font-size:1foo"),
            ("div", "", "font-size:0;font:1foo serif"),
            ("div", "", "font-size:0;font-size:-webkit-xxx-large"),
            ("div", "", "font-size:0;font:-webkit-xxx-large serif"),
            ("div", "", "font-size:0;font:0\u{a0}/0 a"),
            ("div", "", "font-size:0lh"),
            ("div", "", "font-size:1rem"),
            ("div", "", "font-size:1in"),
            ("div", "", "font:bold 12px/1.5 serif"),
            ("div", "", "font:0px serif"),
            ("div", "", "font:0px"),
            ("div", "", "font:inherit"),
            ("div", "", "font-size:0 !important;font-size:12px"),
            ("div", "", "font-size:0;font-size:12px"),
            ("font", "1", ""),
            ("font", "7", ""),
            ("font", "+1", ""),
            ("font", "-1", ""),
            ("font", "7", "font-size:0"),
            ("font", "1", "font:0px"),
            ("font", "1", "font-size:inherit"),
            // Values no browser reads are dropped by both (#2945 review).
            ("div", "", "font-size:-1px"),
            ("div", "", "font-size:12"),
            ("div", "", "font-size:abc"),
            ("div", "", "font-size:0;font-size:abc"),
            ("div", "", "font-size:0;font-size:-1px"),
            ("div", "", "font-size:0 !important;font-size:abc !important"),
            ("font", "1", "font-size:abc"),
            ("font", "1", "font-size:-2em"),
        ];
        for (name, size, style) in rows {
            let mut attrs = vec![("style", style.to_owned())];
            if !size.is_empty() {
                attrs.push(("size", size.to_owned()));
            }
            let mut v = Visibility::default();
            v.open("div", &[("style", "font-size:10px".to_owned())]);
            v.open(name, &attrs);
            let parent = context_of("div", &[("style", "font-size:10px")], Context::ROOT);
            let borrowed: Vec<(&str, &str)> = attrs.iter().map(|(k, v)| (*k, v.as_str())).collect();
            let ancestors = context_of(name, &borrowed, parent).font_px;
            assert_eq!(
                v.font_px(),
                ancestors,
                "{name} size={size:?} style={style:?}"
            );
        }
    }

    /// #2945 review: a size only a lower bound is known for sets the tracker
    /// check's font, not the visible-text check's: `0.5ic` is drawn at about
    /// 8 px, so text in it isn't too small to read.
    #[test]
    fn a_lower_bound_font_is_the_tracker_checks_only() {
        use super::super::ancestors::{context_of, Context};
        let parent = context_of("div", &[("style", "font-size:10px")], Context::ROOT);
        for (style, tracker_px) in [
            ("font-size:0.5ic", 2.5),
            ("font-size:2cap", 10.0),
            ("font-size:0.5ric", 4.0),
            ("font-size:1rex", 8.0),
        ] {
            let mut v = Visibility::default();
            v.open("div", &[("style", "font-size:10px".to_owned())]);
            v.open("span", &[("style", style.to_owned())]);
            assert_eq!(v.font_px(), 10.0, "{style}");
            assert_eq!(
                context_of("span", &[("style", style)], parent).font_px,
                tracker_px,
                "{style}"
            );
        }
    }

    /// #1100 review: `<font size>` by HTML's legacy font size rules.
    #[test]
    fn font_size_attributes_follow_html() {
        let px = |n: f32| Some(FontSize::Px(n));
        assert_eq!(font_attr_size("7"), px(48.0));
        assert_eq!(
            font_attr_size("7\u{a0}"),
            px(48.0),
            "what follows the digits is ignored"
        );
        assert_eq!(font_attr_size("7x"), px(48.0));
        assert_eq!(font_attr_size("  3"), px(16.0));
        assert_eq!(font_attr_size("+1"), px(18.0), "relative to 3");
        assert_eq!(font_attr_size("-5"), px(10.0), "clamped to 1");
        assert_eq!(font_attr_size("9"), px(48.0), "clamped to 7");
        assert_eq!(font_attr_size("0"), px(10.0));
        assert_eq!(font_attr_size(""), None);
        assert_eq!(font_attr_size("x"), None);
        assert_eq!(
            font_attr_size("\u{a0}7"),
            None,
            "only ASCII whitespace is skipped"
        );
        assert_eq!(
            font_attr_size(&"9".repeat(40)),
            px(48.0),
            "a long number doesn't overflow"
        );
    }

    /// #1096: one number parser, and only CSS whitespace is whitespace.
    #[test]
    fn font_sizes_use_the_one_parser_and_css_whitespace() {
        assert_eq!(parse_font_size("1 %"), None, "a browser keeps 16px");
        assert_eq!(parse_font_size("5.%"), None);
        assert_eq!(parse_font_size("1\u{2003}%"), None);
        assert_eq!(parse_font_size("1\u{a0}%"), None);
        assert_eq!(parse_font_size("1%"), Some(FontSize::Times(0.01)));
        // #1114: invalid for font-size, so no size (#1096 kept it as Times(-0.05)).
        assert_eq!(parse_font_size("-5%"), None);
        assert_eq!(parse_font_size("\t1px\n"), Some(FontSize::Px(1.0)));
        assert_eq!(parse_len("\u{a0}1px"), None);
        assert_eq!(font_set("font", "0\u{a0}/0 a"), None);
        assert_eq!(
            font_set("font", "0/0 a"),
            Some(FontSet::Size(FontSize::Px(0.0)))
        );
        assert_eq!(
            font_set("font", "bold\t12px/1 a"),
            Some(FontSet::Size(FontSize::Px(12.0)))
        );
        assert_eq!(visible(&[("span", "font-size:1 %")], "x"), "x");
        assert_eq!(visible(&[("span", "font-size:1%")], "x"), "");
        assert_eq!(visible(&[("span", "font:0\u{a0}/0 a")], "x"), "x");
    }

    use proptest::prelude::*;

    /// One step of a generated tag sequence: an opening tag with a style
    /// (and a `<font size>`), or a closing tag.
    #[derive(Debug, Clone)]
    enum Step {
        Open(&'static str, &'static str, &'static str),
        Close(&'static str),
    }

    const STEP_NAMES: &[&str] = &[
        "div", "p", "span", "b", "font", "td", "li", "a", "br", "img", "h1",
    ];
    const STEP_STYLES: &[&str] = &[
        "",
        "font-size:12px",
        "font-size:50%",
        "font-size:2em",
        "font-size:0.3em",
        "font-size:0",
        "font:0/0 a",
        "font-size:1e30em",
        "display:inline",
        "float:left",
        "text-indent:-9999px",
        "text-indent:2em;font-size:200%",
    ];
    const FONT_SIZES: &[&str] = &["", "1", "7", "+2", "-3"];

    fn step() -> impl Strategy<Value = Step> {
        prop_oneof![
            (
                prop::sample::select(STEP_NAMES),
                prop::sample::select(STEP_STYLES),
                prop::sample::select(FONT_SIZES),
            )
                .prop_map(|(name, style, size)| Step::Open(name, style, size)),
            prop::sample::select(STEP_NAMES).prop_map(Step::Close),
        ]
    }

    /// The old whole-stack bookkeeping (#1530 oracle): each frame keeps its
    /// own first-line flag, and a line break sets it on every open frame.
    #[derive(Default)]
    struct Marked(Vec<(Frame, bool)>);

    impl Marked {
        fn mark_all(&mut self) {
            for open in &mut self.0 {
                open.1 = true;
            }
        }

        fn open(&mut self, name: &str, attrs: &[(&str, String)]) {
            let frame = Frame::new(name, attrs, None);
            if breaks_line(&frame) {
                self.mark_all();
            }
            if !VOID.contains(&name) {
                self.0.push((frame, false));
            }
        }

        fn close(&mut self, name: &str) {
            let Some(at) = self.0.iter().rposition(|(f, _)| f.name == name) else {
                return;
            };
            let closed = self.0.split_off(at);
            if closed.first().is_some_and(|(f, _)| breaks_line(f)) {
                self.mark_all();
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1_000))]

        /// #1530: the running font size and first-line watermark equal what
        /// the old whole-stack fold and per-frame flags give, at every step
        /// of a random tag sequence.
        #[test]
        fn running_values_match_the_whole_stack_fold(
            steps in prop::collection::vec(step(), 0..80)
        ) {
            let mut v = Visibility::default();
            let mut old = Marked::default();
            for step in &steps {
                match step {
                    Step::Open(name, style, size) => {
                        let mut attrs = vec![("style", (*style).to_owned())];
                        if !size.is_empty() {
                            attrs.push(("size", (*size).to_owned()));
                        }
                        v.open(name, &attrs);
                        old.open(name, &attrs);
                    }
                    Step::Close(name) => {
                        v.close(name);
                        old.close(name);
                    }
                }
                prop_assert_eq!(v.stack.len(), old.0.len());
                prop_assert_eq!(v.font_px().to_bits(), v.font_px_by_fold().to_bits());
                let mut px = DEFAULT_FONT_PX;
                for (i, (frame, (_, past))) in v.stack.iter().zip(&old.0).enumerate() {
                    px = match frame.font {
                        Some(FontSize::Px(p)) => p,
                        Some(FontSize::Times(t)) => saturate(px * t),
                        None => px,
                    };
                    prop_assert_eq!(frame.font_px.to_bits(), px.to_bits(), "{:?}", steps);
                    prop_assert_eq!(i < v.past_first_line, *past, "{:?}", steps);
                }
            }
        }
    }

    /// A unit from the length table, with the factor `len_of` uses.
    const UNITS: &[&str] = &[
        "px", "pt", "pc", "in", "cm", "mm", "q", "em", "ex", "ch", "rem", "vw", "vh", "vmin",
        "vmax", "%",
    ];
    const SPACES: &[&str] = &[" ", "\t", "\n", "\r", "\x0c", "  ", " \t "];

    /// One generated side: its text and what it stands for.
    fn side() -> impl Strategy<Value = (String, Option<Len>)> {
        prop_oneof![
            Just(("auto".to_owned(), None)),
            Just(("0".to_owned(), Some(Len::Px(0.0)))),
            (
                prop_oneof![Just(""), Just("-"), Just("+")],
                0u32..20_000,
                0..UNITS.len()
            )
                .prop_map(|(sign, n, u)| {
                    let unit = UNITS.get(u).copied().unwrap_or("px");
                    let text = format!("{sign}{n}{unit}");
                    let value = if sign == "-" { -(n as f32) } else { n as f32 };
                    let len = len_of(&Dimension {
                        value,
                        unit: unit.to_owned(),
                    });
                    (text, len)
                }),
        ]
    }

    proptest! {
        /// #1095's oracle: 1 to 4 generated sides, joined by CSS whitespace,
        /// or by nothing where the tokenizer starts a new number anyway
        /// (after a bare number or `%`, before a sign and a digit), read
        /// back by the 1/2/3/4 rule.
        #[test]
        fn margin_sides_match_the_generated_sides(
            sides in proptest::collection::vec(side(), 1..=4),
            joins in proptest::collection::vec((0..SPACES.len(), any::<bool>()), 4),
        ) {
            let mut text = String::new();
            for (k, (side, _)) in sides.iter().enumerate() {
                if k > 0 {
                    let (space, tight) = joins.get(k).copied().unwrap_or((0, false));
                    let tight_ok = (text.ends_with(|c: char| c.is_ascii_digit()) || text.ends_with('%'))
                        && side.starts_with(['-', '+']);
                    if !(tight && tight_ok) {
                        text.push_str(SPACES.get(space).copied().unwrap_or(" "));
                    }
                }
                text.push_str(side);
            }
            let lens: Vec<Option<Len>> = sides.iter().map(|(_, l)| *l).collect();
            let want = match lens.as_slice() {
                [all] => (*all, *all),
                [_, lr] | [_, lr, _] => (*lr, *lr),
                [_, right, _, left] => (*left, *right),
                _ => (None, None),
            };
            prop_assert_eq!(margin_sides(&text), want, "{:?}", text);
        }

        /// The two readers agree where it matters: a negative side read here
        /// is a margin the sanitiser drops (`pulls_out_of_reach`).
        #[test]
        fn a_negative_side_is_one_the_sanitiser_drops(v in "[0-9a-z%.+\\- \t]{0,24}") {
            let (left, right) = margin_sides(&v);
            let negative = [left, right].into_iter().flatten().any(|l| l.px(DEFAULT_FONT_PX) < 0.0);
            if negative {
                prop_assert!(super::super::pulls_out_of_reach("margin", &v, super::super::policy::REACH_FONT_PX), "{:?}", v);
            }
        }

        /// #1096: CSS whitespace around a length changes nothing, and a
        /// Unicode space after a length makes it no length.
        #[test]
        fn only_css_whitespace_is_trimmed(
            (s, _) in side(),
            w in proptest::collection::vec(0..SPACES.len(), 0..3),
            u in prop_oneof![Just('\u{a0}'), Just('\u{2000}'), Just('\u{2003}'), Just('\u{200a}'), Just('\u{3000}')],
        ) {
            let pad: String = w.iter().filter_map(|i| SPACES.get(*i).copied()).collect();
            prop_assert_eq!(parse_len(&format!("{pad}{s}{pad}")), parse_len(&s));
            if parse_len(&s).is_some() {
                prop_assert_eq!(parse_len(&format!("{s}{u}")), None);
            }
        }
    }

    use super::super::policy;

    /// #976's guard: every property and keyword value the sanitiser keeps is
    /// classified as able to hide text (read here) or not. Allowing a new one
    /// fails this until someone decides which it is.
    #[test]
    fn every_allowed_css_property_is_classified() {
        let keyword_props = policy::KEYWORD_CSS_PROPERTIES.iter().map(|(p, _)| *p);
        let all = policy::CSS_PROPERTIES
            .iter()
            .copied()
            .chain(keyword_props)
            .chain(policy::COLOUR_ONLY_CSS_PROPERTIES.iter().copied());
        for property in all {
            let hides = CAN_HIDE.contains(&property);
            let doesnt = CANT_HIDE.contains(&property);
            assert!(
                hides != doesnt,
                "{property}: classify it in CAN_HIDE or CANT_HIDE"
            );
        }
        // Keyword values: none of the kept ones hides text. Adding one means
        // checking it here.
        let reviewed: &[(&str, &[&str])] = &[
            (
                "display",
                &[
                    "block",
                    "inline",
                    "inline-block",
                    "table",
                    "table-row",
                    "table-cell",
                    "list-item",
                ],
            ),
            ("float", &["left", "right", "none"]),
            ("clear", &["left", "right", "both", "none"]),
            ("box-sizing", &["content-box", "border-box"]),
            ("overflow", &["visible", "auto", "scroll"]),
            ("overflow-x", &["visible", "auto", "scroll"]),
            ("overflow-y", &["visible", "auto", "scroll"]),
            (
                "word-break",
                &["normal", "break-all", "keep-all", "break-word"],
            ),
            ("overflow-wrap", &["normal", "break-word", "anywhere"]),
            // A bullet or a number beside the text; `none` hides only that.
            (
                "list-style-type",
                &[
                    "none",
                    "disc",
                    "circle",
                    "square",
                    "decimal",
                    "decimal-leading-zero",
                    "lower-alpha",
                    "upper-alpha",
                    "lower-latin",
                    "upper-latin",
                    "lower-roman",
                    "upper-roman",
                    "lower-greek",
                ],
            ),
        ];
        for (property, values) in policy::KEYWORD_CSS_PROPERTIES {
            let seen = reviewed
                .iter()
                .find(|(p, _)| p == property)
                .map(|(_, v)| *v);
            for value in *values {
                assert!(
                    seen.is_some_and(|v| v.contains(value)),
                    "{property}:{value} is kept: can it hide text? Review it here"
                );
            }
        }
    }

    #[test]
    fn hiding_values_are_dropped_by_the_sanitiser() {
        // If the allow-list ever keeps these, the visible-text check has to read them first.
        for declaration in [
            "display:none",
            "visibility:hidden",
            "opacity:0",
            "overflow:hidden",
            "overflow:clip",
            "position:absolute",
            "clip:rect(0,0,0,0)",
            "transform:scale(0)",
            // #2401 (same root cause, siblings 4 and 6): these can hide text
            // too, and colour functions this doesn't read are dropped whole.
            "-webkit-text-fill-color:#fff",
            "-webkit-text-stroke:1px #fff",
            "filter:opacity(0)",
            "mix-blend-mode:screen",
            "color:oklch(1 0 0)",
            "color:lab(100 0 0)",
            "color:hwb(0 100% 0%)",
            "color:color-mix(in srgb, white, white)",
            "color:light-dark(white, white)",
            "color:color(srgb 1 1 1)",
        ] {
            assert_eq!(
                super::super::filter_style(declaration, false),
                "",
                "{declaration}"
            );
        }
    }

    fn visible(html: &[(&str, &str)], text: &str) -> String {
        let mut v = Visibility::default();
        for (name, style) in html {
            v.open(name, &[("style", (*style).to_owned())]);
        }
        let mut out = String::new();
        v.push_visible(text, &mut out);
        out
    }

    #[test]
    fn hidden_and_visible_text() {
        let hidden = [
            "font-size:0",
            "font-size:1px",
            "font-size:0.01em",
            "font-size:1%",
            "font:0/0 a",
            "color:transparent",
            "color:rgba(0,0,0,0)",
            "color:#fff",
            "color:white;background-color:#fff",
            "letter-spacing:-999px",
            "letter-spacing:-0.5em",
            "text-indent:-9999px",
            "vertical-align:-9999px",
            "margin-left:-9999px",
        ];
        for style in hidden {
            assert_eq!(visible(&[("span", style)], "x"), "", "{style}");
        }
        let shown = [
            "",
            "font-size:12px",
            "color:#fff;background-color:#0057b8",
            "letter-spacing:-1px",
            "text-indent:2em",
            "margin-left:-1px",
            "font-size:0.5em",
        ];
        for style in shown {
            assert_eq!(visible(&[("span", style)], "x"), "x", "{style}");
        }
        // Inherited, and reset by a child.
        assert_eq!(visible(&[("span", "font-size:0"), ("b", "")], "x"), "");
        assert_eq!(
            visible(&[("span", "font-size:0"), ("b", "font-size:14px")], "x"),
            "x"
        );
        assert_eq!(
            visible(
                &[("td", "background-color:#000"), ("span", "color:#000")],
                "x"
            ),
            ""
        );
        assert_eq!(
            visible(&[("span", "color:#fff"), ("b", "color:#000")], "x"),
            "x"
        );
        // A space too narrow to see.
        assert_eq!(visible(&[("span", "word-spacing:-1em")], " "), "");
        assert_eq!(visible(&[("span", "font-size:6px")], " x "), "x");
    }

    /// #2459: a style is split where a browser splits it. A `;` inside a
    /// quoted string doesn't end a declaration, so `color:#000` written in a
    /// font name doesn't undo the white text before it; and a string left
    /// open runs to the end, so the `color` after its quote isn't applied.
    #[test]
    fn a_style_splits_where_a_browser_splits() {
        assert_eq!(
            visible(&[("span", "color:#fff;font-family:'a;color:#000;b'")], "x"),
            ""
        );
        assert_eq!(
            visible(
                &[("span", "color:#fff;font-family:\"a;color:#000;b\"")],
                "x"
            ),
            ""
        );
        assert_eq!(visible(&[("span", "font-family:'x;color:#fff")], "x"), "x");
        assert_eq!(visible(&[("span", "font-family:\"x;color:#fff")], "x"), "x");
    }

    /// #2463: an open `[` or `(` block runs to the end too, so the `color`
    /// after it isn't applied and the white text stays white.
    #[test]
    fn an_open_block_takes_the_rest_of_the_style() {
        assert_eq!(
            visible(&[("span", "color:#fff;border:[;color:#000")], "x"),
            ""
        );
        assert_eq!(
            visible(&[("span", "color:#fff;border:rgb(;color:#000")], "x"),
            ""
        );
        assert_eq!(
            visible(&[("span", "color:#fff;a:(b;c);color:#000")], "x"),
            "x"
        );
    }

    /// #2401: a colour this can't turn into numbers is still a colour a
    /// browser draws. `currentcolor` as a background is the same frame's
    /// text colour (CSS Color 4 §6.4); the system colours Canvas, Field and
    /// the deprecated Window and Background are the page's own background,
    /// CanvasText, FieldText and WindowText its text (§6.2, §6.3); `none` in
    /// the modern `rgb()`/`hsl()` layout is 0 (§4.4). Every expected result is
    /// written by hand from those sections.
    #[test]
    fn colour_keywords_hide_text_as_a_browser_draws_them() {
        let hidden = [
            "background-color:currentcolor",
            "background:currentcolor",
            "background-color:CurrentColor",
            "color:#fff;background-color:currentcolor",
            "background-color:currentcolor;color:red",
            "color:canvas",
            "color: CANVAS ",
            "color:Field",
            "color:window",
            "color:background",
            "background-color:canvastext;color:canvastext",
            "color:fieldtext;background-color:windowtext",
            "color:hsl(none 0% 100%)",
            "color:HSL( NONE 0% 100% )",
            "color:rgb(none none none / none);background-color:#000",
            "color:rgb(0 none 0);background-color:#000",
            // Alpha `none` is 0: transparent text.
            "color:rgb(255 255 255 / none)",
            "color:accentcolor;background-color:accentcolor",
            "color:rgb(from white r g b);background-color:rgb(from white r g b)",
            // Legacy commas: `none` is invalid there (§4.4), a browser drops the
            // declaration and the earlier white stays.
            "color:#fff;color:hsl(none,0%,100%)",
            "color:#fff;color:rgb(none,0,0)",
            // An own colour that is transparent: hidden by that already.
            "color:transparent;background:currentcolor",
            // Self-review: §6.3's aliases of Canvas and CanvasText.
            "color:menu",
            "color:AppWorkspace",
            "color:infobackground",
            "color:scrollbar",
            "background-color:#000;color:infotext",
            "color:threedface;background-color:buttonface",
            // Self-review: a relative colour from one this computes is computed.
            "color:rgb(from white r g b)",
            "color:hsl(from #fff h s l)",
            "color:rgb(from red r g b / 0)",
            "color:rgb(from currentcolor r g b / 0)",
            "color:#fff;background-color:rgb(from currentcolor r g b)",
            // Self-review: two spellings of one palette colour.
            "color:accentcolor;background-color:rgb(from accentcolor r g b)",
            "color:rgb(from accentcolor r g 0);background-color:rgb( from  accentcolor r g 0 )",
            // Self-review: a CSS-wide keyword replaces the earlier colour.
            "color:#000;color:initial;background-color:#000",
            "background-color:#fff;background-color:initial;color:#fff",
        ];
        let mut wrong = Vec::new();
        for style in hidden {
            if !visible(&[("span", style)], "x").is_empty() {
                wrong.push(format!("shown: {style}"));
            }
        }
        let shown = [
            // Red on white (§4.4: hue `none` is 0).
            "color:hsl(none 100% 50%)",
            // The WebView's palette: can't tell, so shown, as before.
            "color:accentcolor",
            "color:accentcolor;background-color:#fff",
            "color:#000;background-color:highlight",
            // Black text on the page's own white.
            "background-color:Canvas",
            // Documented choice: Canvas is read as the light page's white, so
            // white on blue is shown. In dark mode a WebView would draw Canvas
            // dark, still readable on this blue.
            "color:canvas;background-color:#0057b8",
            // A later relative colour replaces the earlier white (CSS Color 5
            // §4): black, shown.
            "color:#fff;color:rgb(from black r g b)",
            "color:#fff;color:hsl(from black h s l)",
            "color:#fff;color:rgb(from accentcolor r g b)",
            "color:accentcolor;background-color:rgb(from accentcolor r g 0)",
            // A CSS-wide keyword: the inherited black, not the earlier white.
            "color:#fff;color:inherit",
            "color:#fff;color:unset",
            "color:#fff;color:revert",
            "background-color:#000;background-color:unset",
            // `currentcolor` on `color` inherits (§6.4): black, not the white
            // declared before it.
            "color:#fff;color:currentcolor",
        ];
        for style in shown {
            if visible(&[("span", style)], "x") != "x" {
                wrong.push(format!("hidden: {style}"));
            }
        }
        // Its own colour, whatever the order; a child with another colour shows.
        let nested: [(&[(&str, &str)], &str); 7] = [
            (
                &[
                    ("td", "background-color:currentcolor;color:#fff"),
                    ("b", "color:#000"),
                ],
                "x",
            ),
            (
                &[
                    ("td", "color:#fff;background-color:currentcolor"),
                    ("b", ""),
                ],
                "",
            ),
            // No own colour: the inherited white, so white on white.
            (
                &[
                    ("div", "color:#fff"),
                    ("td", "background-color:currentcolor"),
                ],
                "",
            ),
            (
                &[
                    ("div", "color:#fff"),
                    ("td", "background-color:currentcolor"),
                    ("b", "color:#000"),
                ],
                "x",
            ),
            // `inherit` is the parent's colour, white on white (self-review).
            (
                &[("div", "color:#fff"), ("b", "color:#000;color:inherit")],
                "",
            ),
            (
                &[
                    ("div", "background-color:#000"),
                    (
                        "b",
                        "background-color:#fff;background-color:inherit;color:#000",
                    ),
                ],
                "",
            ),
            // A transparent own colour: the box isn't drawn, so the page shows.
            (
                &[
                    ("td", "color:transparent;background-color:currentcolor"),
                    ("b", "color:#000"),
                ],
                "x",
            ),
        ];
        for (html, expected) in nested {
            if visible(html, "x") != expected {
                wrong.push(format!("{html:?}: expected {expected:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// #2401 review round 1: relative colours whose result doesn't depend on
    /// an origin this can't compute (CSS Color 5 §4), relative colours from
    /// `currentcolor` resolved against the current colour, ones nested past
    /// the depth this reads, `from` with no whitespace after it (CSS Syntax
    /// §4.3: `from` is an ident, `#fff` a hash token), and
    /// `background-color:inherit` of a `currentcolor` background, which
    /// inherits the keyword (CSS Color 4 §6.4). Expected results by hand.
    #[test]
    fn relative_colours_and_inherited_currentcolor_as_a_browser_draws_them() {
        let mut wrong = Vec::new();
        let hidden = [
            // The channels are numbers: white, whatever the origin.
            "color:#fff;color:rgb(from accentcolor 255 255 255 / 1)",
            "color:rgb(from accentcolor 255 255 255)",
            "color:hsl(from accentcolor 0 0% 100% / 1)",
            "color:rgb(from currentcolor 255 255 255)",
            // From the frame's own white text: 90% white on white.
            "color:#fff;background-color:rgb(from currentcolor r g b / 0.9)",
            // Five deep: past what this reads, so read as possibly hiding.
            "color:rgb(from rgb(from rgb(from rgb(from rgb(from white r g b) r g b) r g b) r g b) r g b)",
            // No whitespace after `from`, or after the origin.
            "color:rgb(from#fff r g b)",
            "color:rgb(from rgb(255 255 255)r g b)",
            "color:hsl(from#fff h s l)",
            // Self-review: one palette colour in two spellings.
            "color:accentcolor;background-color:rgb(from accentcolor r g b / 1)",
            "color:rgb(from accentcolor r g 0);background-color:rgba(from accentcolor r g 0)",
            "color:rgb(from threedface r g 0);background-color:rgb(from buttonface r g 0)",
            "color:hsla(from highlight h s 50%);background-color:hsl(from highlight h s 50% / 100%)",
        ];
        for style in hidden {
            if !visible(&[("span", style)], "x").is_empty() {
                wrong.push(format!("shown: {style}"));
            }
        }
        let shown = [
            // A channel keyword as alpha on the palette's colour: can't tell.
            "color:rgb(from accentcolor r g b / r)",
            // Black from a palette colour's alpha: shown on white.
            "color:#fff;color:rgb(from accentcolor 0 0 0)",
            "color:#fff;color:rgb(from#000 r g b)",
        ];
        for style in shown {
            if visible(&[("span", style)], "x") != "x" {
                wrong.push(format!("hidden: {style}"));
            }
        }
        let nested: [(&[(&str, &str)], &str); 8] = [
            // Self-review: numbers from a palette colour's `currentcolor`
            // are white whatever it is.
            (
                &[
                    ("div", "color:accentcolor"),
                    ("a", "color:rgb(from currentcolor 255 255 255)"),
                ],
                "",
            ),
            // And a palette colour's own channels stay unpinned: shown.
            (
                &[
                    ("div", "color:accentcolor"),
                    ("a", "color:rgb(from currentcolor r g 0)"),
                ],
                "x",
            ),
            // 90% of the inherited white, on white.
            (
                &[
                    ("div", "color:#fff"),
                    ("a", "color:rgb(from currentcolor r g b / 0.9)"),
                ],
                "",
            ),
            // Alpha `r` of red is 255, clamped to 1: opaque red, shown.
            (
                &[
                    ("div", "color:#f00"),
                    ("a", "color:rgb(from currentcolor r g b / r)"),
                ],
                "x",
            ),
            // Alpha `g` of red is 0: transparent.
            (
                &[
                    ("div", "color:#f00"),
                    ("a", "color:rgb(from currentcolor r g b / g)"),
                ],
                "",
            ),
            // `inherit` copies the keyword: the child's own white, on white.
            (
                &[
                    ("td", "background-color:currentcolor;color:#000"),
                    ("b", "color:#fff;background-color:inherit"),
                ],
                "",
            ),
            // `unset` on a property that doesn't inherit is `initial`:
            // transparent, so the cell's black shows behind the white.
            (
                &[
                    ("td", "background-color:currentcolor;color:#000"),
                    ("b", "color:#fff;background-color:unset"),
                ],
                "x",
            ),
            (
                &[
                    ("td", "background:currentcolor;color:#000"),
                    ("b", "color:#fff;background:inherit"),
                ],
                "",
            ),
        ];
        for (html, expected) in nested {
            if visible(html, "x") != expected {
                wrong.push(format!("{html:?}: expected {expected:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// #2401 (same root cause, sibling 1): `bgcolor` and `<font color>` are
    /// read by HTML's rules for parsing a legacy colour value (HTML Standard,
    /// "common microsyntaxes"), not CSS: `ffffff` without `#` is white, and
    /// any word is some colour.
    #[test]
    fn colour_attributes_are_read_as_legacy_colours() {
        let seen = |html: &[(&str, &str, &str)]| {
            let mut v = Visibility::default();
            for (name, attr, value) in html {
                v.open(name, &[(*attr, (*value).to_owned())]);
            }
            let mut out = String::new();
            v.push_visible("x", &mut out);
            out
        };
        let mut wrong = Vec::new();
        for (html, expected) in [
            (&[("font", "color", "ffffff")][..], ""),
            (&[("font", "color", "FFFFFF")], ""),
            (&[("font", "color", " #fff ")], ""),
            (
                &[("td", "bgcolor", "000000"), ("font", "color", "#000")],
                "",
            ),
            // `fff` without `#` is three one-digit parts: #0f0f0f, near black.
            (&[("td", "bgcolor", "fff"), ("font", "color", "#111")], ""),
            (
                &[
                    ("td", "bgcolor", "chucknorris"),
                    ("font", "color", "#c00000"),
                ],
                "",
            ),
            (&[("font", "color", "transparent")], "x"),
            (&[("font", "color", "")], "x"),
            // Only whitespace is black (self-review): the standard fails
            // only on the empty string.
            (&[("td", "bgcolor", "#000"), ("font", "color", " ")], ""),
            (&[("td", "bgcolor", "  "), ("font", "color", "#000")], ""),
            (
                &[("td", "bgcolor", "ffffff"), ("font", "color", "000000")],
                "x",
            ),
        ] {
            if seen(html) != expected {
                wrong.push(format!("{html:?}: expected {expected:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// #2408: text in `<a href>` is drawn in the link colour by the
    /// WebView's UA rule `a:-webkit-any-link { color: -webkit-link }`:
    /// LinkText #0000EE, or VisitedText #551A8B once visited. The rule is on
    /// the `a` itself, so it beats an inherited colour and loses to the
    /// link's own `color` or a child's. `inherit`, `unset` and
    /// `currentcolor` on the link take its parent's colour; `revert` goes
    /// back to the UA rule. Every expected result is written by hand from
    /// those rules (CSS Cascade 4 §6, §7.3; CSS Color 4 §6.2, §6.4).
    #[test]
    fn link_text_is_drawn_in_the_link_colour() {
        type Html<'a> = &'a [(&'a str, &'a [(&'a str, &'a str)])];
        let seen = |html: Html| {
            let mut v = Visibility::default();
            for (name, attrs) in html {
                let attrs: Vec<(&str, String)> =
                    attrs.iter().map(|(n, v)| (*n, (*v).to_owned())).collect();
                v.open(name, &attrs);
            }
            let mut out = String::new();
            v.push_visible("x", &mut out);
            out
        };
        const HREF: (&str, &str) = ("href", "https://example.com/");
        let link: &[(&str, &str)] = &[HREF];
        let hidden: [Html; 17] = [
            &[
                ("a", link),
                ("span", &[("style", "background-color:#0000ee")]),
            ],
            &[
                ("a", link),
                ("span", &[("style", "background-color:LinkText")]),
            ],
            &[
                ("a", link),
                ("span", &[("style", "background-color:#551a8b")]),
            ],
            &[
                ("a", link),
                ("span", &[("style", "background-color:visitedtext")]),
            ],
            // Near enough to read as the same colour.
            &[
                ("a", link),
                ("span", &[("style", "background-color:#0000f0")]),
            ],
            &[("a", &[HREF, ("style", "background-color:#0000ee")])],
            // Its own `background:currentcolor` is the link colour.
            &[("a", &[HREF, ("style", "background:currentcolor")])],
            &[("a", &[HREF, ("style", "background-color:currentcolor")])],
            // A child inherits the link colour.
            &[
                ("a", link),
                (
                    "span",
                    &[("style", "color:currentcolor;background-color:#0000ee")],
                ),
            ],
            &[
                ("a", link),
                (
                    "span",
                    &[("style", "color:inherit;background-color:#0000ee")],
                ),
            ],
            // Revert on the child rolls back to no rule of its own: inherits.
            &[
                ("a", link),
                (
                    "span",
                    &[("style", "color:revert;background-color:#0000ee")],
                ),
            ],
            // An invalid `color` is dropped: the link colour stays.
            &[
                ("a", &[HREF, ("style", "color:bluish")]),
                ("span", &[("style", "background-color:#0000ee")]),
            ],
            // The UA rule on the `a` beats the colour it inherits.
            &[
                ("font", &[("color", "#fff")]),
                ("a", link),
                ("span", &[("style", "background-color:#0000ee")]),
            ],
            // `revert` on the link is the UA rule again.
            &[
                ("a", &[HREF, ("style", "color:#fff;color:revert")]),
                ("span", &[("style", "background-color:#0000ee")]),
            ],
            // `inherit` and `unset` on the link: the parent's white, on white.
            &[
                ("div", &[("style", "color:#fff")]),
                ("a", &[HREF, ("style", "color:inherit")]),
            ],
            &[
                ("div", &[("style", "color:#fff")]),
                ("a", &[HREF, ("style", "color:unset")]),
            ],
            // The inner of two links decides.
            &[
                ("a", &[HREF, ("style", "color:#fff")]),
                ("a", link),
                ("span", &[("style", "background-color:#0000ee")]),
            ],
        ];
        let shown: [Html; 12] = [
            &[("a", link)],
            &[("a", link), ("span", &[("style", "background-color:#fff")])],
            // Its own white on blue.
            &[
                ("a", &[HREF, ("style", "color:#fff")]),
                ("span", &[("style", "background-color:#0000ee")]),
            ],
            // No `href`: not a link, black on blue.
            &[
                ("a", &[]),
                ("span", &[("style", "background-color:#0000ee")]),
            ],
            &[
                ("a", &[("name", "top")]),
                ("span", &[("style", "background-color:#0000ee")]),
            ],
            // A child's own colour.
            &[
                ("a", link),
                ("span", &[("style", "color:#fff;background-color:#0000ee")]),
            ],
            &[
                ("a", link),
                ("font", &[("color", "#fff")]),
                ("span", &[("style", "background-color:#0000ee")]),
            ],
            // An ancestor's white doesn't reach the link: blue on white.
            &[("div", &[("style", "color:#fff")]), ("a", link)],
            &[("font", &[("color", "#fff")]), ("a", link)],
            &[
                ("div", &[("style", "color:#fff")]),
                ("a", &[HREF, ("style", "color:revert")]),
            ],
            &[
                ("div", &[("style", "color:#fff")]),
                ("a", &[HREF, ("style", "color:revert-layer")]),
            ],
            // `initial` is CanvasText, black, on the white page.
            &[
                ("div", &[("style", "color:#fff")]),
                ("a", &[HREF, ("style", "color:initial")]),
            ],
        ];
        let mut wrong = Vec::new();
        for html in hidden {
            if !seen(html).is_empty() {
                wrong.push(format!("shown: {html:?}"));
            }
        }
        for html in shown {
            if seen(html) != "x" {
                wrong.push(format!("hidden: {html:?}"));
            }
        }
        // `<font color>` inside the link, on the link colour.
        if !seen(&[
            ("div", &[("style", "background-color:#0000ee")]),
            ("a", link),
            ("font", &[("color", "#0000ee")]),
        ])
        .is_empty()
        {
            wrong.push("shown: font in a link on blue".into());
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// #2406: a `background` shorthand naming no colour resets the
    /// background colour to transparent (CSS Backgrounds 3), so what is
    /// behind shows; an invalid word is dropped and the earlier one stays.
    #[test]
    fn a_background_shorthand_with_no_colour_resets_it() {
        let mut wrong = Vec::new();
        for html in [
            &[("span", "color:#fff;background-color:#000;background:none")][..],
            &[("span", "color:#fff;background-color:#000;background:center")],
            &[("span", "color:#fff;background-color:#000;background:REPEAT")],
            &[(
                "span",
                "color:#fff;background-color:#000;background:none !important",
            )],
            &[("span", "color:#fff;background-color:#000;BACKGROUND: None ")],
            &[(
                "span",
                "color:#fff;background-color:#000;background:initial",
            )],
            // No parent: the page's background, as #2404 decided.
            &[(
                "span",
                "color:#fff;background-color:#000;background:inherit",
            )],
            &[(
                "span",
                "color:#fff;background:#000 !important;background:none !important",
            )],
        ] {
            if !visible(html, "x").is_empty() {
                wrong.push(format!("shown {html:?}"));
            }
        }
        for html in [
            &[("span", "background:none;background-color:#000;color:#fff")][..],
            // The reset shows the ancestor's background, not the page.
            &[
                ("td", "background-color:#000"),
                ("span", "color:#fff;background-color:#f00;background:none"),
            ],
            // Invalid: dropped, the earlier colour stays.
            &[("span", "color:#fff;background-color:#000;background:foo")],
            &[(
                "span",
                "color:#fff;background-color:#000;background:\u{a0}none",
            )],
            // `none` is no colour for the longhand: dropped.
            &[(
                "span",
                "color:#fff;background-color:#000;background-color:none",
            )],
            // An important colour wins over a later normal reset.
            &[(
                "span",
                "color:#fff;background-color:#000 !important;background:none",
            )],
        ] {
            if visible(html, "x") != "x" {
                wrong.push(format!("hidden {html:?}"));
            }
        }
        // The style wins over `bgcolor`, so the reset applies to it too.
        let mut v = Visibility::default();
        v.open(
            "td",
            &[
                ("bgcolor", "#000".to_owned()),
                ("style", "color:#fff;background:none".to_owned()),
            ],
        );
        let mut out = String::new();
        v.push_visible("x", &mut out);
        if !out.is_empty() {
            wrong.push("shown: bgcolor then background:none".to_owned());
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// #2406 self-review: the sanitiser keeps a `background` of several
    /// letter words (`is_colour` reads it without spaces). A valid one
    /// sets the colour it names, or transparent; an invalid one is dropped
    /// whole, as a browser does, so the earlier colour stays.
    #[test]
    fn a_background_shorthand_of_several_words_is_read_whole() {
        let mut wrong = Vec::new();
        for value in [
            "none repeat",
            "left top",
            "top left",
            "center center",
            "left center",
            "repeat space fixed none center",
            "round round",
            "none  REPEAT",
            "white none",
            "none white repeat",
            "text",
            "none text",
            "text fixed",
            "white text left top",
            "black text",
            "text black fixed",
        ] {
            let style = format!("color:#fff;background-color:#000;background:{value}");
            if !visible(&[("span", &style)], "x").is_empty() {
                wrong.push(format!("shown: {style}"));
            }
        }
        for value in [
            "none none",
            "left right",
            "top bottom",
            "left none top",
            "repeat none repeat",
            "fixed scroll",
            "black white",
            "none foo",
            "black none black",
            "repeat round space",
            "left top center",
            "text text",
            "text none text",
        ] {
            let style = format!("color:#fff;background-color:#000;background:{value}");
            if visible(&[("span", &style)], "x") != "x" {
                wrong.push(format!("hidden: {style}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// #2406: the words that reset it are valid `background` words that
    /// reach this (letters only, as `is_colour` keeps) and no colour.
    #[test]
    fn background_words_are_letters_and_no_colour() {
        for word in BACKGROUND_WORDS {
            assert!(word.chars().all(|c| c.is_ascii_lowercase()), "{word}");
            assert!(parse_colour(word).is_none(), "{word}");
        }
    }

    /// #2407: Chromium's own colour keywords, which the sanitiser keeps on
    /// `color` and `background-color`, are read as the WebView draws them:
    /// `-webkit-link` as LinkText, `-webkit-activelink` as ActiveText,
    /// `-webkit-text` as CanvasText, `-webkit-focus-ring-color` as a palette
    /// colour. Any other prefixed word is no colour, so the earlier stays.
    #[test]
    fn webkit_colour_keywords_hide_text_as_the_webview_draws_them() {
        let mut wrong = Vec::new();
        for style in [
            "background-color:#0000ee;color:#fff;color:-webkit-link",
            "color:-webkit-link;background-color:linktext",
            "color:-webkit-activelink;background-color:#f00",
            "color:-webkit-text;background-color:#000",
            "color:-webkit-focus-ring-color;background-color:-webkit-focus-ring-color",
            "background-color:#0000EE;COLOR:-WebKit-Link",
            "color:-webkit-link;background-color:rgb(from -webkit-link r g b)",
            "color:#fff;color:-webkit-foo",
            "color:#fff;color:-moz-default-color",
            "color:#fff;color:-internal-quirk-inherit",
        ] {
            if !visible(&[("span", style)], "x").is_empty() {
                wrong.push(format!("shown: {style}"));
            }
        }
        for style in [
            "color:-webkit-link;background-color:#fff",
            "color:-webkit-focus-ring-color",
            "color:-moz-default-color",
            "background-color:#000;color:#fff;color:-webkit-text-x",
        ] {
            if visible(&[("span", style)], "x") != "x" {
                wrong.push(format!("hidden: {style}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// #2408 self-review: a link's background transparent in one link state
    /// only shows the one behind it in that state, and is drawn in the other.
    #[test]
    fn a_link_background_transparent_in_one_state_shows_what_is_behind() {
        let seen = |bg: &str, own: &str| {
            let mut v = Visibility::default();
            v.open("div", &[("style", format!("background-color:{bg}"))]);
            v.open(
                "a",
                &[
                    ("href", "https://example.com/".to_owned()),
                    ("style", format!("background-color:{own}")),
                ],
            );
            let mut out = String::new();
            v.push_visible("x", &mut out);
            out
        };
        // Unvisited: red 0 is alpha 0, so the blue behind shows, blue on
        // blue. Visited: alpha 1, purple on white.
        assert_eq!(
            seen("#0000ee", "rgb(from currentcolor 255 255 255 / r)"),
            ""
        );
        // Unvisited: transparent, blue on white. Visited: purple on blue.
        assert_eq!(seen("#fff", "rgb(from currentcolor 0 0 238 / r)"), "x");
    }

    /// #2416 self-review: outside a link `-webkit-link` is LinkText only,
    /// as Chromium draws VisitedText for it inside a visited link alone.
    #[test]
    fn webkit_link_outside_a_link_is_the_unvisited_colour() {
        let seen = |outer: &[(&str, String)], inner: &[(&str, String)]| {
            let mut v = Visibility::default();
            v.open("td", &[("style", "background-color:#551a8b".to_owned())]);
            v.open("div", outer);
            v.open("a", inner);
            let mut out = String::new();
            v.push_visible("x", &mut out);
            out
        };
        let href = ("href", "https://example.com/".to_owned());
        // The div is transparent (r of LinkText is 0): the visited link is
        // purple on the td's purple.
        let div = [(
            "style",
            "background-color:rgb(from -webkit-link 255 255 255 / r)".to_owned(),
        )];
        assert_eq!(seen(&div, std::slice::from_ref(&href)), "");
        // A div in `-webkit-link` gives LinkText to the text it holds: on a
        // purple background it is seen, though a visited link's would not be.
        let div = [("style", "color:-webkit-link".to_owned())];
        let span_like = [href.clone(), ("style", "color:inherit".to_owned())];
        assert_eq!(seen(&div, &span_like), "x");
    }

    /// #1123: text pushed past reach right or down by anything that moves it, not only a left
    /// margin, at the declaring element's own font and the largest plausible viewport.
    #[test]
    fn text_pushed_past_reach_by_any_offset_is_hidden() {
        // Every wrong case is listed, not just the first.
        let mut wrong = Vec::new();
        for html in [
            &[("p", "padding-left:20000px")][..],
            &[("p", "padding:0 0 0 20000px")],
            &[("p", "padding:20000px 0 0")],
            &[("p", "margin-top:20000px")],
            &[("p", "border-left:20000px solid")],
            &[("p", "border-top:solid #9999ff 20000px")],
            &[("p", "border-width:0 0 0 20000px;border-style:solid")],
            &[("table", "border-spacing:20000px"), ("td", "")],
            &[("p", "line-height:20000px")],
            &[("p", "font-size:96px;line-height:105")],
            // Item 3: the spec's example, read at its own font (12,000 px).
            &[("span", "font-size:200px;padding-left:60em")],
            // An ancestor's `em` is its own font's, not the innermost one's.
            &[
                ("div", "font-size:200px;margin-left:60em"),
                ("span", "font-size:16px"),
            ],
            &[
                ("div", "font-size:50px;text-indent:3em"),
                ("span", "font-size:10px"),
            ],
            &[("p", "margin-left:800vw")],
            &[("p", "padding-left:1000svw")],
        ] {
            if !visible(html, "x").is_empty() {
                wrong.push(format!("shown {html:?}"));
            }
        }
        for html in [
            &[("p", "padding-left:9000px")][..],
            &[("p", "padding:10px 20px")],
            &[("p", "margin-right:20000px")],
            &[("p", "padding-right:20000px")],
            &[("p", "padding:0 20000px 20000px 0")],
            &[("p", "border:2px solid #9999ff")],
            &[("p", "line-height:1.5")],
            &[("p", "letter-spacing:2px")],
            &[
                ("div", "font-size:10px;margin-left:60em"),
                ("span", "font-size:200px"),
            ],
            &[("p", "margin-left:700vw")],
        ] {
            if visible(html, "x") != "x" {
                wrong.push(format!("hidden {html:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// #1123 self-review: each offset read as a browser reads it. The line
    /// height in `font`; a unitless line height at the font it's inherited
    /// down to; `lh` and a `%` at what they are; only the last declaration of
    /// a property; no top side on a plain inline element; `border-spacing`
    /// only on a table.
    #[test]
    fn reach_reads_each_offset_as_a_browser_does() {
        let mut wrong = Vec::new();
        for html in [
            &[("p", "font:200px/60 a")][..],
            &[("div", "line-height:60"), ("span", "font-size:200px")],
            &[("p", "line-height:9000px;padding-left:100lh")],
            &[("div", "width:9000px"), ("p", "padding-left:500%")],
            &[("p", "font-size:200px;line-height:6000%")],
            &[("span", "display:block;font-size:200px;margin-top:60em")],
            &[("p", "padding-left:0;padding-left:20000px")],
        ] {
            if !visible(html, "x").is_empty() {
                wrong.push(format!("shown {html:?}"));
            }
        }
        for html in [
            &[("p", "font:16px/60 a")][..],
            &[("div", "line-height:60"), ("span", "font-size:16px")],
            &[("p", "padding-left:1lh")],
            &[("p", "padding-left:100%")],
            &[("span", "font-size:200px;margin-top:60em")],
            &[("a", "padding:20000px 0 0")],
            &[("p", "font-size:200px;padding-left:60em;padding-left:0")],
            &[("p", "border-spacing:20000px")],
        ] {
            if visible(html, "x") != "x" {
                wrong.push(format!("hidden {html:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// #1716 review: a declaration replaces every longhand it sets, a
    /// shorthand's and a keyword's included, and one a browser drops
    /// replaces nothing.
    #[test]
    fn a_later_declaration_replaces_every_offset_it_sets() {
        let mut wrong = Vec::new();
        for html in [
            // The review's example: 2em at an inherited 9000px font, then the left side reset.
            &[
                ("div", "font-size:9000px"),
                ("p", "padding:0 0 0 2em;padding-left:0"),
            ][..],
            &[("p", "padding-left:20000px;padding:0")],
            &[("p", "margin-left:20000px;margin-left:auto")],
            &[("p", "margin:20000px;margin:auto")],
            &[("p", "margin-top:20000px;margin:0 auto")],
            &[("p", "border-left:20000px solid;border:none")],
            &[(
                "p",
                "border-width:20000px;border-style:solid;border-width:thin",
            )],
            &[("p", "line-height:20000px;line-height:normal")],
            // `font` resets the line height to `normal` when it names none.
            &[("p", "line-height:20000px;font:16px a")],
        ] {
            if visible(html, "x") != "x" {
                wrong.push(format!("hidden {html:?}"));
            }
        }
        for html in [
            // Dropped by a browser, so the length before stands.
            &[("p", "padding-left:20000px;padding-left:wide")][..],
            &[("p", "margin-left:20000px;margin-left:auto auto")],
            &[("p", "line-height:20000px;line-height:tall")],
            &[("p", "border-left:20000px solid;border:wide")],
            // A longhand after its shorthand replaces only its own side.
            &[("p", "padding:20000px 0 0;padding-left:0")],
        ] {
            if !visible(html, "x").is_empty() {
                wrong.push(format!("shown {html:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// #1716 review: a border is 0 wide unless its style draws it, as a
    /// browser computes it; `border`, `border-top` and `border-left` reset the
    /// style they don't name to `none`.
    #[test]
    fn a_border_moves_text_only_when_drawn() {
        let mut wrong = Vec::new();
        for html in [
            &[("p", "border-width:0 0 0 20000px")][..],
            &[("p", "border-left:20000px")],
            &[("p", "border-left:20000px none")],
            &[("p", "border-left:20000px hidden")],
            &[("p", "border-style:solid;border:20000px")],
            &[("p", "border-left:20000px solid;border-style:none")],
            &[("p", "border-style:solid none;border-width:0 0 0 20000px")],
        ] {
            if visible(html, "x") != "x" {
                wrong.push(format!("hidden {html:?}"));
            }
        }
        for html in [
            &[("p", "border-style:solid;border-width:0 0 0 20000px")][..],
            &[("p", "border-style:none solid;border-width:0 0 0 20000px")],
            &[(
                "p",
                "border-style:none none none dotted;border-left-width:0;border-width:0 0 0 20000px",
            )],
            &[("p", "border:20000px double")],
            &[("p", "border-top:groove 20000px")],
        ] {
            if !visible(html, "x").is_empty() {
                wrong.push(format!("shown {html:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// #1716 review: a positive `letter-spacing` or `word-spacing` leaves the
    /// first letter or word in place, so the text is still seen.
    #[test]
    fn positive_spacing_leaves_the_text_start_in_place() {
        for html in [
            &[("p", "letter-spacing:20000px")][..],
            &[("p", "word-spacing:20000px")],
            &[("span", "font-size:200px;letter-spacing:60em")],
        ] {
            assert_eq!(visible(html, "evil.example"), "evil.example", "{html:?}");
        }
    }

    /// #1716 review: a float is block-level whatever its `display`, and
    /// `border-spacing` applies to anything displayed as a table.
    #[test]
    fn floats_and_display_tables_are_read_as_a_browser_does() {
        let mut wrong = Vec::new();
        for html in [
            &[(
                "span",
                "float:left;display:inline;font-size:200px;margin-top:60em",
            )][..],
            &[("span", "display:inline;float:right;padding-top:20000px")],
            &[
                ("div", "display:table;border-spacing:20000px"),
                ("span", ""),
            ],
            &[("span", "display:inline-table;border-spacing:20000px")],
        ] {
            if !visible(html, "x").is_empty() {
                wrong.push(format!("shown {html:?}"));
            }
        }
        for html in [
            &[(
                "span",
                "float:left;float:none;display:inline;padding-top:20000px",
            )][..],
            &[
                ("table", "display:block;border-spacing:20000px"),
                ("td", ""),
            ],
        ] {
            if visible(html, "x") != "x" {
                wrong.push(format!("hidden {html:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// #1716 self-review: a declaration a browser drops replaces nothing,
    /// whatever numbers it holds; only a value the property takes does.
    #[test]
    fn only_a_valid_declaration_replaces_an_offset() {
        let mut wrong = Vec::new();
        for html in [
            &[
                ("div", "font-size:9000px"),
                ("span", "padding-left:2em;padding-left:0 0"),
            ][..],
            &[("p", "padding-left:20000px;padding:0 foo")],
            &[("p", "padding-left:20000px;padding-left:0foo")],
            &[("p", "padding-left:20000px;padding-left:-1px")],
            &[("p", "margin-left:20000px;margin-left:1")],
            &[("p", "border-left:20000px solid;border:0 wide")],
            &[("p", "border-left:20000px solid;border:0 solid solid")],
            &[("p", "line-height:20000px;line-height:1 1")],
            // `font` with no family is dropped, its size too.
            &[
                ("div", "font-size:200px"),
                ("p", "line-height:60;font:16px"),
            ],
            &[("p", "line-height:20000px;font:16px")],
            &[("p", "line-height:20000px;font:16px/tall a")],
            // Valid, and past reach.
            &[("p", "border-left:20000px solid rgb(0, 0, 0)")],
            &[("p", "font:italic bold 16px/20000px \"Univers LT\", serif")],
        ] {
            if !visible(html, "x").is_empty() {
                wrong.push(format!("shown {html:?}"));
            }
        }
        for html in [
            &[("p", "padding-left:20000px;padding:0 0 0 0")][..],
            &[("p", "margin-left:20000px;margin:0 auto")],
            &[(
                "p",
                "border-left:20000px solid;border:1px solid rgb(0, 0, 0)",
            )],
            &[("p", "line-height:20000px;font:bold 16px/1.2 a")],
            &[("p", "line-height:20000px;font:16px / normal a")],
            &[("p", "line-height:20000px;font:caption")],
        ] {
            if visible(html, "x") != "x" {
                wrong.push(format!("hidden {html:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// #1716 self-review: an `!important` declaration wins over a normal
    /// one, wherever it is.
    #[test]
    fn an_important_offset_wins_over_a_later_normal_one() {
        let mut wrong = Vec::new();
        for html in [
            &[
                ("div", "font-size:9000px"),
                ("span", "padding-left:2em !important;padding-left:0"),
            ][..],
            &[("p", "padding-left:20000px!important;padding:0")],
            &[(
                "p",
                "border-style:solid !important;border-width:0 0 0 20000px;border-style:none",
            )],
        ] {
            if !visible(html, "x").is_empty() {
                wrong.push(format!("shown {html:?}"));
            }
        }
        for html in [
            &[(
                "p",
                "padding-left:20000px !important;padding-left:0 !important",
            )][..],
            &[("p", "padding-left:0 !important;padding-left:20000px")],
        ] {
            if visible(html, "x") != "x" {
                wrong.push(format!("hidden {html:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// #1716 self-review: `inherit` takes the parent's offset and border
    /// style; `initial` and `unset` reset them.
    #[test]
    fn inherit_takes_the_parents_offset() {
        let mut wrong = Vec::new();
        for html in [
            &[
                ("div", "font-size:9000px;border-style:solid"),
                (
                    "span",
                    "display:block;border-width:0 0 0 2em;border-style:inherit",
                ),
            ][..],
            // The span's top padding moves nothing (inline); the div's inherited one does.
            &[
                ("span", "padding-top:20000px"),
                ("div", "padding-top:inherit"),
            ],
            &[
                ("span", "font-size:9000px;margin-top:2em"),
                ("div", "margin:inherit"),
            ],
            &[
                ("span", "border-top:20000px solid"),
                ("div", "border-top:inherit"),
            ],
        ] {
            if !visible(html, "x").is_empty() {
                wrong.push(format!("shown {html:?}"));
            }
        }
        for html in [
            &[
                ("span", "padding-top:20000px"),
                ("div", "padding-top:initial"),
            ][..],
            &[
                ("span", "padding-top:20000px"),
                ("div", "padding-top:unset"),
            ],
            &[("p", "padding-left:20000px;padding-left:initial")],
            &[(
                "p",
                "border-style:solid;border-width:0 0 0 20000px;border-style:initial",
            )],
            // A width under a border that isn't drawn is 0, so 0 is inherited.
            &[
                ("span", "border-top-width:20000px"),
                ("div", "border-top:inherit"),
            ],
            &[
                ("span", "border-top:20000px"),
                ("div", "border-top:inherit"),
            ],
        ] {
            if visible(html, "x") != "x" {
                wrong.push(format!("hidden {html:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// #1744 self-review: a border this can't read whole (a colour it
    /// doesn't know, words written together) still counts its width, and
    /// replaces nothing.
    #[test]
    fn an_unread_border_still_counts_its_width() {
        let mut wrong = Vec::new();
        for html in [
            &[("p", "border-left:20000px solid currentcolor")][..],
            &[("p", "border:20000px solid#000")],
            &[("p", "border-left:20000px rgb(0,0,0)solid")],
            &[("p", "border-top:20000px solid canvastext;display:block")],
            &[("p", "border-left:20000px solid;border-left:0 solid#000")],
            &[(
                "p",
                "border-style:none;border-left:20000px currentcolor solid",
            )],
        ] {
            if !visible(html, "x").is_empty() {
                wrong.push(format!("shown {html:?}"));
            }
        }
        for html in [
            // `currentcolor` is read as a colour since #2401: a border a
            // browser takes, whose 0 width replaces the earlier one.
            &[(
                "p",
                "border-left:20000px solid;border-left:0 solid currentcolor",
            )][..],
            // #2407: Chromium's colour keywords are colours too.
            &[(
                "p",
                "border-left:20000px solid;border-left:0 solid -webkit-link",
            )],
            // No style that draws, so no width.
            &[("p", "border-left:20000px currentcolor")][..],
            &[("p", "border-left:20000px none currentcolor")],
            &[("p", "border-left:1px solid currentcolor")],
        ] {
            if visible(html, "x") != "x" {
                wrong.push(format!("hidden {html:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// #1744 self-review: `font` takes `oblique` with an angle, each kind of
    /// word before the size once, and only a family list a browser keeps.
    #[test]
    fn font_reads_like_a_browser() {
        let mut wrong = Vec::new();
        for html in [
            // Dropped: nothing replaces the line height.
            &[("p", "line-height:20000px;font:bold bold 16px a")][..],
            &[("p", "line-height:20000px;font:italic oblique 16px a")],
            &[(
                "p",
                "line-height:20000px;font:normal normal normal normal normal 16px a",
            )],
            &[("p", "line-height:20000px;font:16px 1")],
            &[("p", "line-height:20000px;font:16px a 1px")],
            &[("p", "line-height:20000px;font:16px a,")],
            &[("p", "line-height:20000px;font:16px \"a")],
            &[("p", "line-height:20000px;font:oblique 100deg 16px a")],
            // #1748 review: names a browser won't take unquoted (CSS Fonts 4
            // §2.1), so the `font` is dropped and the line height stays.
            &[("p", "line-height:20000px;font:16px inherit")],
            &[("p", "line-height:20000px;font:16px initial")],
            &[("p", "line-height:20000px;font:16px unset, serif")],
            &[("p", "line-height:20000px;font:16px a, revert-layer")],
            &[("p", "line-height:20000px;font:16px default")],
            &[("p", "line-height:20000px;font:16px INHERIT")],
            &[("p", "line-height:20000px;font:16px -webkit-body a")],
            &[("p", "line-height:20000px;font:16px serif a")],
            // The review's case: the span's line height is 104 x 100px.
            &[
                ("p", "line-height:104;font:16px inherit"),
                ("span", "font-size:100px"),
            ],
            // Kept, and past reach.
            &[("p", "font:oblique 10deg 16px/20000px a")],
            &[("p", "font:oblique -0.1turn bold 16px/20000px a")],
        ] {
            if !visible(html, "x").is_empty() {
                wrong.push(format!("shown {html:?}"));
            }
        }
        for html in [
            &[("p", "line-height:20000px;font:oblique 10deg 16px a")][..],
            &[("p", "line-height:20000px;font:oblique 16px a")],
            &[("p", "line-height:20000px;font:normal bold 16px a")],
            &[(
                "p",
                "line-height:20000px;font:italic small-caps 700 condensed 16px a",
            )],
            &[(
                "p",
                "line-height:20000px;font:16px \"Univers LT\", Times New Roman, serif",
            )],
            &[("p", "line-height:20000px;font:16px 'a, b'")],
            // Quoted, or a generic family alone: kept.
            &[("p", "line-height:20000px;font:16px \"inherit\"")],
            &[("p", "line-height:20000px;font:16px 'serif a'")],
            &[("p", "line-height:20000px;font:16px a, serif")],
            &[("p", "line-height:20000px;font:16px monospace")],
            // A reserved word in a longer name, a generic after the first
            // word, or a word Blink doesn't read as a generic: one name.
            &[("p", "line-height:20000px;font:16px a Inherit")],
            &[("p", "line-height:20000px;font:16px a default")],
            &[("p", "line-height:20000px;font:16px a monospace")],
            &[("p", "line-height:20000px;font:16px ui-serif a")],
            &[("p", "line-height:20000px;font:16px emoji a")],
        ] {
            if visible(html, "x") != "x" {
                wrong.push(format!("hidden {html:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// #1748 review: `font-size` and `font` set to `inherit`, `unset` or
    /// `revert` take the parent's size, not one declared before them;
    /// `initial` is `medium`, 16px.
    #[test]
    fn a_global_font_size_takes_the_parents_or_the_initial() {
        let big = ("div", "font-size:100px");
        let mut wrong = Vec::new();
        for p in [
            "font-size:16px;font:inherit;padding-left:104em",
            "font-size:16px;font-size:inherit;padding-left:104em",
            "font-size:16px;font-size:unset;padding-left:104em",
            "font-size:16px;font-size:revert;padding-left:104em",
            "font:16px a;font:unset;padding-left:104em",
            // `math` outside MathML is the parent's size too.
            "font-size:16px;font-size:math;padding-left:104em",
        ] {
            if !visible(&[big, ("p", p)], "x").is_empty() {
                wrong.push(format!("shown {p:?}"));
            }
        }
        for p in [
            "font-size:initial;padding-left:104em",
            "font:initial;padding-left:104em",
        ] {
            if visible(&[big, ("p", p)], "x") != "x" {
                wrong.push(format!("hidden {p:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// #1744 self-review: a `border-style` a browser drops (a word that is
    /// no style) changes nothing.
    #[test]
    fn an_invalid_border_style_changes_nothing() {
        let wide = "border-width:0 0 0 20000px;border-style:solid";
        let mut wrong = Vec::new();
        for style in [
            format!("{wide};border-style:none none foo"),
            format!("{wide};border-style:none 1px"),
            format!("{wide};border-style:none none none none none"),
        ] {
            if !visible(&[("p", &style)], "x").is_empty() {
                wrong.push(format!("shown {style:?}"));
            }
        }
        for style in [
            format!("{wide};border-style:none"),
            format!("{wide};border-style:solid none"),
        ] {
            if visible(&[("p", &style)], "x") != "x" {
                wrong.push(format!("hidden {style:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// #1744 self-review: `border-spacing` is inherited, so a table takes
    /// its parent's unless it sets its own.
    #[test]
    fn a_table_inherits_border_spacing() {
        let mut wrong = Vec::new();
        for html in [
            &[("div", "border-spacing:20000px"), ("table", ""), ("td", "")][..],
            &[
                ("div", "border-spacing:20000px"),
                ("div", ""),
                ("table", ""),
                ("td", ""),
            ],
            &[
                ("div", "border-spacing:20000px"),
                ("table", "border-spacing:unset"),
                ("td", ""),
            ],
            &[
                ("div", "border-spacing:20000px"),
                ("table", "border-spacing:revert"),
                ("td", ""),
            ],
        ] {
            if !visible(html, "x").is_empty() {
                wrong.push(format!("shown {html:?}"));
            }
        }
        for html in [
            &[
                ("div", "border-spacing:20000px"),
                ("table", "border-spacing:0"),
                ("td", ""),
            ][..],
            &[
                ("div", "border-spacing:20000px"),
                ("table", "border-spacing:initial"),
                ("td", ""),
            ],
        ] {
            if visible(html, "x") != "x" {
                wrong.push(format!("hidden {html:?}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// #1716 self-review: one element keeps at most one length per longhand,
    /// however many numbers its style holds, so the check stays one pass.
    #[test]
    fn an_element_keeps_one_length_per_longhand() {
        let numbers = "1 ".repeat(50_000);
        let repeated = "padding-left:1px;".repeat(10_000);
        for style in [
            format!("line-height:{numbers}"),
            format!("padding-left:{numbers}"),
            format!("border-spacing:{numbers}"),
            repeated,
            "margin:1px 2px 3px 4px;padding:1px 2px 3px 4px;border:1px solid;\
             border-spacing:1px 2px;line-height:2"
                .to_owned(),
            "border-left:1px currentcolor solid;".repeat(10_000),
            format!("border-left:{} currentcolor", "1px ".repeat(50_000)),
        ] {
            let frame = Frame::new("p", &[("style", style.clone())], None);
            assert!(
                frame.reach.len() <= 9,
                "{}: {}",
                &style[..40],
                frame.reach.len()
            );
        }
    }
}
