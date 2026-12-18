//! CSS colour values as numbers (#976): enough to tell when link text is
//! drawn in the colour of what's behind it, or not drawn at all.

use super::css_number::{components, trim_css, Component, Dimension};

/// A colour: red, green and blue (0–255) and alpha (0–1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Rgba {
    pub(super) r: f32,
    pub(super) g: f32,
    pub(super) b: f32,
    pub(super) a: f32,
}

impl Rgba {
    const fn opaque(r: u8, g: u8, b: u8) -> Self {
        Self {
            r: r as f32,
            g: g as f32,
            b: b as f32,
            a: 1.0,
        }
    }

    pub(super) const WHITE: Self = Self::opaque(255, 255, 255);
    pub(super) const BLACK: Self = Self::opaque(0, 0, 0);
    /// LinkText, Chromium's light default (#2408): an unvisited link.
    pub(super) const LINK_TEXT: Self = Self::opaque(0, 0, 0xee);
    /// VisitedText, Chromium's light default (#2408): a visited link.
    pub(super) const VISITED_TEXT: Self = Self::opaque(0x55, 0x1a, 0x8b);
    /// ActiveText, Chromium's light default (#2408): a link being pressed.
    pub(super) const ACTIVE_TEXT: Self = Self::opaque(0xff, 0, 0);
    /// The dark palette the WebView resolves colours from before it darkens
    /// the page (#2419, measured in #2439 on WebView 113.0.5672.136): Canvas,
    /// and what a white background is drawn in once darkened.
    pub(super) const DARK_CANVAS: Self = Self::opaque(0x12, 0x12, 0x12);
    /// Field in the dark palette.
    const DARK_FIELD: Self = Self::opaque(0x3b, 0x3b, 0x3b);
    /// The link colour in the dark palette: `-webkit-link` and a plain
    /// link, unvisited (measured).
    pub(super) const DARK_LINK_TEXT: Self = Self::opaque(0x9e, 0x9e, 0xff);
    /// Visited, Chromium's dark default (a probe can't visit a link).
    pub(super) const DARK_VISITED_TEXT: Self = Self::opaque(0xd0, 0xad, 0xf0);
    /// `-webkit-activelink` in the dark palette (measured).
    const DARK_ACTIVE_TEXT: Self = Self::opaque(0xff, 0x9e, 0x9e);

    /// Practically not drawn.
    pub(super) fn is_transparent(self) -> bool {
        self.a < 0.1
    }

    /// Too close to `other` to read: within 24 summed over the three channels
    /// (`#fffffe` on `#ffffff` included).
    pub(super) fn looks_like(self, other: Self) -> bool {
        (self.r - other.r).abs() + (self.g - other.g).abs() + (self.b - other.b).abs() <= 24.0
    }

    /// What the WebView may draw it as with "Dark message bodies" on
    /// (#2419): two candidates, the same twice when the measurement is sure.
    /// Algorithmic darkening inverts the lightness of dark text and of light
    /// backgrounds, each by its own rule, and keeps the rest. Measured in
    /// #2439 (API 34, WebView 113.0.5672.136): text up to brightness 128 is
    /// inverted and from 160 kept; a background up to 200 is kept and from
    /// 224 inverted. Between them either may be drawn. The inversion is
    /// CIELAB lightness `110 - L`, hue kept, within 24 of every measured
    /// colour; a near-white background is also measured at #121212 (white:
    /// the formula gives #1b1b1b), so that is the other candidate there.
    pub(super) fn darkened(self, role: Role) -> [Self; 2] {
        let brightness = (299.0 * self.r + 587.0 * self.g + 114.0 * self.b) / 1000.0;
        let (lightness, inverted) = self.inverted();
        let inverted = match role {
            Role::Background if lightness > 97.5 => [inverted, Self::DARK_CANVAS],
            _ => [inverted, inverted],
        }
        .map(|c| Self { a: self.a, ..c });
        let (inverted_to, kept_from) = match role {
            Role::Text => (128.0, 160.0),
            Role::Background => (224.0, 200.0),
        };
        let invert = match role {
            Role::Text => brightness <= inverted_to,
            Role::Background => brightness >= inverted_to,
        };
        let keep = match role {
            Role::Text => brightness >= kept_from,
            Role::Background => brightness <= kept_from,
        };
        match (invert, keep) {
            (true, _) => inverted,
            (_, true) => [self, self],
            _ => [self, inverted[0]],
        }
    }

    /// Its CIELAB lightness, and the colour with that lightness inverted
    /// (`110 - L`, within 0–100) and its hue kept, sRGB and D65.
    fn inverted(self) -> (f32, Self) {
        const WHITE: [f32; 3] = [0.950_47, 1.0, 1.088_83];
        let lin = |c: f32| {
            let c = c / 255.0;
            if c <= 0.040_45 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        let f = |t: f32| {
            if t > 216.0 / 24389.0 {
                t.cbrt()
            } else {
                (24389.0 / 27.0 * t + 16.0) / 116.0
            }
        };
        let f_inv = |t: f32| {
            if t * t * t > 216.0 / 24389.0 {
                t * t * t
            } else {
                (116.0 * t - 16.0) / (24389.0 / 27.0)
            }
        };
        let gamma = |c: f32| {
            let c = c.clamp(0.0, 1.0);
            let c = if c <= 0.003_130_8 {
                12.92 * c
            } else {
                1.055 * c.powf(1.0 / 2.4) - 0.055
            };
            (c * 255.0).round().clamp(0.0, 255.0)
        };
        let [r, g, b] = [self.r, self.g, self.b].map(lin);
        let x = f((0.4124 * r + 0.3576 * g + 0.1805 * b) / WHITE[0]);
        let y = f(0.2126 * r + 0.7152 * g + 0.0722 * b);
        let z = f((0.0193 * r + 0.1192 * g + 0.9505 * b) / WHITE[2]);
        let lightness = 116.0 * y - 16.0;
        let (a, bb) = (500.0 * (x - y), 200.0 * (y - z));
        let y = ((110.0 - lightness).clamp(0.0, 100.0) + 16.0) / 116.0;
        let [x, y, z] = [
            f_inv(y + a / 500.0) * WHITE[0],
            f_inv(y),
            f_inv(y - bb / 200.0) * WHITE[2],
        ];
        let inverted = Self {
            r: gamma(3.2406 * x - 1.5372 * y - 0.4986 * z),
            g: gamma(-0.9689 * x + 1.8758 * y + 0.0415 * z),
            b: gamma(0.0557 * x - 0.2040 * y + 1.0570 * z),
            a: self.a,
        };
        (lightness, inverted)
    }
}

/// What a colour is drawn as, which darkening treats differently (#2419).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    Text,
    Background,
}

/// What a valid CSS colour value paints (#2401).
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Paint {
    /// A colour this can compute.
    Known(Rgba),
    /// One of two it can compute, by the link state of the text it is
    /// drawn for: unvisited, then visited (#2407: `-webkit-link`, which
    /// Chromium draws as VisitedText inside a visited link).
    Either(Rgba, Rgba),
    /// `currentcolor` (CSS Color 4 §6.4): the element's own text colour.
    Current,
    /// A valid colour this can't compute: a system colour from the
    /// WebView's palette, or relative colour syntax. Its lower-cased text,
    /// so two equal ones can still be compared.
    Unpinned(String),
    /// A relative colour from `currentcolor` (CSS Color 5 §4): computed
    /// against the current colour where it is used (#2401 review round 1).
    FromCurrent(Box<Relative>),
    /// Relative colours nested deeper than this reads (#2401 review round
    /// 1): a browser draws it, so it is read as a colour that may hide the
    /// text, never as no colour.
    Unreadable,
    /// A system or Chromium colour keyword, or a colour relative to one,
    /// whose value the WebView takes from its dark palette with "Dark
    /// message bodies" on (#2419): what it paints in the light palette, then
    /// in the dark one, neither of them `Schemed`.
    Schemed(Box<[Paint; 2]>),
}

impl Paint {
    /// What it paints in the light palette, or the dark one.
    pub(super) fn in_scheme(&self, dark: bool) -> &Self {
        match self {
            Paint::Schemed(both) => &both[usize::from(dark)],
            paint => paint,
        }
    }
}

/// A relative colour from `currentcolor`, kept with its channels to compute
/// once the current colour is known.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Relative {
    /// [`Paint::Current`], or another [`Paint::FromCurrent`].
    origin: Paint,
    rgb: bool,
    /// Its 4 arguments, channel keywords still in place.
    args: Vec<Arg>,
    /// Its text in one spelling ([`relative_text`]).
    text: String,
}

impl Relative {
    /// The colour it draws where the current colour is `current`.
    pub(super) fn resolve(&self, current: Rgba) -> Option<Rgba> {
        let origin = match &self.origin {
            Paint::Current => current,
            Paint::FromCurrent(r) => r.resolve(current)?,
            Paint::Known(c) => *c,
            Paint::Either(..) | Paint::Unpinned(_) | Paint::Unreadable | Paint::Schemed(_) => {
                return None
            }
        };
        compute(
            self.rgb,
            self.args.clone(),
            origin_numbers(origin, self.rgb),
        )
    }

    /// Its text with `currentcolor` replaced by `current`'s, where the
    /// current colour is one known only by its text.
    pub(super) fn text_with(&self, current: &str) -> String {
        self.text.replace("currentcolor", current)
    }
}

/// How deep relative colours may nest (`rgb(from rgb(from ...) ...)`) before
/// this stops reading them; deeper is [`Paint::Unreadable`].
const MAX_ORIGIN_DEPTH: usize = 4;

/// What the colour `value` paints, or `None` when it is no colour at all
/// (`inherit`, `url(x)`, anything malformed): a browser drops that
/// declaration, so the earlier colour stays. A valid colour this can't
/// compute is [`Paint::Unpinned`], never `None`: it replaces the earlier one.
/// One that differs in the WebView's dark palette is [`Paint::Schemed`].
pub(super) fn parse_colour(value: &str) -> Option<Paint> {
    let light = parse_at(value, 0, false)?;
    let dark = parse_at(value, 0, true)?;
    Some(if light == dark {
        light
    } else {
        Paint::Schemed(Box::new([light, dark]))
    })
}

/// What `value` paints in the light palette, or the dark one.
fn parse_at(value: &str, depth: usize, dark: bool) -> Option<Paint> {
    let v: String = trim_css(value)
        .chars()
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if let Some(hex) = v.strip_prefix('#') {
        return parse_hex(hex).map(Paint::Known);
    }
    if let Some((function, rest)) = v.split_once('(') {
        let args = rest.strip_suffix(')')?;
        let rgb = match function {
            "rgb" | "rgba" => true,
            "hsl" | "hsla" => false,
            _ => return None,
        };
        if let Some(rest) = relative(args) {
            return relative_paint(rest, rgb, depth, dark);
        }
        let a = self::args(args)?;
        return if rgb { rgb_from(&a) } else { hsl_from(&a) }.map(Paint::Known);
    }
    if v == "transparent" {
        return Some(Paint::Known(Rgba {
            a: 0.0,
            ..Rgba::BLACK
        }));
    }
    if v == "currentcolor" {
        return Some(Paint::Current);
    }
    if let Some(c) = named(&v) {
        return Some(Paint::Known(c));
    }
    system(&v, dark).or_else(|| webkit(&v, dark))
}

/// One of Chromium's own colour keywords (#2407), which the sanitiser
/// keeps on `color` and `background-color` and the WebView draws: the
/// author-visible colour ones of its `css_value_keywords`, read as Chromium's
/// `TextLinkColors::ColorFromCSSValue` gives them. `-webkit-link` is the link
/// colour of the text's link state, `-webkit-activelink` ActiveText,
/// `-webkit-text` the page's text colour (CanvasText) and
/// `-webkit-focus-ring-color` the platform's, so a palette colour. Any other
/// prefixed word is no colour. In the dark palette (#2419, measured in
/// #2439) `-webkit-link` and `-webkit-activelink` are Chromium's dark link
/// colours, though LinkText and ActiveText stay light.
fn webkit(v: &str, dark: bool) -> Option<Paint> {
    let (_, alias) = WEBKIT.iter().find(|(name, _)| *name == v)?;
    match alias {
        Some("linktext") if dark => {
            Some(Paint::Either(Rgba::DARK_LINK_TEXT, Rgba::DARK_VISITED_TEXT))
        }
        Some("linktext") => Some(Paint::Either(Rgba::LINK_TEXT, Rgba::VISITED_TEXT)),
        Some("activetext") if dark => Some(Paint::Known(Rgba::DARK_ACTIVE_TEXT)),
        Some(alias) => system(alias, dark),
        None => Some(Paint::Unpinned(v.to_owned())),
    }
}

/// Chromium's colour keywords, lower-case, each with the system colour it
/// draws as (`linktext` meaning LinkText or VisitedText by link state), or
/// `None` for one from the platform's palette.
const WEBKIT: &[(&str, Option<&str>)] = &[
    ("-webkit-activelink", Some("activetext")),
    ("-webkit-focus-ring-color", None),
    ("-webkit-link", Some("linktext")),
    ("-webkit-text", Some("canvastext")),
];

fn named(v: &str) -> Option<Rgba> {
    NAMED
        .iter()
        .find(|(name, _)| *name == v)
        .map(|(_, rgb)| Rgba::opaque(rgb[0], rgb[1], rgb[2]))
}

/// A system colour (CSS Color 4 §6.2, and the deprecated ones of §6.3,
/// each read as the §6.2 colour that section says it draws as). The
/// page's own pair is read as the defaults the visibility check assumes:
/// Canvas and Field are its white background, CanvasText and FieldText its
/// black text. LinkText, VisitedText and ActiveText are Chromium's light
/// defaults (#2408). With "Dark message bodies" on, the app lets the WebView
/// darken the page (`isAlgorithmicDarkeningAllowed`): it takes these from
/// its dark palette (`dark`), then darkens what it draws
/// ([`Rgba::darkened`]). Measured in #2439 (#2412, #2419; API 34, WebView
/// 113.0.5672.136): Canvas is #121212, CanvasText and FieldText white, Field
/// #3B3B3B, and the link colours stay light. These are palette values,
/// before darkening: drawn, Field is #3B3B3B as a background and #D5D5D5 as
/// text, Canvas #121212 and #FFFFFF, as darkening them gives. Each §6.3 colour draws as the
/// one that section names but ActiveCaption, which is black (in the dark
/// palette, Canvas). Every other one is the WebView's palette:
/// [`Paint::Unpinned`], named by its §6.2 colour so aliases compare equal.
fn system(v: &str, dark: bool) -> Option<Paint> {
    if !SYSTEM.contains(&v) {
        return None;
    }
    if v == "activecaption" {
        return Some(Paint::Known(if dark {
            Rgba::DARK_CANVAS
        } else {
            Rgba::BLACK
        }));
    }
    let v = match v {
        "appworkspace" | "background" | "inactivecaption" | "infobackground" | "menu"
        | "scrollbar" | "window" => "canvas",
        "captiontext" | "infotext" | "menutext" | "windowtext" => "canvastext",
        "activeborder" | "inactiveborder" | "threeddarkshadow" | "threedhighlight"
        | "threedlightshadow" | "threedshadow" | "windowframe" => "buttonborder",
        "buttonhighlight" | "buttonshadow" | "threedface" => "buttonface",
        "inactivecaptiontext" => "graytext",
        v => v,
    };
    Some(match v {
        "canvas" if dark => Paint::Known(Rgba::DARK_CANVAS),
        "field" if dark => Paint::Known(Rgba::DARK_FIELD),
        "canvastext" | "fieldtext" if dark => Paint::Known(Rgba::WHITE),
        "canvas" | "field" => Paint::Known(Rgba::WHITE),
        "canvastext" | "fieldtext" => Paint::Known(Rgba::BLACK),
        // The link colours the check draws link text in (#2408), so a
        // background in one compares by numbers.
        "linktext" => Paint::Known(Rgba::LINK_TEXT),
        "visitedtext" => Paint::Known(Rgba::VISITED_TEXT),
        "activetext" => Paint::Known(Rgba::ACTIVE_TEXT),
        _ => Paint::Unpinned(v.to_owned()),
    })
}

/// The colour an HTML attribute such as `bgcolor` or `<font color>` names,
/// by the HTML Standard's "rules for parsing a legacy colour value" (#2401):
/// `None` only when it gives no colour (the empty string, or `transparent`;
/// only whitespace is black). Not CSS:
/// `ffffff` is white without the `#`, and any other text is some colour
/// (`chucknorris` is `#c00000`). Each step below is the standard's, in its
/// order. Named colours are the CSS ones; system colours and `currentcolor`
/// aren't recognised, so they go through the digit steps like any word.
pub(super) fn parse_legacy_colour(value: &str) -> Option<Rgba> {
    if value.is_empty() {
        return None;
    }
    // Strip leading and trailing ASCII whitespace.
    let v = value.trim_matches(|c: char| c.is_ascii_whitespace());
    if v.eq_ignore_ascii_case("transparent") {
        return None;
    }
    if let Some(c) = named(&v.to_ascii_lowercase()) {
        return Some(c);
    }
    // `#` and exactly 3 hex digits: each one doubled.
    if let Some(hex) = v.strip_prefix('#') {
        if hex.len() == 3 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return parse_hex(hex);
        }
    }
    // A code point above U+FFFF is "00"; then at most 128 code points; a
    // leading `#` is dropped; anything not a hex digit is 0.
    let mut digits: Vec<u8> = v
        .chars()
        .flat_map(|c| {
            if u32::from(c) > 0xFFFF {
                ['0', '0'].into_iter().take(2)
            } else {
                [c, c].into_iter().take(1)
            }
        })
        .take(128)
        .enumerate()
        .filter(|&(i, c)| !(i == 0 && c == '#'))
        .map(|(_, c)| {
            c.to_digit(16)
                .and_then(|d| u8::try_from(d).ok())
                .unwrap_or(0)
        })
        .collect();
    // Zeros until the length is a non-zero multiple of 3, then three equal parts.
    while digits.is_empty() || !digits.len().is_multiple_of(3) {
        digits.push(0);
    }
    let mut len = digits.len() / 3;
    let mut parts: Vec<&[u8]> = digits.chunks(len).collect();
    // Longer than 8: keep the last 8 of each.
    if len > 8 {
        for p in &mut parts {
            *p = p.get(len - 8..).unwrap_or_default();
        }
        len = 8;
    }
    // Drop a leading 0 from every part while all three have one.
    while len > 2 && parts.iter().all(|p| p.first() == Some(&0)) {
        for p in &mut parts {
            *p = p.get(1..).unwrap_or_default();
        }
        len -= 1;
    }
    // Still longer than 2: the first 2 of each.
    let value = |p: &[u8]| {
        p.iter()
            .take(2)
            .fold(0_u8, |n, &d| n.saturating_mul(16).saturating_add(d))
    };
    let (r, g, b) = (
        value(parts.first()?),
        value(parts.get(1)?),
        value(parts.get(2)?),
    );
    Some(Rgba::opaque(r, g, b))
}

/// The system colours of CSS Color 4 §6.2 and the deprecated ones of §6.3,
/// lower-case.
const SYSTEM: &[&str] = &[
    // §6.2
    "accentcolor",
    "accentcolortext",
    "activetext",
    "buttonborder",
    "buttonface",
    "buttontext",
    "canvas",
    "canvastext",
    "field",
    "fieldtext",
    "graytext",
    "highlight",
    "highlighttext",
    "linktext",
    "mark",
    "marktext",
    "selecteditem",
    "selecteditemtext",
    "visitedtext",
    // §6.3
    "activeborder",
    "activecaption",
    "appworkspace",
    "background",
    "buttonhighlight",
    "buttonshadow",
    "captiontext",
    "inactiveborder",
    "inactivecaption",
    "inactivecaptiontext",
    "infobackground",
    "infotext",
    "menu",
    "menutext",
    "scrollbar",
    "threeddarkshadow",
    "threedface",
    "threedhighlight",
    "threedlightshadow",
    "threedshadow",
    "window",
    "windowframe",
    "windowtext",
];

/// The rest of a relative colour's arguments after `from` (CSS Color 5 §4:
/// `rgb(from white r g b)`), or `None` when `args` isn't one.
/// `from` is an ident token, so it ends at CSS whitespace or at a `#`, which
/// starts a hash token (CSS Syntax §4.3.1; #2401 review round 1:
/// `rgb(from#fff r g b)` is valid). Any other character either continues the
/// ident (`fromwhite`) or makes no colour a browser takes.
fn relative(args: &str) -> Option<&str> {
    let rest = trim_css(args).strip_prefix("from")?;
    (rest.starts_with(super::css_number::is_css_space) || rest.starts_with('#'))
        .then(|| trim_css(rest))
}

/// A code point that continues an ident or hash token (CSS Syntax §4.2:
/// a name code point; `\` starts an escape, which continues it too).
fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '\\') || !c.is_ascii()
}

/// Where the origin colour at the start of `rest` ends: one component, so a
/// function at its balanced `)`, and a hash or ident token at the first code
/// point that can't continue it (#2401 review round 1:
/// `rgb(from rgb(255 255 255)r g b)` and `rgb(from #fff.5 g b)` are valid).
fn origin_end(rest: &str) -> usize {
    let mut level = 0_usize;
    for (i, c) in rest.char_indices() {
        match c {
            '(' => level = level.saturating_add(1),
            ')' if level == 0 => return i,
            ')' => {
                level = level.saturating_sub(1);
                if level == 0 {
                    // `)` is one byte.
                    return i.saturating_add(1);
                }
            }
            _ if level > 0 => {}
            '#' if i == 0 => {}
            c if !is_name_char(c) => return i,
            _ => {}
        }
    }
    rest.len()
}

/// The numbers a relative colour's channel keywords stand for, in order:
/// `r g b alpha` or `h s l alpha`.
fn origin_numbers(c: Rgba, rgb: bool) -> [f32; 4] {
    if rgb {
        [c.r, c.g, c.b, c.a]
    } else {
        let (h, s, l) = to_hsl(c);
        [h, s, l, c.a]
    }
}

/// The channel keywords of a relative `rgb()` or `hsl()`.
fn channel_keywords(rgb: bool) -> [&'static str; 4] {
    if rgb {
        ["r", "g", "b", "alpha"]
    } else {
        ["h", "s", "l", "alpha"]
    }
}

/// A relative colour's arguments computed with each channel keyword
/// replaced by its number in `numbers`.
fn compute(rgb: bool, mut a: Vec<Arg>, numbers: [f32; 4]) -> Option<Rgba> {
    let keywords = channel_keywords(rgb);
    for x in &mut a {
        let Arg::Ident(k) = x else { continue };
        if let Some(i) = keywords.iter().position(|w| w == k) {
            *x = Arg::Num(Dimension {
                value: numbers.get(i).copied().unwrap_or(0.0),
                unit: String::new(),
            });
        }
    }
    if rgb {
        rgb_from(&a)
    } else {
        hsl_from(&a)
    }
}

/// What a relative colour paints (CSS Color 5 §4.1, §4.2), given the rest
/// after `from`: `None` unless a browser takes it
/// (an origin colour, then the modern layout with numbers, `none` or the
/// channel keywords of its function). From a colour this computes, it is
/// computed (#2401 self-review: `rgb(from white r g b)` is white); with a
/// literal alpha of its own under 0.1, it is transparent; its own channels
/// unchanged, it is its origin; from `currentcolor`, it is
/// [`Paint::FromCurrent`]; computed when it reads none of the origin's
/// channels and gives its own alpha, or takes a system colour's, which is 1
/// (#2401 review round 1: the WebView's system colours are opaque);
/// otherwise [`Paint::Unpinned`].
/// Nested past [`MAX_ORIGIN_DEPTH`], [`Paint::Unreadable`].
fn relative_paint(rest: &str, rgb: bool, depth: usize, dark: bool) -> Option<Paint> {
    if depth >= MAX_ORIGIN_DEPTH {
        return Some(Paint::Unreadable);
    }
    let end = origin_end(rest);
    let origin_text = rest.get(..end)?;
    let origin = parse_at(origin_text, depth.saturating_add(1), dark)?;
    if origin == Paint::Unreadable {
        return Some(Paint::Unreadable);
    }
    let channels = rest.get(end..)?;
    // Only the modern layout: no commas.
    if channels.contains(',') {
        return None;
    }
    let mut a = args(channels)?;
    let keywords = channel_keywords(rgb);
    // An alpha left out is the origin's.
    let literal_alpha = a.len() == 4
        && match a.get(3) {
            Some(Arg::Ident(k)) => k == "none",
            _ => true,
        };
    if a.len() == 3 {
        a.push(Arg::Ident("alpha".into()));
    }
    // A palette colour is opaque, Chromium's included (#2407).
    let system = SYSTEM.contains(&trim_css(origin_text))
        || WEBKIT
            .iter()
            .any(|(name, _)| *name == trim_css(origin_text));
    // It reads the origin's channels (`r g b` or `h s l`), in any place;
    // `alpha` alone is the origin's alpha.
    let reads_channels = a
        .iter()
        .any(|x| matches!(x, Arg::Ident(k) if keywords.iter().take(3).any(|w| w == k)));
    // An origin this can't compute stands in as opaque black, valid in
    // every place, to check the rest.
    let numbers = match &origin {
        Paint::Known(c) => origin_numbers(*c, rgb),
        _ => [0.0, 0.0, 0.0, 1.0],
    };
    let computed = compute(rgb, a.clone(), numbers)?;
    // Its alpha is its origin's: `alpha`, or 1 on a system colour, which is
    // opaque (self-review: `rgb(from accentcolor r g b / 1)` is AccentColor).
    let origin_alpha = matches!(a.get(3), Some(Arg::Ident(k)) if k == "alpha")
        || system && literal_alpha && computed.a >= 1.0;
    let unchanged = origin_alpha
        && a.iter()
            .zip(keywords)
            .take(3)
            .all(|(x, k)| matches!(x, Arg::Ident(i) if i == k));
    let text = relative_text(rgb, &origin, origin_text, &a, origin_alpha, computed.a);
    Some(match origin {
        Paint::Known(_) => Paint::Known(computed),
        // Computed in each link state.
        Paint::Either(x, y) => {
            let x = compute(rgb, a.clone(), origin_numbers(x, rgb))?;
            let y = compute(rgb, a, origin_numbers(y, rgb))?;
            if x == y {
                Paint::Known(x)
            } else {
                Paint::Either(x, y)
            }
        }
        _ if literal_alpha && computed.is_transparent() => Paint::Known(Rgba {
            a: 0.0,
            ..Rgba::BLACK
        }),
        _ if unchanged => origin,
        Paint::Current | Paint::FromCurrent(_) => Paint::FromCurrent(Box::new(Relative {
            origin,
            rgb,
            text,
            args: a,
        })),
        // Its own numbers and alpha, or a system colour's alpha: the
        // origin changes nothing.
        _ if !reads_channels && (literal_alpha || system) => Paint::Known(computed),
        _ => Paint::Unpinned(text),
    })
}

/// A relative colour's text in one spelling, so two equal ones compare
/// equal (#2401 self-review): `rgb` or `hsl` (never `rgba` or `hsla`), the
/// origin as it is read (a §6.3 alias as its §6.2 colour), the arguments
/// one space apart, and the alpha left out when it is the origin's.
fn relative_text(
    rgb: bool,
    origin: &Paint,
    origin_text: &str,
    a: &[Arg],
    origin_alpha: bool,
    alpha: f32,
) -> String {
    let origin = match origin {
        Paint::Unpinned(t) => t.clone(),
        Paint::FromCurrent(r) => r.text.clone(),
        Paint::Current => "currentcolor".to_owned(),
        _ => trim_css(origin_text).to_owned(),
    };
    let arg = |x: &Arg| match x {
        Arg::Num(d) => format!("{}{}", d.value, d.unit),
        Arg::Ident(i) => i.clone(),
    };
    let channels: Vec<String> = a.iter().take(3).map(arg).collect();
    let alpha = match a.get(3) {
        _ if origin_alpha => String::new(),
        Some(x @ Arg::Ident(i)) if i != "none" => format!("/{}", arg(x)),
        _ => format!("/{alpha}"),
    };
    format!(
        "{}(from {origin} {}{alpha})",
        if rgb { "rgb" } else { "hsl" },
        channels.join(" ")
    )
}

/// A colour's hue (degrees), saturation and lightness (0–100), as the
/// `h`, `s` and `l` of a relative `hsl()` read them (CSS Color 4 §7.3).
fn to_hsl(c: Rgba) -> (f32, f32, f32) {
    let (r, g, b) = (c.r / 255.0, c.g / 255.0, c.b / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let d = max - min;
    let denominator = 1.0 - (2.0 * l - 1.0).abs();
    if d <= 0.0 || denominator <= 0.0 {
        return (0.0, 0.0, l * 100.0);
    }
    let h = if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h * 60.0, d / denominator * 100.0, l * 100.0)
}

fn parse_hex(hex: &str) -> Option<Rgba> {
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let digit = |i: usize| u8::from_str_radix(hex.get(i..=i)?, 16).ok();
    let pair = |i: usize| u8::from_str_radix(hex.get(i..i.checked_add(2)?)?, 16).ok();
    let short = |d: u8| f32::from(d.saturating_mul(17));
    match hex.len() {
        3 | 4 => Some(Rgba {
            r: short(digit(0)?),
            g: short(digit(1)?),
            b: short(digit(2)?),
            a: if hex.len() == 4 {
                short(digit(3)?) / 255.0
            } else {
                1.0
            },
        }),
        6 | 8 => Some(Rgba {
            r: f32::from(pair(0)?),
            g: f32::from(pair(2)?),
            b: f32::from(pair(4)?),
            a: if hex.len() == 8 {
                f32::from(pair(6)?) / 255.0
            } else {
                1.0
            },
        }),
        _ => None,
    }
}

/// One argument of a colour function.
#[derive(Debug, Clone, PartialEq)]
enum Arg {
    /// A number, percentage or dimension.
    Num(Dimension),
    /// An identifier (lower-case): `none`, or a relative colour's channel
    /// keyword.
    Ident(String),
}

/// The arguments of a colour function, read by the CSS tokenizer (#1095):
/// commas, CSS whitespace and one `/` before alpha separate them, and so
/// does nothing at all where a new number starts (`rgb(0-0-0)` is
/// `rgb(0 -0 -0)`, CSS Syntax §4.3). Every argument must be a number,
/// percentage or dimension, or in the modern layout an identifier (`none`,
/// CSS Color 4 §4.4; the caller decides which it takes); anything else
/// (`255.`, `\u{a0}255`) and a browser drops the colour.
///
/// The separators must form one of the two layouts CSS Color 4 accepts
/// (#1100 review): the legacy one, a comma between every pair of 3 or 4
/// arguments and no `/`; or the modern one, no commas, 3 arguments and an
/// optional `/` before a 4th. `rgb(255,0-0)`, `rgb(0 0, 0)`, `rgb(0,,0,0)`,
/// `rgb(/0 0 0)`, `rgb(0/0/0)` and `rgb(0 0 0 50%)` are dropped by a browser,
/// so they're no colour here either. So is `none` in the legacy layout
/// (`rgb(none,0,0)`, §4.4).
fn args(args: &str) -> Option<Vec<Arg>> {
    let parts = components(args, &[',', '/'])?;
    let legacy = parts.iter().any(|c| matches!(c, Component::Delim(',')));
    let mut out = Vec::with_capacity(4);
    let mut expect_value = true;
    let mut slash = false;
    for part in parts {
        let value = match part {
            Component::Dimension(d) => Some(Arg::Num(d)),
            Component::Ident(i) if !legacy => Some(Arg::Ident(i)),
            Component::Ident(_) => return None,
            Component::Delim(c) => {
                match c {
                    ',' if legacy && !expect_value => expect_value = true,
                    '/' if !legacy && !slash && out.len() == 3 => slash = true,
                    _ => return None,
                }
                None
            }
        };
        if let Some(value) = value {
            if !(expect_value || !legacy) {
                return None;
            }
            // Modern: values follow each other; a 4th only after the `/`.
            if !legacy && !slash && out.len() == 3 {
                return None;
            }
            out.push(value);
            expect_value = !legacy;
        }
    }
    let complete = if legacy {
        !expect_value && (3..=4).contains(&out.len())
    } else {
        out.len() == 3 && !slash || out.len() == 4 && slash
    };
    complete.then_some(out)
}

/// The number an argument gives, with `unit` (lower-case) applied: `none`
/// is 0 (CSS Color 4 §4.4); any other identifier is no number.
fn number(a: &Arg, unit: impl Fn(&Dimension) -> Option<f32>) -> Option<f32> {
    match a {
        Arg::Num(d) => unit(d),
        Arg::Ident(i) if i == "none" => Some(0.0),
        Arg::Ident(_) => None,
    }
}

fn channel(a: &Arg) -> Option<f32> {
    let n = number(a, |d| match d.unit.as_str() {
        "" => Some(d.value),
        "%" => Some(d.value * 2.55),
        _ => None,
    })?;
    Some(n.clamp(0.0, 255.0))
}

fn alpha(a: Option<&Arg>) -> Option<f32> {
    let Some(a) = a else {
        return Some(1.0);
    };
    let n = number(a, |d| match d.unit.as_str() {
        "" => Some(d.value),
        "%" => Some(d.value / 100.0),
        _ => None,
    })?;
    Some(n.clamp(0.0, 1.0))
}

fn rgb_from(a: &[Arg]) -> Option<Rgba> {
    if !(3..=4).contains(&a.len()) {
        return None;
    }
    Some(Rgba {
        r: channel(a.first()?)?,
        g: channel(a.get(1)?)?,
        b: channel(a.get(2)?)?,
        a: alpha(a.get(3))?,
    })
}

fn hsl_from(a: &[Arg]) -> Option<Rgba> {
    if !(3..=4).contains(&a.len()) {
        return None;
    }
    let degrees = number(a.first()?, |hue| match hue.unit.as_str() {
        "" | "deg" => Some(hue.value),
        "grad" => Some(hue.value * 0.9),
        "rad" => Some(hue.value.to_degrees()),
        "turn" => Some(hue.value * 360.0),
        _ => None,
    })?;
    let percent = |a: &Arg| {
        number(a, |d| match d.unit.as_str() {
            "" | "%" => Some(d.value),
            _ => None,
        })
        .map(|p| (p / 100.0).clamp(0.0, 1.0))
    };
    let s = percent(a.get(1)?)?;
    let l = percent(a.get(2)?)?;
    // A clamped hue (#1105) times a turn's or a radian's factor stays finite, so
    // rem_euclid gives no NaN, which would make every channel NaN and the colour
    // unlike any other (#1109 review).
    let h = super::css_number::saturate(degrees).rem_euclid(360.0) / 60.0;
    let h = if h.is_finite() { h } else { 0.0 };
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h {
        h if h < 1.0 => (c, x, 0.0),
        h if h < 2.0 => (x, c, 0.0),
        h if h < 3.0 => (0.0, c, x),
        h if h < 4.0 => (0.0, x, c),
        h if h < 5.0 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    Some(Rgba {
        r: (r + m) * 255.0,
        g: (g + m) * 255.0,
        b: (b + m) * 255.0,
        a: alpha(a.get(3))?,
    })
}

/// The CSS named colours (CSS Color Module Level 4, §6.1).
const NAMED: &[(&str, [u8; 3])] = &[
    ("aliceblue", [240, 248, 255]),
    ("antiquewhite", [250, 235, 215]),
    ("aqua", [0, 255, 255]),
    ("aquamarine", [127, 255, 212]),
    ("azure", [240, 255, 255]),
    ("beige", [245, 245, 220]),
    ("bisque", [255, 228, 196]),
    ("black", [0, 0, 0]),
    ("blanchedalmond", [255, 235, 205]),
    ("blue", [0, 0, 255]),
    ("blueviolet", [138, 43, 226]),
    ("brown", [165, 42, 42]),
    ("burlywood", [222, 184, 135]),
    ("cadetblue", [95, 158, 160]),
    ("chartreuse", [127, 255, 0]),
    ("chocolate", [210, 105, 30]),
    ("coral", [255, 127, 80]),
    ("cornflowerblue", [100, 149, 237]),
    ("cornsilk", [255, 248, 220]),
    ("crimson", [220, 20, 60]),
    ("cyan", [0, 255, 255]),
    ("darkblue", [0, 0, 139]),
    ("darkcyan", [0, 139, 139]),
    ("darkgoldenrod", [184, 134, 11]),
    ("darkgray", [169, 169, 169]),
    ("darkgreen", [0, 100, 0]),
    ("darkgrey", [169, 169, 169]),
    ("darkkhaki", [189, 183, 107]),
    ("darkmagenta", [139, 0, 139]),
    ("darkolivegreen", [85, 107, 47]),
    ("darkorange", [255, 140, 0]),
    ("darkorchid", [153, 50, 204]),
    ("darkred", [139, 0, 0]),
    ("darksalmon", [233, 150, 122]),
    ("darkseagreen", [143, 188, 143]),
    ("darkslateblue", [72, 61, 139]),
    ("darkslategray", [47, 79, 79]),
    ("darkslategrey", [47, 79, 79]),
    ("darkturquoise", [0, 206, 209]),
    ("darkviolet", [148, 0, 211]),
    ("deeppink", [255, 20, 147]),
    ("deepskyblue", [0, 191, 255]),
    ("dimgray", [105, 105, 105]),
    ("dimgrey", [105, 105, 105]),
    ("dodgerblue", [30, 144, 255]),
    ("firebrick", [178, 34, 34]),
    ("floralwhite", [255, 250, 240]),
    ("forestgreen", [34, 139, 34]),
    ("fuchsia", [255, 0, 255]),
    ("gainsboro", [220, 220, 220]),
    ("ghostwhite", [248, 248, 255]),
    ("gold", [255, 215, 0]),
    ("goldenrod", [218, 165, 32]),
    ("gray", [128, 128, 128]),
    ("green", [0, 128, 0]),
    ("greenyellow", [173, 255, 47]),
    ("grey", [128, 128, 128]),
    ("honeydew", [240, 255, 240]),
    ("hotpink", [255, 105, 180]),
    ("indianred", [205, 92, 92]),
    ("indigo", [75, 0, 130]),
    ("ivory", [255, 255, 240]),
    ("khaki", [240, 230, 140]),
    ("lavender", [230, 230, 250]),
    ("lavenderblush", [255, 240, 245]),
    ("lawngreen", [124, 252, 0]),
    ("lemonchiffon", [255, 250, 205]),
    ("lightblue", [173, 216, 230]),
    ("lightcoral", [240, 128, 128]),
    ("lightcyan", [224, 255, 255]),
    ("lightgoldenrodyellow", [250, 250, 210]),
    ("lightgray", [211, 211, 211]),
    ("lightgreen", [144, 238, 144]),
    ("lightgrey", [211, 211, 211]),
    ("lightpink", [255, 182, 193]),
    ("lightsalmon", [255, 160, 122]),
    ("lightseagreen", [32, 178, 170]),
    ("lightskyblue", [135, 206, 250]),
    ("lightslategray", [119, 136, 153]),
    ("lightslategrey", [119, 136, 153]),
    ("lightsteelblue", [176, 196, 222]),
    ("lightyellow", [255, 255, 224]),
    ("lime", [0, 255, 0]),
    ("limegreen", [50, 205, 50]),
    ("linen", [250, 240, 230]),
    ("magenta", [255, 0, 255]),
    ("maroon", [128, 0, 0]),
    ("mediumaquamarine", [102, 205, 170]),
    ("mediumblue", [0, 0, 205]),
    ("mediumorchid", [186, 85, 211]),
    ("mediumpurple", [147, 112, 219]),
    ("mediumseagreen", [60, 179, 113]),
    ("mediumslateblue", [123, 104, 238]),
    ("mediumspringgreen", [0, 250, 154]),
    ("mediumturquoise", [72, 209, 204]),
    ("mediumvioletred", [199, 21, 133]),
    ("midnightblue", [25, 25, 112]),
    ("mintcream", [245, 255, 250]),
    ("mistyrose", [255, 228, 225]),
    ("moccasin", [255, 228, 181]),
    ("navajowhite", [255, 222, 173]),
    ("navy", [0, 0, 128]),
    ("oldlace", [253, 245, 230]),
    ("olive", [128, 128, 0]),
    ("olivedrab", [107, 142, 35]),
    ("orange", [255, 165, 0]),
    ("orangered", [255, 69, 0]),
    ("orchid", [218, 112, 214]),
    ("palegoldenrod", [238, 232, 170]),
    ("palegreen", [152, 251, 152]),
    ("paleturquoise", [175, 238, 238]),
    ("palevioletred", [219, 112, 147]),
    ("papayawhip", [255, 239, 213]),
    ("peachpuff", [255, 218, 185]),
    ("peru", [205, 133, 63]),
    ("pink", [255, 192, 203]),
    ("plum", [221, 160, 221]),
    ("powderblue", [176, 224, 230]),
    ("purple", [128, 0, 128]),
    ("rebeccapurple", [102, 51, 153]),
    ("red", [255, 0, 0]),
    ("rosybrown", [188, 143, 143]),
    ("royalblue", [65, 105, 225]),
    ("saddlebrown", [139, 69, 19]),
    ("salmon", [250, 128, 114]),
    ("sandybrown", [244, 164, 96]),
    ("seagreen", [46, 139, 87]),
    ("seashell", [255, 245, 238]),
    ("sienna", [160, 82, 45]),
    ("silver", [192, 192, 192]),
    ("skyblue", [135, 206, 235]),
    ("slateblue", [106, 90, 205]),
    ("slategray", [112, 128, 144]),
    ("slategrey", [112, 128, 144]),
    ("snow", [255, 250, 250]),
    ("springgreen", [0, 255, 127]),
    ("steelblue", [70, 130, 180]),
    ("tan", [210, 180, 140]),
    ("teal", [0, 128, 128]),
    ("thistle", [216, 191, 216]),
    ("tomato", [255, 99, 71]),
    ("turquoise", [64, 224, 208]),
    ("violet", [238, 130, 238]),
    ("wheat", [245, 222, 179]),
    ("white", [255, 255, 255]),
    ("whitesmoke", [245, 245, 245]),
    ("yellow", [255, 255, 0]),
    ("yellowgreen", [154, 205, 50]),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// What `v` paints in the light palette.
    fn light(v: &str) -> Option<Paint> {
        parse_colour(v).map(|p| p.in_scheme(false).clone())
    }

    /// What `v` paints in the dark palette.
    fn dark(v: &str) -> Option<Paint> {
        parse_colour(v).map(|p| p.in_scheme(true).clone())
    }

    /// #1095/#1096: arguments as the tokenizer reads them. A missing
    /// separator before a signed number is still a separator; `255.` and a
    /// Unicode space are not part of a number, so a browser drops those.
    #[test]
    fn colour_arguments_follow_the_tokenizer() {
        assert_eq!(known("rgb(0-0-0)"), Some(Rgba::BLACK));
        // A browser drops a mixed or stray separator layout (#1100 review).
        for bad in [
            "rgb(255,0-0)",
            "rgb(0 0, 0)",
            "rgb(0,,0,0)",
            "rgb(/0 0 0)",
            "rgb(0/0/0)",
            "rgb(0 0 0 50%)",
            "rgb(0,0,0,)",
            "rgb(0 0 0 /)",
            "rgb(0,0,0/0.5)",
        ] {
            assert_eq!(parse_colour(bad), None, "{bad}");
        }
        assert_eq!(
            known("rgb(0,0,0,0.5)").map(|c| c.a),
            Some(0.5),
            "legacy alpha"
        );
        // #1105: a number too large for f32 clamps, as in a browser: white.
        assert_eq!(known("rgb(1e39,1e39,1e39)"), Some(Rgba::WHITE));
        assert_eq!(known("rgb(-1e39 -1e39 -1e39)"), Some(Rgba::BLACK));
        // #1109 review: a huge hue in any unit stays a colour: saturation 0 is grey, here white.
        for hue in ["1e39turn", "1e39rad", "1e39grad", "-1e39deg", "1e39"] {
            let c = known(&format!("hsl({hue},0%,100%)")).expect(hue);
            assert!(c.looks_like(Rgba::WHITE), "{hue}: {c:?}");
        }
        assert_eq!(known("rgba(255, 255, 255, 1)"), Some(Rgba::WHITE));
        assert_eq!(known("hsl(0 0%-0%)"), Some(Rgba::BLACK));
        assert_eq!(known("rgb(0\t0\n0)"), Some(Rgba::BLACK));
        assert_eq!(parse_colour("rgb(255.,255.,255.)"), None);
        assert_eq!(parse_colour("rgb(1.,2,3)"), None);
        assert_eq!(parse_colour("rgb(255,\u{a0}255,255)"), None);
        assert_eq!(parse_colour("\u{a0}white"), None);
        assert_eq!(parse_colour("rgb (0,0,0)"), None, "no space before `(`");
        assert_eq!(known("rgb(0 0 0 / 50%)").map(|c| c.a), Some(0.5));
        assert_eq!(parse_colour("rgb(0px,0,0)"), None);
        assert_eq!(
            known("hsl(0.5turn,100%,50%)"),
            Some(Rgba::opaque(0, 255, 255))
        );
    }

    #[test]
    fn colours_parse() {
        let white = Some(Rgba::WHITE);
        for v in [
            "#fff",
            "#ffffff",
            "#FFFFFFFF",
            "white",
            "rgb(255,255,255)",
            "rgb(100% 100% 100%)",
            "hsl(0 0% 100%)",
        ] {
            assert_eq!(known(v), white, "{v}");
        }
        for v in [
            "transparent",
            "rgba(0,0,0,0)",
            "hsla(120deg, 50%, 50%, 0)",
            "#0000",
            "rgb(0 0 0 / 0%)",
        ] {
            assert!(known(v).is_some_and(Rgba::is_transparent), "{v}");
        }
        let blue = known("#0057b8");
        assert!(blue.is_some_and(|b| !b.looks_like(Rgba::WHITE)));
        assert!(known("#fffffe").is_some_and(|c| c.looks_like(Rgba::WHITE)));
        let red = known("hsl(0.5turn 100% 50%)");
        assert!(
            red.is_some_and(|c| c.looks_like(Rgba::opaque(0, 255, 255))),
            "{red:?}"
        );
        for v in [
            "inherit",
            "#ggg",
            "rgb(1,2)",
            "url(x)",
            "",
            "foo",
            "rgb(foo 0 0)",
        ] {
            assert_eq!(parse_colour(v), None, "{v}");
        }
        // #2401: `currentcolor` is the "current" paint (CSS Color 4 §6.4),
        // in any case and with CSS whitespace around it.
        for v in ["currentcolor", "CurrentColor", " currentColor\t"] {
            assert_eq!(parse_colour(v), Some(Paint::Current), "{v}");
        }
        assert_eq!(parse_colour("\u{a0}currentcolor"), None);
    }

    /// The `Rgba` a value names, when it names one this computes.
    fn known(v: &str) -> Option<Rgba> {
        match parse_colour(v) {
            Some(Paint::Known(c)) => Some(c),
            _ => None,
        }
    }

    /// #2401: the system colours, CSS Color 4 §6.2 (19) and the deprecated
    /// ones of §6.3 (23), written out here by hand from the spec.
    #[test]
    fn system_colours_are_the_specs() {
        let spec_6_2 = [
            "AccentColor",
            "AccentColorText",
            "ActiveText",
            "ButtonBorder",
            "ButtonFace",
            "ButtonText",
            "Canvas",
            "CanvasText",
            "Field",
            "FieldText",
            "GrayText",
            "Highlight",
            "HighlightText",
            "LinkText",
            "Mark",
            "MarkText",
            "SelectedItem",
            "SelectedItemText",
            "VisitedText",
        ];
        let spec_6_3 = [
            "ActiveBorder",
            "ActiveCaption",
            "AppWorkspace",
            "Background",
            "ButtonHighlight",
            "ButtonShadow",
            "CaptionText",
            "InactiveBorder",
            "InactiveCaption",
            "InactiveCaptionText",
            "InfoBackground",
            "InfoText",
            "Menu",
            "MenuText",
            "Scrollbar",
            "ThreeDDarkShadow",
            "ThreeDFace",
            "ThreeDHighlight",
            "ThreeDLightShadow",
            "ThreeDShadow",
            "Window",
            "WindowFrame",
            "WindowText",
        ];
        let mut expected: Vec<String> = spec_6_2
            .iter()
            .chain(&spec_6_3)
            .map(|s| s.to_ascii_lowercase())
            .collect();
        let mut table: Vec<String> = SYSTEM.iter().map(|s| (*s).to_owned()).collect();
        for name in &table {
            assert_eq!(*name, name.to_ascii_lowercase(), "lower-case");
        }
        expected.sort();
        table.sort();
        let before = table.len();
        table.dedup();
        assert_eq!(table.len(), before, "no duplicates");
        assert_eq!(table, expected);
        // None of them is also a named colour.
        assert!(SYSTEM.iter().all(|s| named(s).is_none()));
        // The page's own pair is pinned; the rest are the WebView's palette.
        for (v, c) in [
            ("Canvas", Rgba::WHITE),
            (" CANVAS ", Rgba::WHITE),
            ("field", Rgba::WHITE),
            ("window", Rgba::WHITE),
            ("background", Rgba::WHITE),
            ("CanvasText", Rgba::BLACK),
            ("fieldtext", Rgba::BLACK),
            ("WindowText", Rgba::BLACK),
            // #2412: measured black in #2439, not Canvas.
            ("ActiveCaption", Rgba::BLACK),
        ] {
            assert_eq!(light(v), Some(Paint::Known(c)), "{v}");
        }
        assert_eq!(
            parse_colour("AccentColor"),
            Some(Paint::Unpinned("accentcolor".into()))
        );
        assert_eq!(
            parse_colour("buttonface"),
            Some(Paint::Unpinned("buttonface".into()))
        );
        // §6.3 reads each deprecated one as a §6.2 colour.
        for (old, new) in [
            ("activeborder", "buttonborder"),
            ("appworkspace", "canvas"),
            ("background", "canvas"),
            ("buttonhighlight", "buttonface"),
            ("buttonshadow", "buttonface"),
            ("captiontext", "canvastext"),
            ("inactiveborder", "buttonborder"),
            ("inactivecaption", "canvas"),
            ("inactivecaptiontext", "graytext"),
            ("infobackground", "canvas"),
            ("infotext", "canvastext"),
            ("menu", "canvas"),
            ("menutext", "canvastext"),
            ("scrollbar", "canvas"),
            ("threeddarkshadow", "buttonborder"),
            ("threedface", "buttonface"),
            ("threedhighlight", "buttonborder"),
            ("threedlightshadow", "buttonborder"),
            ("threedshadow", "buttonborder"),
            ("window", "canvas"),
            ("windowframe", "buttonborder"),
            ("windowtext", "canvastext"),
        ] {
            assert_eq!(parse_colour(old), parse_colour(new), "{old}");
            assert!(SYSTEM.contains(&old) && SYSTEM.contains(&new), "{old}");
        }
        assert_eq!(
            parse_colour("\u{a0}canvas"),
            None,
            "U+00A0 isn't CSS whitespace"
        );
    }

    /// #2419: with "Dark message bodies" on, the WebView takes these from
    /// its dark palette, measured in #2439 (API 34, WebView 113.0.5672.136);
    /// the rest are the same in both.
    #[test]
    fn dark_palette_is_the_webviews() {
        let known = |c| Some(Paint::Known(c));
        for (v, want) in [
            ("canvas", known(Rgba::DARK_CANVAS)),
            ("Window", known(Rgba::DARK_CANVAS)),
            ("activecaption", known(Rgba::DARK_CANVAS)),
            ("field", known(Rgba::opaque(0x3b, 0x3b, 0x3b))),
            ("canvastext", known(Rgba::WHITE)),
            ("FieldText", known(Rgba::WHITE)),
            ("windowtext", known(Rgba::WHITE)),
            ("-webkit-text", known(Rgba::WHITE)),
            (
                "-webkit-link",
                Some(Paint::Either(Rgba::DARK_LINK_TEXT, Rgba::DARK_VISITED_TEXT)),
            ),
            ("-webkit-activelink", known(Rgba::opaque(0xff, 0x9e, 0x9e))),
            ("rgb(from -webkit-link r g b)", dark("-webkit-link")),
            (
                "rgb(from canvastext r g 0)",
                known(Rgba::opaque(255, 255, 0)),
            ),
            // Measured light in the dark palette too.
            ("linktext", known(Rgba::LINK_TEXT)),
            ("visitedtext", known(Rgba::VISITED_TEXT)),
            ("activetext", known(Rgba::ACTIVE_TEXT)),
            ("buttonface", Some(Paint::Unpinned("buttonface".into()))),
            ("#123456", known(Rgba::opaque(0x12, 0x34, 0x56))),
        ] {
            assert_eq!(dark(v), want, "{v}");
        }
        // One the same in both palettes is never `Schemed`.
        for v in [
            "linktext",
            "buttonface",
            "#fff",
            "currentcolor",
            "rgb(from linktext r g b)",
        ] {
            assert!(!matches!(parse_colour(v), Some(Paint::Schemed(_))), "{v}");
        }
        assert!(matches!(parse_colour("canvas"), Some(Paint::Schemed(_))));
    }

    /// #2419: darkening as measured in #2439, within 24 of each measured
    /// colour (summed over the channels), with both candidates where the
    /// measurement can't tell.
    #[test]
    fn darkening_is_the_webviews() {
        let hex = |v: u32| Rgba::opaque((v >> 16) as u8, (v >> 8) as u8, v as u8);
        let near = |got: Rgba, want: Rgba| {
            (got.r - want.r).abs() + (got.g - want.g).abs() + (got.b - want.b).abs() <= 24.0
        };
        // Measured: (colour, drawn as text, drawn as a background).
        for (c, text, background) in [
            (0x000000, 0xffffff, 0x000000),
            (0x202020, 0xf8f8f8, 0x202020),
            (0x404040, 0xcecece, 0x404040),
            (0x606060, 0xa9a9a9, 0x606060),
            (0x808080, 0x878787, 0x808080),
            (0xa0a0a0, 0xa0a0a0, 0xa0a0a0),
            (0xc0c0c0, 0xc0c0c0, 0xc0c0c0),
            (0xc8c8c8, 0xc8c8c8, 0xc8c8c8),
            (0xe0e0e0, 0xe0e0e0, 0x323232),
            (0xffffff, 0xffffff, 0x121212),
            (0x0000ee, 0xe5a1ff, 0x0000ee),
            (0x551a8b, 0xffb8ff, 0x551a8b),
            (0xff0000, 0xff1203, 0xff0000),
        ] {
            let (c, text, background) = (hex(c), hex(text), hex(background));
            for (role, want) in [(Role::Text, text), (Role::Background, background)] {
                let got = c.darkened(role);
                assert!(
                    got.iter().any(|g| near(*g, want)),
                    "{c:?} as {role:?}: {got:?}"
                );
            }
        }
        // Between the measured thresholds, kept or inverted.
        let [kept, inverted] = hex(0x8c8c8c).darkened(Role::Text);
        assert_eq!(kept, hex(0x8c8c8c));
        assert!(inverted.r < kept.r, "{inverted:?}");
        let [kept, inverted] = hex(0xd0d0d0).darkened(Role::Background);
        assert_eq!(kept, hex(0xd0d0d0));
        assert!(inverted.r < 0x50 as f32, "{inverted:?}");
        // Alpha is kept.
        let half = Rgba {
            a: 0.5,
            ..Rgba::BLACK
        };
        assert!(half.darkened(Role::Text).iter().all(|c| c.a == 0.5));
    }

    /// #2408: the link colours are Chromium's light defaults, which the
    /// visibility check draws link text in: LinkText #0000EE, VisitedText
    /// #551A8B, ActiveText #FF0000. Written by hand from its UA palette.
    #[test]
    fn link_colours_are_the_webviews_defaults() {
        for (v, rgb) in [
            ("linktext", [0, 0, 0xee]),
            (" LinkText ", [0, 0, 0xee]),
            ("visitedtext", [0x55, 0x1a, 0x8b]),
            ("VisitedText", [0x55, 0x1a, 0x8b]),
            ("activetext", [0xff, 0, 0]),
        ] {
            assert_eq!(
                parse_colour(v),
                Some(Paint::Known(Rgba::opaque(rgb[0], rgb[1], rgb[2]))),
                "{v}"
            );
        }
        for name in ["linktext", "visitedtext", "activetext"] {
            assert!(SYSTEM.contains(&name), "{name} stays a system colour");
        }
        // A relative colour from one is computed.
        assert_eq!(
            parse_colour("rgb(from linktext r g b)"),
            Some(Paint::Known(Rgba::LINK_TEXT))
        );
    }

    /// #2407: Chromium's author-visible colour keywords (its
    /// `css_value_keywords`), each read as the colour it draws.
    #[test]
    fn webkit_colour_keywords_are_chromiums() {
        for name in WEBKIT.iter().map(|(name, _)| *name) {
            assert!(name.starts_with("-webkit-"), "{name}");
            assert_eq!(name, name.to_ascii_lowercase(), "{name}");
            assert!(!SYSTEM.contains(&name) && named(name).is_none(), "{name}");
        }
        // The link colour of the text's link state, as the link's own.
        let link = Some(Paint::Either(Rgba::LINK_TEXT, Rgba::VISITED_TEXT));
        for (v, want) in [
            ("-webkit-link", link.clone()),
            (" -WebKit-Link ", link.clone()),
            ("-webkit-activelink", parse_colour("activetext")),
            ("-webkit-text", Some(Paint::Known(Rgba::BLACK))),
            (
                "-webkit-focus-ring-color",
                Some(Paint::Unpinned("-webkit-focus-ring-color".into())),
            ),
            ("rgb(from -webkit-link r g b)", link.clone()),
            (
                "rgb(from -webkit-link 255 255 255 / r)",
                Some(Paint::Either(
                    Rgba {
                        a: 0.0,
                        ..Rgba::WHITE
                    },
                    Rgba {
                        a: 1.0,
                        ..Rgba::WHITE
                    },
                )),
            ),
            (
                "rgb(from -webkit-link 1 2 3)",
                Some(Paint::Known(Rgba::opaque(1, 2, 3))),
            ),
            (
                "rgb(from -webkit-text r g b)",
                Some(Paint::Known(Rgba::BLACK)),
            ),
            (
                "rgb(from -webkit-focus-ring-color r g b / 1)",
                Some(Paint::Unpinned("-webkit-focus-ring-color".into())),
            ),
            ("-webkit-foo", None),
            ("-webkit-", None),
            ("-moz-default-color", None),
            ("-ms-link", None),
            ("-o-link", None),
            ("-internal-quirk-inherit", None),
            ("\u{a0}-webkit-link", None),
        ] {
            assert_eq!(light(v), want, "{v:?}");
        }
        // HTML attributes don't read them: a legacy colour is digits.
        assert_ne!(parse_legacy_colour("-webkit-link"), Some(Rgba::LINK_TEXT));
        assert_ne!(parse_legacy_colour("-webkit-text"), Some(Rgba::BLACK));
    }

    /// #2401: `none` is 0 in the modern layout only (CSS Color 4 §4.4); the
    /// legacy one with commas drops it.
    #[test]
    fn none_is_zero_in_the_modern_layout() {
        assert_eq!(known("hsl(none 0% 100%)"), Some(Rgba::WHITE));
        assert_eq!(known("HSL( NONE 0% 100% )"), Some(Rgba::WHITE));
        assert_eq!(known("hsl(none 100% 50%)"), Some(Rgba::opaque(255, 0, 0)));
        let grey = Rgba {
            r: 127.5,
            g: 127.5,
            b: 127.5,
            a: 1.0,
        };
        assert_eq!(known("hsl(0 none 50%)"), Some(grey));
        assert_eq!(known("rgb(none none none)"), Some(Rgba::BLACK));
        assert_eq!(
            known("rgb(255 255 255 / none)"),
            Some(Rgba {
                a: 0.0,
                ..Rgba::WHITE
            })
        );
        assert_eq!(
            known("rgba(none 0 0 / none)"),
            Some(Rgba {
                a: 0.0,
                ..Rgba::BLACK
            })
        );
        for v in [
            "hsl(none, 0%, 100%)",
            "rgb(none, 0, 0)",
            "rgba(0, 0, 0, none)",
            "rgb(none 0)",
            "rgb(auto 0 0)",
            "rgb(0 0 0 none)",
        ] {
            assert_eq!(parse_colour(v), None, "{v}");
        }
    }

    /// #2401: relative colour syntax (CSS Color 5 §4) is a valid colour in
    /// current Chromium. From a colour this computes it is computed (self-
    /// review); from `currentcolor` or the WebView's palette it is that
    /// origin when its channels are unchanged, transparent with an alpha of
    /// its own under 0.1, and otherwise unpinned, in one spelling.
    #[test]
    fn relative_colours_are_read() {
        let transparent = |c: Rgba| Some(Paint::Known(Rgba { a: 0.0, ..c }));
        for (v, c) in [
            ("rgb(from white r g b)", Some(Paint::Known(Rgba::WHITE))),
            ("RGB(from white r g b)", Some(Paint::Known(Rgba::WHITE))),
            (
                "rgba(from #fff r g b / alpha)",
                Some(Paint::Known(Rgba::WHITE)),
            ),
            ("hsl(from #fff h s l)", Some(Paint::Known(Rgba::WHITE))),
            (
                "hsl(from red h s l)",
                Some(Paint::Known(Rgba::opaque(255, 0, 0))),
            ),
            (
                "hsl(from red h 0 l)",
                known("hsl(0 0% 50%)").map(Paint::Known),
            ),
            (
                "hsl(from white h s 50%)",
                known("hsl(0 0% 50%)").map(Paint::Known),
            ),
            (
                "rgb(from rgb(0 0 0) r g b)",
                Some(Paint::Known(Rgba::BLACK)),
            ),
            (
                "rgb(from canvas none g b)",
                Some(Paint::Known(Rgba::opaque(0, 255, 255))),
            ),
            (
                "rgb(from rgb(from white r g b) r g b)",
                Some(Paint::Known(Rgba::WHITE)),
            ),
            ("rgb(from #fff0 r g b)", transparent(Rgba::WHITE)),
            (
                "rgb(from red r g b / 0)",
                transparent(Rgba::opaque(255, 0, 0)),
            ),
            (
                "rgb(from red 255 255 255 / 50%)",
                Some(Paint::Known(Rgba {
                    a: 0.5,
                    ..Rgba::WHITE
                })),
            ),
            ("rgb(from currentcolor r g b)", Some(Paint::Current)),
            ("rgb(from currentcolor r g b / alpha)", Some(Paint::Current)),
            ("rgb(from currentcolor r g b / 0)", transparent(Rgba::BLACK)),
            (
                "rgb(from accentcolor r g b)",
                Some(Paint::Unpinned("accentcolor".into())),
            ),
            (
                "hsl(from threedface h s l)",
                Some(Paint::Unpinned("buttonface".into())),
            ),
            (
                "rgb(from accentcolor r g 0)",
                Some(Paint::Unpinned("rgb(from accentcolor r g 0)".into())),
            ),
            (
                " RGB(  from\taccentcolor   r g 0 ) ",
                Some(Paint::Unpinned("rgb(from accentcolor r g 0)".into())),
            ),
            (
                "rgb(from accentcolor r g b / 0.5)",
                Some(Paint::Unpinned("rgb(from accentcolor r g b/0.5)".into())),
            ),
        ] {
            assert_eq!(light(v), c, "{v}");
        }
        // A browser drops these, so the earlier colour stays.
        for v in [
            "rgb(from foo r g b)",
            "rgb(from white h s l)",
            "hsl(from white r g b)",
            "rgb(from white r, g, b)",
            "rgb(from white r g)",
            "rgb(from white r g b alpha)",
            "rgb(from white 1px g b)",
            "rgb(from)",
            "rgb(from )",
            "rgb(fromwhite r g b)",
            "rgb(from white h s l / 1)",
        ] {
            assert_eq!(parse_colour(v), None, "{v}");
        }
    }

    /// #2401 review round 1: a relative colour from the WebView's palette is
    /// computed when its channels don't read the origin (a system colour is
    /// opaque, so its `alpha` is 1); one from `currentcolor` keeps its
    /// channels to resolve later; one nested past the limit is unreadable,
    /// not dropped; `from` and the origin end where the tokenizer ends them.
    #[test]
    fn relative_colours_review_round_1() {
        let white = Some(Paint::Known(Rgba::WHITE));
        for (v, c) in [
            ("rgb(from accentcolor 255 255 255 / 1)", white.clone()),
            ("rgb(from accentcolor 255 255 255)", white.clone()),
            ("rgb(from accentcolor 255 255 255 / alpha)", white.clone()),
            ("hsl(from accentcolor 0 0% 100% / 1)", white.clone()),
            ("hsl(from highlight 0 0% 100%)", white.clone()),
            (
                "rgb(from accentcolor alpha alpha alpha)",
                Some(Paint::Known(Rgba::opaque(1, 1, 1))),
            ),
            ("rgb(from#fff r g b)", white.clone()),
            ("rgb(from #fff r g b)", white.clone()),
            (
                "rgb(from rgb(from accentcolor r g 0) 255 255 255 / 1)",
                white.clone(),
            ),
            ("hsl(from#fff h s l)", white.clone()),
            ("rgb(from rgb(255 255 255)r g b)", white.clone()),
            ("rgb(from rgb(from#fff r g b)r g b)", white.clone()),
            (
                "rgb(from #fff.5 g b)",
                Some(Paint::Known(Rgba {
                    r: 0.5,
                    ..Rgba::WHITE
                })),
            ),
            (
                "rgb(from white+5 g b)",
                Some(Paint::Known(Rgba {
                    r: 5.0,
                    ..Rgba::WHITE
                })),
            ),
            // Unknown: alpha from a channel of the palette's colour, or the
            // alpha of a relative colour that is itself unpinned.
            (
                "rgb(from accentcolor r g b / r)",
                Some(Paint::Unpinned("rgb(from accentcolor r g b/r)".into())),
            ),
            (
                "rgb(from rgb(from accentcolor r g b / r) 255 255 255)",
                Some(Paint::Unpinned(
                    "rgb(from rgb(from accentcolor r g b/r) 255 255 255)".into(),
                )),
            ),
            (
                "rgb(from rgb(from rgb(from rgb(from rgb(from white r g b) r g b) r g b) r g b) r g b)",
                Some(Paint::Unreadable),
            ),
            // Self-review: one spelling for one palette colour.
            (
                "rgb(from accentcolor r g b / 1)",
                Some(Paint::Unpinned("accentcolor".into())),
            ),
            (
                "rgba(from accentcolor r g 0)",
                Some(Paint::Unpinned("rgb(from accentcolor r g 0)".into())),
            ),
            (
                "rgb(from threedface r g 0 / 100%)",
                Some(Paint::Unpinned("rgb(from buttonface r g 0)".into())),
            ),
            (
                "hsla(from highlight h s 50% / alpha)",
                Some(Paint::Unpinned("hsl(from highlight h s 50%)".into())),
            ),
        ] {
            assert_eq!(light(v), c, "{v}");
        }
        for v in [
            "rgb(fromwhite r g b)",
            "rgb(from#fffr g b)",
            "rgb(from #fff% r g b)",
            "rgb(from white) r g b)",
        ] {
            assert_eq!(parse_colour(v), None, "{v}");
        }
        // From `currentcolor`: resolved against the current colour.
        let resolve = |v: &str, current: Rgba| match parse_colour(v) {
            Some(Paint::FromCurrent(r)) => r.resolve(current),
            other => panic!("{v}: {other:?}"),
        };
        let red = Rgba::opaque(255, 0, 0);
        assert_eq!(
            resolve("rgb(from currentcolor r g b / 0.9)", Rgba::WHITE),
            Some(Rgba {
                a: 0.9,
                ..Rgba::WHITE
            })
        );
        assert_eq!(
            resolve("rgb(from currentcolor 255 255 255)", red),
            Some(Rgba::WHITE)
        );
        assert_eq!(resolve("rgb(from currentcolor r g b / r)", red), Some(red));
        assert_eq!(
            resolve("rgb(from currentcolor r g b / g)", red),
            Some(Rgba { a: 0.0, ..red })
        );
        assert_eq!(
            resolve("hsl(from currentcolor h 0% l)", red),
            known("hsl(0 0% 50%)")
        );
        assert_eq!(
            resolve(
                "rgb(from rgb(from currentcolor r g b / 0.5) 255 g b)",
                Rgba::BLACK
            ),
            Some(Rgba {
                r: 255.0,
                a: 0.5,
                ..Rgba::BLACK
            })
        );
    }

    /// #2401 (same root cause, sibling 1): HTML's rules for parsing a legacy
    /// colour value, expected results worked by hand from the standard.
    #[test]
    fn legacy_colours_follow_the_html_rules() {
        let opaque = |r, g, b| Some(Rgba::opaque(r, g, b));
        for (v, c) in [
            ("white", opaque(255, 255, 255)),
            (" White ", opaque(255, 255, 255)),
            ("#fff", opaque(255, 255, 255)),
            ("#ffffff", opaque(255, 255, 255)),
            ("ffffff", opaque(255, 255, 255)),
            ("FFFFFF", opaque(255, 255, 255)),
            // Three parts of one digit each: `f` is 15.
            ("fff", opaque(15, 15, 15)),
            ("chucknorris", opaque(192, 0, 0)),
            ("#0000ff00", opaque(0, 0xff, 0)),
            ("#123456789", opaque(0x12, 0x45, 0x78)),
            // `canvas`: not a named colour to HTML, so digits: `ca00a0`.
            ("canvas", opaque(0xca, 0x00, 0xa0)),
            ("currentcolor", opaque(0xc0, 0xe0, 0x00)),
            ("#", opaque(0, 0, 0)),
            ("\u{1F600}", opaque(0, 0, 0)),
        ] {
            assert_eq!(parse_legacy_colour(v), c, "{v}");
        }
        for v in ["", "transparent", "TRANSPARENT", " transparent "] {
            assert_eq!(parse_legacy_colour(v), None, "{v}");
        }
        // Only the empty string fails; whitespace is stripped after.
        for v in [" ", "  ", "\t\n"] {
            assert_eq!(parse_legacy_colour(v), opaque(0, 0, 0), "{v:?}");
        }
        // A long value: at most 128 code points read, no panic.
        assert!(parse_legacy_colour(&"f".repeat(100_000)).is_some());
    }

    proptest::proptest! {
        /// #2401: neither reader panics on any text.
        #[test]
        fn colour_readers_never_panic(v in ".{0,64}", f in "(rgb|hsl)\\((from )?[a-z0-9 ,/%#().-]{0,48}\\)") {
            let _ = parse_colour(&v);
            let _ = parse_legacy_colour(&v);
            let _ = parse_colour(&f);
            let _ = parse_legacy_colour(&f);
        }
    }
}
