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

/// `value` is one number and unit and nothing else (spaces aside).
pub(super) fn single(value: &str) -> Option<Dimension> {
    let v = value.trim();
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

/// The number starting at `i`: its end, and its value if it's finite.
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
    let n = v
        .get(i..end)
        .and_then(|s| s.parse::<f32>().ok())
        .filter(|n| n.is_finite());
    (end, n)
}

/// The unit after a number ending at `i`: `%`, or an identifier when the
/// next characters start one (§4.3.9). Returns its end and text.
fn unit(v: &str, i: usize) -> (usize, &str) {
    let b = v.as_bytes();
    if b.get(i) == Some(&b'%') {
        return (i + 1, "%");
    }
    let starts_ident = match b.get(i) {
        Some(b'-') => b.get(i + 1).is_some_and(|&c| is_name_start(c) || c == b'-'),
        Some(&c) => is_name_start(c),
        None => false,
    };
    if !starts_ident {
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
    }
}
