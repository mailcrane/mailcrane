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
//!   100px or 5em or more.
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

use super::colour::{parse_colour, Rgba};
use super::{invisible_in_link_text, split_important};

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
];

/// Allowed properties that can't hide text, with the reason in a word:
/// sizes and overflow leave text spilling out visibly (`overflow` is never
/// `hidden` or `clip`); `display` is never `none`; the rest only shape or
/// align text that stays drawn.
#[cfg(test)]
const CANT_HIDE: &[&str] = &[
    "font-family",
    "font-style",
    "font-variant",
    "font-weight",
    "line-height",
    "text-align",
    "text-decoration",
    "text-transform",
    "white-space",
    "direction",
    "margin-top",
    "margin-bottom",
    "padding",
    "padding-top",
    "padding-right",
    "padding-bottom",
    "padding-left",
    "border",
    "border-top",
    "border-right",
    "border-bottom",
    "border-left",
    "border-color",
    "border-style",
    "border-width",
    "border-radius",
    "border-collapse",
    "border-spacing",
    "width",
    "height",
    "min-width",
    "max-width",
    "min-height",
    "max-height",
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
        match self {
            Self::Px(p) => p,
            Self::Em(e) => e * font_px,
            Self::Percent(p) => p * 4.0,
        }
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
    let d = super::css_number::single(v)?;
    let n = d.value;
    match d.unit.as_str() {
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
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum FontSize {
    Px(f32),
    /// A multiple of the parent's size (`em`, `%`, `smaller`).
    Times(f32),
}

fn parse_font_size(v: &str) -> Option<FontSize> {
    let v = v.trim();
    if let Some(p) = v.strip_suffix('%') {
        return p
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|n| n.is_finite())
            .map(|n| FontSize::Times(n / 100.0));
    }
    let keyword = match v {
        "xx-small" => Some(FontSize::Px(9.0)),
        "x-small" => Some(FontSize::Px(10.0)),
        "small" => Some(FontSize::Px(13.0)),
        "medium" => Some(FontSize::Px(16.0)),
        "large" => Some(FontSize::Px(18.0)),
        "x-large" => Some(FontSize::Px(24.0)),
        "xx-large" => Some(FontSize::Px(32.0)),
        "xxx-large" => Some(FontSize::Px(48.0)),
        "smaller" => Some(FontSize::Times(0.83)),
        "larger" => Some(FontSize::Times(1.2)),
        _ => None,
    };
    keyword.or_else(|| {
        parse_len(v).map(|l| match l {
            Len::Px(p) => FontSize::Px(p),
            Len::Em(e) => FontSize::Times(e),
            Len::Percent(p) => FontSize::Times(p / 100.0),
        })
    })
}

/// The size in a `font` shorthand: the first word that is a size, before an
/// optional `/line-height`. A bare number other than 0 is a weight.
fn font_shorthand_size(v: &str) -> Option<FontSize> {
    v.split_whitespace()
        .filter_map(|word| word.split('/').next())
        .find_map(parse_font_size)
}

/// The `<font size>` attribute, 1 to 7.
fn font_attr_size(v: &str) -> Option<FontSize> {
    let px = match v.trim() {
        "1" => 10.0,
        "2" => 13.0,
        "3" => 16.0,
        "4" => 18.0,
        "5" => 24.0,
        "6" => 32.0,
        "7" => 48.0,
        _ => return None,
    };
    Some(FontSize::Px(px))
}

/// The left and right values of a `margin` shorthand (1 to 4 values).
fn margin_sides(v: &str) -> (Option<Len>, Option<Len>) {
    let parts: Vec<Option<Len>> = v.split_whitespace().map(parse_len).collect();
    match parts.as_slice() {
        [all] => (*all, *all),
        [_, lr] | [_, lr, _] => (*lr, *lr),
        [_, right, _, left] => (*left, *right),
        _ => (None, None),
    }
}

/// One open element and the inline styles of its that matter here.
#[derive(Debug, Default)]
struct Frame {
    name: String,
    font: Option<FontSize>,
    color: Option<Rgba>,
    background: Option<Rgba>,
    letter_spacing: Option<Len>,
    word_spacing: Option<Len>,
    text_indent: Option<Len>,
    vertical_align: Option<Len>,
    margin_left: Option<Len>,
    margin_right: Option<Len>,
    /// `display:inline|inline-block|table-cell` or `float:left|right`: it
    /// sits beside what's around it instead of starting a new line.
    inline_level: bool,
    /// A line break or block has started inside it, so its first line (the
    /// one `text-indent` moves) is over.
    past_first_line: bool,
}

impl Frame {
    fn new(name: &str, attrs: &[(&str, String)]) -> Self {
        let mut frame = Self {
            name: name.to_owned(),
            ..Self::default()
        };
        for (attr, value) in attrs {
            match *attr {
                "bgcolor" => frame.background = parse_colour(value).or(frame.background),
                "color" if name == "font" => frame.color = parse_colour(value).or(frame.color),
                "size" if name == "font" => frame.font = font_attr_size(value).or(frame.font),
                _ => {}
            }
        }
        // The style attribute wins over the presentational ones.
        if let Some((_, style)) = attrs.iter().find(|(a, _)| *a == "style") {
            frame.read_style(style);
        }
        frame
    }

    fn read_style(&mut self, style: &str) {
        for declaration in style.split(';') {
            let Some((name, value)) = declaration.split_once(':') else {
                continue;
            };
            let name = name.trim().to_ascii_lowercase();
            let value = split_important(value.trim()).0.trim().to_ascii_lowercase();
            let value = value.as_str();
            match name.as_str() {
                "font-size" => self.font = parse_font_size(value).or(self.font),
                "font" => self.font = font_shorthand_size(value).or(self.font),
                "color" => self.color = parse_colour(value).or(self.color),
                "background-color" | "background" => {
                    self.background = parse_colour(value).or(self.background);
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
                "display" => {
                    self.inline_level = matches!(value, "inline" | "inline-block" | "table-cell");
                }
                "float" if matches!(value, "left" | "right") => self.inline_level = true,
                _ => {}
            }
        }
    }

    fn negative_margin(&self) -> bool {
        [self.margin_left, self.margin_right]
            .iter()
            .flatten()
            .any(|m| m.px(DEFAULT_FONT_PX) < 0.0)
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
    /// The element just closed pulled what follows over a space.
    drop_leading_space: bool,
}

impl Visibility {
    /// An opening tag. Returns whether it separates text either side of it
    /// (a block or a line break), and whether its negative left margin pulls
    /// it over the space before it.
    pub(super) fn open(&mut self, name: &str, attrs: &[(&str, String)]) -> Opened {
        let name = name.to_ascii_lowercase();
        let frame = Frame::new(&name, attrs);
        let breaks = breaks_line(&frame);
        if breaks {
            for open in &mut self.stack {
                open.past_first_line = true;
            }
        }
        if VOID.contains(&name.as_str()) {
            return Opened {
                breaks,
                pulls_left: false,
            };
        }
        let pulls_left = frame
            .margin_left
            .is_some_and(|m| m.px(self.font_px()) < 0.0);
        self.stack.push(frame);
        self.drop_leading_space = false;
        Opened { breaks, pulls_left }
    }

    /// A closing tag. Returns whether it ends a line.
    pub(super) fn close(&mut self, name: &str) -> bool {
        let name = name.to_ascii_lowercase();
        let Some(at) = self.stack.iter().rposition(|f| f.name == name) else {
            return false;
        };
        let font_px = self.font_px();
        let closed = self.stack.split_off(at);
        let Some(frame) = closed.first() else {
            return false;
        };
        self.drop_leading_space = frame.margin_right.is_some_and(|m| m.px(font_px) < 0.0);
        if breaks_line(frame) {
            for open in &mut self.stack {
                open.past_first_line = true;
            }
            return true;
        }
        false
    }

    /// The font size at the top of the stack, in px.
    fn font_px(&self) -> f32 {
        self.stack
            .iter()
            .fold(DEFAULT_FONT_PX, |px, f| match f.font {
                Some(FontSize::Px(p)) => p,
                Some(FontSize::Times(t)) => px * t,
                None => px,
            })
            .max(0.0)
    }

    fn look(&self) -> Look {
        let font_px = self.font_px();
        let color = self
            .stack
            .iter()
            .rev()
            .find_map(|f| f.color)
            .unwrap_or(Rgba::BLACK);
        let background = self
            .stack
            .iter()
            .rev()
            .filter_map(|f| f.background)
            .find(|b| !b.is_transparent())
            .unwrap_or(Rgba::WHITE);
        let nearest = |get: fn(&Frame) -> Option<Len>| self.stack.iter().rev().find_map(get);
        let letter = nearest(|f| f.letter_spacing);
        let word = nearest(|f| f.word_spacing);
        let indent_out = self
            .stack
            .iter()
            .rev()
            .find(|f| f.text_indent.is_some())
            .is_some_and(|f| !f.past_first_line && f.text_indent.is_some_and(|t| t.far(font_px)));
        let moved_away = self.stack.iter().any(|f| {
            f.vertical_align.is_some_and(|v| v.far(font_px))
                || [f.margin_left, f.margin_right]
                    .iter()
                    .flatten()
                    .any(|m| m.px(font_px) < 0.0 && m.far(font_px))
        });
        let collapsed = letter.is_some_and(|l| l.px(font_px) <= -3.0 || l.em(font_px) <= -0.3);
        let hidden = font_px < TINY_FONT_PX
            || color.is_transparent()
            || color.looks_like(background)
            || collapsed
            || indent_out
            || moved_away;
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
            if c.is_whitespace() {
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
            && !frame.inline_level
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
            (&digits, None),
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
}
