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

    /// Practically not drawn.
    pub(super) fn is_transparent(self) -> bool {
        self.a < 0.1
    }

    /// Too close to `other` to read: within 24 summed over the three channels
    /// (`#fffffe` on `#ffffff` included).
    pub(super) fn looks_like(self, other: Self) -> bool {
        (self.r - other.r).abs() + (self.g - other.g).abs() + (self.b - other.b).abs() <= 24.0
    }
}

/// The colour `value` names, or `None` when it isn't one this knows
/// (`inherit`, `currentColor`, anything malformed).
pub(super) fn parse_colour(value: &str) -> Option<Rgba> {
    let v: String = trim_css(value)
        .chars()
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if let Some(hex) = v.strip_prefix('#') {
        return parse_hex(hex);
    }
    if let Some((function, rest)) = v.split_once('(') {
        let args = rest.strip_suffix(')')?;
        return match function {
            "rgb" | "rgba" => parse_rgb(args),
            "hsl" | "hsla" => parse_hsl(args),
            _ => None,
        };
    }
    if v == "transparent" {
        return Some(Rgba {
            a: 0.0,
            ..Rgba::BLACK
        });
    }
    NAMED
        .iter()
        .find(|(name, _)| *name == v)
        .map(|(_, rgb)| Rgba::opaque(rgb[0], rgb[1], rgb[2]))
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

/// The arguments of a colour function, read by the CSS tokenizer (#1095):
/// commas, CSS whitespace and one `/` before alpha separate them, and so
/// does nothing at all where a new number starts (`rgb(0-0-0)` is
/// `rgb(0 -0 -0)`, CSS Syntax §4.3). Every argument must be a number,
/// percentage or dimension; anything else (`255.`, an identifier such as
/// `\u{a0}255`) and a browser drops the colour.
///
/// The separators must form one of the two layouts CSS Color 4 accepts
/// (#1100 review): the legacy one, a comma between every pair of 3 or 4
/// arguments and no `/`; or the modern one, no commas, 3 arguments and an
/// optional `/` before a 4th. `rgb(255,0-0)`, `rgb(0 0, 0)`, `rgb(0,,0,0)`,
/// `rgb(/0 0 0)`, `rgb(0/0/0)` and `rgb(0 0 0 50%)` are dropped by a browser,
/// so they're no colour here either.
fn args(args: &str) -> Option<Vec<Dimension>> {
    let parts = components(args, &[',', '/'])?;
    let legacy = parts.iter().any(|c| matches!(c, Component::Delim(',')));
    let mut out = Vec::with_capacity(4);
    let mut expect_value = true;
    let mut slash = false;
    for part in parts {
        match part {
            Component::Dimension(d) if expect_value || !legacy => {
                // Modern: values follow each other; a 4th only after the `/`.
                if !legacy && !slash && out.len() == 3 {
                    return None;
                }
                out.push(d);
                expect_value = !legacy;
            }
            Component::Delim(',') if legacy && !expect_value => expect_value = true,
            Component::Delim('/') if !legacy && !slash && out.len() == 3 => slash = true,
            _ => return None,
        }
    }
    let complete = if legacy {
        !expect_value && (3..=4).contains(&out.len())
    } else {
        out.len() == 3 && !slash || out.len() == 4 && slash
    };
    complete.then_some(out)
}

fn channel(d: &Dimension) -> Option<f32> {
    let n = match d.unit.as_str() {
        "" => d.value,
        "%" => d.value * 2.55,
        _ => return None,
    };
    Some(n.clamp(0.0, 255.0))
}

fn alpha(d: Option<&Dimension>) -> Option<f32> {
    let Some(d) = d else {
        return Some(1.0);
    };
    let n = match d.unit.as_str() {
        "" => d.value,
        "%" => d.value / 100.0,
        _ => return None,
    };
    Some(n.clamp(0.0, 1.0))
}

fn parse_rgb(a: &str) -> Option<Rgba> {
    let a = args(a)?;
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

fn parse_hsl(a: &str) -> Option<Rgba> {
    let a = args(a)?;
    if !(3..=4).contains(&a.len()) {
        return None;
    }
    let hue = a.first()?;
    let degrees = match hue.unit.as_str() {
        "" | "deg" => hue.value,
        "grad" => hue.value * 0.9,
        "rad" => hue.value.to_degrees(),
        "turn" => hue.value * 360.0,
        _ => return None,
    };
    let percent = |d: &Dimension| match d.unit.as_str() {
        "" | "%" => Some((d.value / 100.0).clamp(0.0, 1.0)),
        _ => None,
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

    /// #1095/#1096: arguments as the tokenizer reads them. A missing
    /// separator before a signed number is still a separator; `255.` and a
    /// Unicode space are not part of a number, so a browser drops those.
    #[test]
    fn colour_arguments_follow_the_tokenizer() {
        assert_eq!(parse_colour("rgb(0-0-0)"), Some(Rgba::BLACK));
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
            parse_colour("rgb(0,0,0,0.5)").map(|c| c.a),
            Some(0.5),
            "legacy alpha"
        );
        // #1105: a number too large for f32 clamps, as in a browser: white.
        assert_eq!(parse_colour("rgb(1e39,1e39,1e39)"), Some(Rgba::WHITE));
        assert_eq!(parse_colour("rgb(-1e39 -1e39 -1e39)"), Some(Rgba::BLACK));
        // #1109 review: a huge hue in any unit stays a colour: saturation 0 is grey, here white.
        for hue in ["1e39turn", "1e39rad", "1e39grad", "-1e39deg", "1e39"] {
            let c = parse_colour(&format!("hsl({hue},0%,100%)")).expect(hue);
            assert!(c.looks_like(Rgba::WHITE), "{hue}: {c:?}");
        }
        assert_eq!(parse_colour("rgba(255, 255, 255, 1)"), Some(Rgba::WHITE));
        assert_eq!(parse_colour("hsl(0 0%-0%)"), Some(Rgba::BLACK));
        assert_eq!(parse_colour("rgb(0\t0\n0)"), Some(Rgba::BLACK));
        assert_eq!(parse_colour("rgb(255.,255.,255.)"), None);
        assert_eq!(parse_colour("rgb(1.,2,3)"), None);
        assert_eq!(parse_colour("rgb(255,\u{a0}255,255)"), None);
        assert_eq!(parse_colour("\u{a0}white"), None);
        assert_eq!(parse_colour("rgb (0,0,0)"), None, "no space before `(`");
        assert_eq!(parse_colour("rgb(0 0 0 / 50%)").map(|c| c.a), Some(0.5));
        assert_eq!(parse_colour("rgb(0px,0,0)"), None);
        assert_eq!(
            parse_colour("hsl(0.5turn,100%,50%)"),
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
            assert_eq!(parse_colour(v), white, "{v}");
        }
        for v in [
            "transparent",
            "rgba(0,0,0,0)",
            "hsla(120deg, 50%, 50%, 0)",
            "#0000",
            "rgb(0 0 0 / 0%)",
        ] {
            assert!(parse_colour(v).is_some_and(Rgba::is_transparent), "{v}");
        }
        let blue = parse_colour("#0057b8");
        assert!(blue.is_some_and(|b| !b.looks_like(Rgba::WHITE)));
        assert!(parse_colour("#fffffe").is_some_and(|c| c.looks_like(Rgba::WHITE)));
        let red = parse_colour("hsl(0.5turn 100% 50%)");
        assert!(
            red.is_some_and(|c| c.looks_like(Rgba::opaque(0, 255, 255))),
            "{red:?}"
        );
        for v in ["inherit", "currentcolor", "#ggg", "rgb(1,2)", "url(x)", ""] {
            assert_eq!(parse_colour(v), None, "{v}");
        }
    }
}
