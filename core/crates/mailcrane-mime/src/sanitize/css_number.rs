//! CSS numbers in a declaration's value, read the way a browser's tokenizer
//! reads them (CSS Syntax Level 3, §4.3.3 and §4.3.12), so the checks that
//! look at sizes and offsets see what the browser sees (#1013 review).
//!
//! `0-9999px` is two numbers, `0` and `-9999px`, because a `-` followed by a
//! digit starts a number; `+0px` and `0e0px` are zero; a unit is an
//! identifier or `%`.

/// One number and its unit (lowercase; empty for a bare number).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Dimension {
    pub(super) value: f32,
    pub(super) unit: String,
}

/// Every number in `value`, with its unit. Numbers inside an identifier
/// (`h1`, `a-1`) aren't numbers.
pub(super) fn dimensions(value: &str) -> Vec<Dimension> {
    let b = value.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if starts_number(b, i) {
            let (end, n) = number(value, i);
            let (after, unit) = unit(value, end);
            if let Some(n) = n {
                out.push(Dimension {
                    value: n,
                    unit: unit.to_ascii_lowercase(),
                });
            }
            i = after.max(i + 1);
        } else if is_name_char(b[i]) {
            // An identifier runs to its end, digits and `-` included.
            while i < b.len() && is_name_char(b[i]) {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    out
}

/// One component of a value, as the tokenizer reads it (CSS Syntax §4.3).
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Component {
    /// A number, percentage or dimension.
    Dimension(Dimension),
    /// An identifier (lowercase), such as `auto`.
    Ident(String),
    /// One of the delimiters the caller allowed, such as `,` or `/`.
    Delim(char),
}

/// CSS whitespace: space, tab, LF, CR and FF (CSS Syntax §4.2), and nothing
/// else. U+00A0 and the other Unicode spaces start an identifier instead
/// (#1096).
pub(super) fn is_css_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

/// `value` without leading and trailing CSS whitespace.
pub(super) fn trim_css(value: &str) -> &str {
    value.trim_matches(is_css_space)
}

/// The components of `value`, separated by CSS whitespace or by nothing at
/// all where the tokenizer starts a new one (`0-9999px` is `0` and
/// `-9999px`; #1095). `delims` are the one-character delimiters the caller
/// accepts. Anything else (a function, a string, another delimiter) gives
/// `None`: a browser would drop the declaration. A number too large for `f32`
/// is clamped to `±f32::MAX` and one too small is 0 (#1105).
/// One pass over the bytes.
pub(super) fn components(value: &str, delims: &[char]) -> Option<Vec<Component>> {
    let b = value.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        if is_css_space(char::from(c)) {
            i += 1;
        } else if starts_number(b, i) {
            let (end, n) = number(value, i);
            let (after, unit) = unit(value, end);
            out.push(Component::Dimension(Dimension {
                value: n?,
                unit: unit.to_ascii_lowercase(),
            }));
            i = after;
        } else if starts_ident(b, i) {
            let mut end = i;
            while b.get(end).is_some_and(|&c| is_name_char(c)) {
                end += 1;
            }
            if b.get(end) == Some(&b'(') {
                return None;
            }
            out.push(Component::Ident(value.get(i..end)?.to_ascii_lowercase()));
            i = end;
        } else if c.is_ascii() && delims.contains(&char::from(c)) {
            out.push(Component::Delim(char::from(c)));
            i += 1;
        } else {
            return None;
        }
    }
    Some(out)
}

/// `value` is one number and unit and nothing else (CSS whitespace aside).
pub(super) fn single(value: &str) -> Option<Dimension> {
    let v = trim_css(value);
    let b = v.as_bytes();
    if !starts_number(b, 0) {
        return None;
    }
    let (end, n) = number(v, 0);
    let (after, unit) = unit(v, end);
    if after != v.len() {
        return None;
    }
    Some(Dimension {
        value: n?,
        unit: unit.to_ascii_lowercase(),
    })
}

fn is_name_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'-' || c >= 0x80
}

fn is_name_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || c >= 0x80
}

/// Whether an identifier starts at `i` (§4.3.9; escapes aren't read, and
/// the sanitiser drops them anyway).
fn starts_ident(b: &[u8], i: usize) -> bool {
    match b.get(i) {
        Some(b'-') => b.get(i + 1).is_some_and(|&c| is_name_start(c) || c == b'-'),
        Some(&c) => is_name_start(c),
        None => false,
    }
}

/// Whether a number starts at `i` (§4.3.10).
fn starts_number(b: &[u8], i: usize) -> bool {
    let at = |k: usize| b.get(i + k).copied();
    let digit = |c: Option<u8>| c.is_some_and(|c| c.is_ascii_digit());
    match at(0) {
        Some(b'+' | b'-') => digit(at(1)) || (at(1) == Some(b'.') && digit(at(2))),
        Some(b'.') => digit(at(1)),
        c => digit(c),
    }
}

/// The number starting at `i`: its end, and its value, clamped to `±f32::MAX`
/// (and 0 for underflow) when it doesn't fit (#1105).
fn number(v: &str, i: usize) -> (usize, Option<f32>) {
    let b = v.as_bytes();
    let mut end = i;
    if matches!(b.get(end), Some(b'+' | b'-')) {
        end += 1;
    }
    while b.get(end).is_some_and(u8::is_ascii_digit) {
        end += 1;
    }
    if b.get(end) == Some(&b'.') && b.get(end + 1).is_some_and(u8::is_ascii_digit) {
        end += 1;
        while b.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
    }
    if matches!(b.get(end), Some(b'e' | b'E')) {
        let mut j = end + 1;
        if matches!(b.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        if b.get(j).is_some_and(u8::is_ascii_digit) {
            while b.get(j).is_some_and(u8::is_ascii_digit) {
                j += 1;
            }
            end = j;
        }
    }
    // Too large for f32: clamped with its sign kept, as a browser clamps it
    // to its largest value (#1105), not dropped: `-1e39px` is still a huge
    // negative offset. Too small (`1e-999`) is 0.
    let n = v
        .get(i..end)
        .and_then(|s| s.parse::<f32>().ok())
        .map(saturate);
    (end, n)
}

/// `x` within `±f32::MAX` (an infinity clamped, its sign kept), and NaN as 0:
/// for the arithmetic on a clamped number, which mustn't become infinite or
/// NaN (#1105).
pub(super) fn saturate(x: f32) -> f32 {
    if x.is_nan() {
        0.0
    } else {
        x.clamp(-f32::MAX, f32::MAX)
    }
}

/// The unit after a number ending at `i`: `%`, or an identifier when the
/// next characters start one (§4.3.9). Returns its end and text.
fn unit(v: &str, i: usize) -> (usize, &str) {
    let b = v.as_bytes();
    if b.get(i) == Some(&b'%') {
        return (i + 1, "%");
    }
    if !starts_ident(b, i) {
        return (i, "");
    }
    let mut end = i;
    while b.get(end).is_some_and(|&c| is_name_char(c)) {
        end += 1;
    }
    (end, v.get(i..end).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(value: f32, unit: &str) -> Dimension {
        Dimension {
            value,
            unit: unit.into(),
        }
    }

    #[test]
    fn numbers_are_read_as_a_browser_reads_them() {
        assert_eq!(
            dimensions("0 0 0-9999px"),
            [d(0.0, ""), d(0.0, ""), d(0.0, ""), d(-9999.0, "px")]
        );
        assert_eq!(dimensions("+0px"), [d(0.0, "px")]);
        assert_eq!(dimensions("0e0px"), [d(0.0, "px")]);
        assert_eq!(dimensions("-1.5E+2%"), [d(-150.0, "%")]);
        assert_eq!(dimensions(".5em -.5em"), [d(0.5, "em"), d(-0.5, "em")]);
        assert_eq!(dimensions("auto"), []);
        assert_eq!(
            dimensions("h1 a-1"),
            [],
            "digits inside identifiers aren't numbers"
        );
        assert_eq!(
            dimensions("rgb(1,-2,3)"),
            [d(1.0, ""), d(-2.0, ""), d(3.0, "")]
        );
        assert_eq!(single(" +0px "), Some(d(0.0, "px")));
        assert_eq!(single("0e0px"), Some(d(0.0, "px")));
        assert_eq!(single("1px 2px"), None);
        assert_eq!(single("auto"), None);
        assert_eq!(
            single("\t1px\n"),
            Some(d(1.0, "px")),
            "CSS whitespace is trimmed"
        );
        assert_eq!(
            single("\u{a0}1px"),
            None,
            "U+00A0 isn't CSS whitespace (#1096)"
        );
        assert_eq!(
            single("1px\u{2003}").map(|d| d.unit),
            Some("px\u{2003}".to_owned()),
            "U+2003 is part of the unit, so no length unit matches"
        );
    }

    /// #1095: components as the tokenizer splits them.
    #[test]
    fn components_split_where_the_tokenizer_does() {
        use Component::{Delim, Dimension as D, Ident};
        assert_eq!(
            components("0-9999px", &[]),
            Some(vec![D(d(0.0, "")), D(d(-9999.0, "px"))])
        );
        assert_eq!(
            components("10px\tAUTO", &[]),
            Some(vec![D(d(10.0, "px")), Ident("auto".into())])
        );
        assert_eq!(
            components("-9999px-9999px", &[]),
            Some(vec![D(d(-9999.0, "px-9999px"))]),
            "a unit is an identifier, `-` and digits included"
        );
        assert_eq!(
            components("auto-9999px", &[]),
            Some(vec![Ident("auto-9999px".into())])
        );
        assert_eq!(
            components("0\u{a0}-9999px", &[]),
            Some(vec![D(d(0.0, "\u{a0}-9999px"))]),
            "U+00A0 starts the unit"
        );
        assert_eq!(
            components("255,0-0", &[',']),
            Some(vec![
                D(d(255.0, "")),
                Delim(','),
                D(d(0.0, "")),
                D(d(-0.0, ""))
            ])
        );
        assert_eq!(
            components("0,-9999px", &[]),
            None,
            "a delimiter not allowed"
        );
        assert_eq!(components("calc(0px) 1px", &[]), None, "a function");
        assert_eq!(
            components("255.", &[]),
            None,
            "`.` is a delimiter after 255"
        );
        assert_eq!(components("\"a\"", &[]), None);
        assert_eq!(
            components(&"9".repeat(60), &[]),
            Some(vec![D(d(f32::MAX, ""))]),
            "too large for f32: clamped (#1105)"
        );
        assert_eq!(components("", &[]), Some(vec![]));
    }

    /// #1105: a number too large for f32 is clamped with its sign, not dropped; one too small is 0.
    #[test]
    fn overflow_is_clamped_and_underflow_is_zero() {
        assert_eq!(single("-1e39px"), Some(d(-f32::MAX, "px")));
        assert_eq!(single("1e39px"), Some(d(f32::MAX, "px")));
        assert_eq!(
            single("-1e-999px").map(|x| x.value < 0.0),
            Some(false),
            "-0 isn't negative"
        );
        assert_eq!(
            dimensions("margin:0 -1e39px"),
            [d(0.0, ""), d(-f32::MAX, "px")]
        );
        assert_eq!(saturate(f32::INFINITY), f32::MAX);
        assert_eq!(saturate(f32::NEG_INFINITY), -f32::MAX);
        assert_eq!(saturate(f32::NAN), 0.0);
    }
}
