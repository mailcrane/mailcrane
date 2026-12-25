//! The sanitiser's allow-lists, in one place.
//!
//! **Changing anything in this file needs a maintainer's approval** (see
//! CONTRIBUTING.md, "Decisions that only maintainers make"). Loosening an
//! allow-list can let message HTML run code or leak information. Anything
//! not listed here is removed.

/// Tags that survive. Everything else is removed; the contents of the tags in
/// [`CLEAN_CONTENT_TAGS`] are removed with them. Deliberately absent: `script`,
/// `style`, `iframe`, `object`, `embed`, `form`, `input`, `button`,
/// `textarea`, `select`, `meta`, `link`, `base`, `svg`, `math`, `video`,
/// `audio`, `source`, `track`, `picture`, `map`, `area`.
pub(super) const TAGS: &[&str] = &[
    "a",
    "abbr",
    "address",
    "b",
    "big",
    "blockquote",
    "br",
    "caption",
    "center",
    "cite",
    "code",
    "col",
    "colgroup",
    "dd",
    "del",
    "div",
    "dl",
    "dt",
    "em",
    "font",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "i",
    "img",
    "ins",
    "li",
    "ol",
    "p",
    "pre",
    "q",
    "s",
    "small",
    "span",
    "strike",
    "strong",
    "sub",
    "sup",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "tt",
    "u",
    "ul",
];

/// Tags removed together with everything inside them.
pub(super) const CLEAN_CONTENT_TAGS: &[&str] = &[
    "script",
    "style",
    "iframe",
    "object",
    "embed",
    "noscript",
    "template",
    "svg",
    "math",
    "video",
    "audio",
    "head",
    "title",
    "frameset",
    "noframes",
    "applet",
    "xmp",
    "plaintext",
];

/// Attributes allowed on every allowed tag. No `id`, `name` (DOM clobbering),
/// `class`, `srcset`, `target` or `on*` handlers.
pub(super) const GENERIC_ATTRIBUTES: &[&str] = &["style", "title", "dir", "lang"];

/// Attributes allowed on one tag.
pub(super) const TAG_ATTRIBUTES: &[(&str, &[&str])] = &[
    ("a", &["href"]),
    // align, border, hspace, vspace: old-style image layout (#958, the lead's decision).
    (
        "img",
        &[
            "src", "alt", "width", "height", "align", "border", "hspace", "vspace",
        ],
    ),
    ("font", &["color", "face", "size"]),
    ("p", &["align"]),
    ("div", &["align"]),
    ("h1", &["align"]),
    ("h2", &["align"]),
    ("h3", &["align"]),
    ("h4", &["align"]),
    ("h5", &["align"]),
    ("h6", &["align"]),
    ("hr", &["align", "width", "size"]),
    (
        "table",
        &[
            "align",
            "bgcolor",
            "border",
            "cellpadding",
            "cellspacing",
            "width",
            "height",
        ],
    ),
    ("tr", &["align", "valign", "bgcolor"]),
    (
        "td",
        &[
            "align", "valign", "bgcolor", "width", "height", "colspan", "rowspan",
            // Keeps a price or date on one line (#958).
            "nowrap",
        ],
    ),
    (
        "th",
        &[
            "align", "valign", "bgcolor", "width", "height", "colspan", "rowspan",
            // As on `td` (#958).
            "nowrap",
        ],
    ),
    ("col", &["span", "width"]),
    ("colgroup", &["span", "width"]),
    // `start` and `value` are kept only from 0 to 99 (`filter_attribute`;
    // #2282): a marker's number is drawn text, and a big one spells a word
    // in an alphabetic or Roman style; two letters at most stay possible.
    ("ol", &["start", "type"]),
    ("li", &["value"]),
];

/// URL schemes allowed in `href`.
pub(super) const HREF_SCHEMES: &[&str] = &["https", "http", "mailto"];

/// Image types allowed in `data:` URLs in `img src`. SVG is not one of them.
pub(super) const DATA_IMAGE_TYPES: &[&str] = &["png", "jpeg", "gif", "webp"];

/// Schemes that can never be used for the internal `cid:` replacement URL.
pub(super) const FORBIDDEN_CID_SCHEMES: &[&str] = &[
    "javascript",
    "vbscript",
    "data",
    "file",
    "blob",
    "about",
    "http",
    "https",
    "mailto",
    "cid",
    "livescript",
    "mocha",
];

/// CSS properties kept in `style` attributes: colour, background colour,
/// font, text, spacing, border, size and alignment. Everything else (such as
/// `position`, `behavior`, `background-image`, `content`) is dropped.
pub(super) const CSS_PROPERTIES: &[&str] = &[
    "color",
    "background-color",
    "font",
    "font-family",
    "font-size",
    "font-style",
    "font-variant",
    "font-weight",
    "line-height",
    "text-align",
    "text-decoration",
    "text-indent",
    "text-transform",
    "letter-spacing",
    "word-spacing",
    "white-space",
    "vertical-align",
    "direction",
    "margin",
    "margin-top",
    "margin-right",
    "margin-bottom",
    "margin-left",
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
    "table-layout",
];

/// Layout properties kept only with one of their listed keyword values
/// (#958, the lead's decision): enough for real email layouts (columns that
/// float, cells that wrap), and nothing that positions content over other
/// content or hides it. `position` stays out, and so do `display:none` and
/// every `overflow` but `visible`: a hidden wrapper would hide a remote image
/// from the tracker check (#967 review), and a scrolling one clips just the
/// same once anything (its own size, a fixed table) holds it small (#1003).
/// An image's own `display:none` is still seen, through the tracker path.
pub(super) const KEYWORD_CSS_PROPERTIES: &[(&str, &[&str])] = &[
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
    ("overflow", &["visible"]),
    ("overflow-x", &["visible"]),
    ("overflow-y", &["visible"]),
    (
        "word-break",
        &["normal", "break-all", "keep-all", "break-word"],
    ),
    ("overflow-wrap", &["normal", "break-word", "anywhere"]),
    // Keywords only (#2267): a string here is drawn as each item's marker,
    // text no text node holds, so the link-text check (#976) never reads it.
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

/// `background` (the shorthand) is kept only when its value is a single
/// colour (#958): never an image, gradient or position.
pub(super) const COLOUR_ONLY_CSS_PROPERTIES: &[&str] = &["background"];

/// CSS functions allowed in values. `url(` and `expression(` are not.
pub(super) const CSS_FUNCTIONS: &[&str] = &["rgb", "rgba", "hsl", "hsla"];

/// A tracking pixel is an image this many pixels or smaller in either
/// direction.
pub(super) const TRACKER_MAX_PX: u32 = 2;

/// The viewport the tracker check prices viewport units at (#2939, the
/// lead's decision): the narrowest plausible phone, 320 px, so `1vw` is
/// 3.2 px. A lower bound, right for "is this tiny?"; the reach cap uses
/// [`REACH_VIEWPORT_PX`], an upper one, and an image's minimum size
/// [`MIN_SIZE_VIEWPORT_PX`].
pub(super) const TRACKER_VIEWPORT_PX: f32 = 320.0;

/// The viewport a `min-width` or `min-height` in a viewport unit is priced
/// at when deciding whether it holds an image open (#2939 self-review): the
/// 400 px phone they were read at before #2939, so no minimum that held an
/// image open then stops now, and none that a 400 px phone draws at 2 px or
/// less holds a tracker open.
pub(super) const MIN_SIZE_VIEWPORT_PX: f32 = 400.0;

/// Past this many pixels away, even to the right or down, content is out of
/// reach (#1114): browsers clamp layout to about 33.5 million px, and no real
/// email lays out further than 25 phone screens, so nobody scrolls there.
pub(super) const MAX_REACHABLE_PX: f32 = 10_000.0;

/// Allowed properties whose lengths move content (the element's own or what
/// follows it) as far as they say, so one past [`MAX_REACHABLE_PX`] takes it
/// out of reach (#1114, #1123). Not here: `max-width`/`max-height` only limit
/// a size, `border-radius` only rounds corners, and the rest hold no length.
pub(super) const REACH_CSS_PROPERTIES: &[&str] = &[
    "margin",
    "margin-top",
    "margin-right",
    "margin-bottom",
    "margin-left",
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
    "border-width",
    "border-spacing",
    "text-indent",
    "letter-spacing",
    "word-spacing",
    "line-height",
    "vertical-align",
    "font",
    "font-size",
    "width",
    "height",
    "min-width",
    "min-height",
];

/// Allowed HTML attributes that size or space content in pixels (or a `%`),
/// capped like [`REACH_CSS_PROPERTIES`] (#1123). `size` only on `hr`: on
/// `font` it is 1 to 7.
pub(super) const REACH_ATTRIBUTES: &[&str] = &[
    "width",
    "height",
    "hspace",
    "vspace",
    "cellpadding",
    "cellspacing",
    "border",
];

/// The largest plausible font, in px, for the reach cap only (#1123): an `em`
/// is converted at this size where the real one isn't known, so a large font
/// can't make a far offset read as near.
pub(super) const REACH_FONT_PX: f32 = 96.0;

/// The largest plausible viewport or containing block, in px (a tablet), for
/// the reach cap only (#1123): `vw`, `vh` and the other viewport units are
/// converted at this size.
pub(super) const REACH_VIEWPORT_PX: f32 = 1280.0;

#[cfg(test)]
mod tests {
    use super::{COLOUR_ONLY_CSS_PROPERTIES, CSS_PROPERTIES, KEYWORD_CSS_PROPERTIES};

    /// Allowed properties that keep a quoted string, each with why it can't be
    /// drawn as text (#2267).
    const KEEPS_A_STRING: &[(&str, &str)] = &[
        ("font-family", "a font name, never drawn"),
        ("font", "its string is the font name, never drawn"),
    ];

    /// Allowed properties whose CSS grammar takes no string at all: a browser
    /// drops the whole declaration, so a kept string draws nothing (#2267).
    /// One that can draw a string (`list-style-type`, `text-overflow`,
    /// `content`, `quotes`) takes keywords only, or isn't allowed.
    const NO_STRING_IN_GRAMMAR: &[&str] = &[
        "color",
        "background-color",
        "font-size",
        "font-style",
        "font-variant",
        "font-weight",
        "line-height",
        "text-align",
        "text-decoration",
        "text-indent",
        "text-transform",
        "letter-spacing",
        "word-spacing",
        "white-space",
        "vertical-align",
        "direction",
        "margin",
        "margin-top",
        "margin-right",
        "margin-bottom",
        "margin-left",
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
        "table-layout",
    ];

    /// #2267's guard: an allowed property that keeps a quoted string must be
    /// one that can't draw it. Allowing a new one fails this until someone
    /// decides which it is.
    #[test]
    fn no_allowed_property_draws_a_string() {
        let keyword_props = KEYWORD_CSS_PROPERTIES.iter().map(|(p, _)| *p);
        let all: Vec<&str> = CSS_PROPERTIES
            .iter()
            .copied()
            .chain(keyword_props)
            .chain(COLOUR_ONLY_CSS_PROPERTIES.iter().copied())
            .collect();
        for property in &all {
            for value in ["\"abc\"", "'abc'", "\"abc\" !important"] {
                let kept =
                    !super::super::filter_style(&format!("{property}:{value}"), false).is_empty();
                let listed = KEEPS_A_STRING.iter().any(|(p, _)| p == property)
                    || NO_STRING_IN_GRAMMAR.contains(property);
                assert!(
                    !kept || listed,
                    "{property}:{value} is kept: can it draw the string? Keywords only, or list it here"
                );
            }
        }
        // No stale entries: each listed property is still allowed.
        let listed = KEEPS_A_STRING
            .iter()
            .map(|(p, _)| p)
            .chain(NO_STRING_IN_GRAMMAR.iter());
        for property in listed {
            assert!(all.contains(property), "{property} is no longer allowed");
        }
        // The ones that draw a string are dropped with it.
        for declaration in [
            "list-style-type:\"abc\"",
            "list-style:\"abc\"",
            "list-style-image:\"abc\"",
            "content:\"abc\"",
            "quotes:\"abc\" \"abc\"",
            "text-overflow:\"abc\"",
            "counter-reset:x",
            "counter-increment:x",
            "counter-set:x",
        ] {
            assert_eq!(
                super::super::filter_style(declaration, false),
                "",
                "{declaration}"
            );
        }
    }
}
