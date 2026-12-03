//! Content lines (RFC 5545 §3.1): unfolding, splitting a line into name,
//! parameters and value, text escapes (§3.3.11), and the reverse for
//! writing (folding and escaping).

use super::CalendarError;
use crate::limits::{MAX_CALENDAR_LINE_BYTES, MAX_CALENDAR_PROPERTIES};

/// One content line: `NAME;PARAM=value,value:value`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Property {
    /// Upper-case.
    pub name: String,
    /// Parameter names upper-case; values unquoted, as written otherwise.
    pub params: Vec<(String, Vec<String>)>,
    /// As written: text escapes not yet undone.
    pub value: String,
}

impl Property {
    /// The first value of parameter `name` (upper-case).
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, v)| v.first())
            .map(String::as_str)
    }

    /// The line again, unfolded, for copying into a reply: parameter values
    /// that need it are quoted (§3.2). Control characters are dropped: a
    /// bare CR left in a value would start a line of the sender's choosing
    /// in the reply (§3.1 allows none in a value but HTAB).
    pub fn to_line(&self) -> String {
        let clean = |s: &str| -> String {
            s.chars()
                .filter(|c| *c == '\t' || !c.is_control())
                .collect()
        };
        let mut out = clean(&self.name);
        for (name, values) in &self.params {
            out.push(';');
            out.push_str(&clean(name));
            out.push('=');
            let joined: Vec<String> = values.iter().map(|v| quote_param(v)).collect();
            out.push_str(&joined.join(","));
        }
        out.push(':');
        out.push_str(&clean(&self.value));
        out
    }
}

/// A parameter value, quoted if it holds `:`, `;` or `,` (§3.1). A DQUOTE
/// can't be written inside one at all, so any are dropped, as are control
/// characters.
pub fn quote_param(value: &str) -> String {
    let clean: String = value
        .chars()
        .filter(|c| *c != '"' && !c.is_control())
        .collect();
    if clean.contains([':', ';', ',']) {
        format!("\"{clean}\"")
    } else {
        clean
    }
}

/// Splits `text` into unfolded content lines (§3.1: a line break followed
/// by a space or tab continues the line). Bare LF line breaks are accepted
/// too. Empty lines are dropped.
pub(crate) fn unfold(text: &str) -> Result<Vec<String>, CalendarError> {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(rest) = raw.strip_prefix([' ', '\t']) {
            if let Some(last) = lines.last_mut() {
                last.push_str(rest);
                if last.len() > MAX_CALENDAR_LINE_BYTES {
                    return Err(CalendarError::LineTooLong);
                }
                continue;
            }
        }
        if raw.is_empty() {
            continue;
        }
        if raw.len() > MAX_CALENDAR_LINE_BYTES {
            return Err(CalendarError::LineTooLong);
        }
        if lines.len() >= MAX_CALENDAR_PROPERTIES {
            return Err(CalendarError::TooManyProperties);
        }
        lines.push(raw.to_owned());
    }
    Ok(lines)
}

/// Folds one content line into lines of at most 75 octets (§3.1), never
/// splitting a UTF-8 character, joined with CRLF and a space. No trailing
/// line break.
pub fn fold(line: &str) -> String {
    let mut out = String::with_capacity(line.len() + line.len() / 70 * 3);
    let mut width = 0;
    for c in line.chars() {
        // The first line holds 75 octets; continuation lines 74 plus the
        // leading space.
        if width + c.len_utf8() > 75 {
            out.push_str("\r\n ");
            width = 1;
        }
        out.push(c);
        width += c.len_utf8();
    }
    out
}

/// Escapes TEXT for a property value (§3.3.11): backslash, semicolon,
/// comma and line breaks. Other control characters are dropped.
pub fn escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str("\\n");
            }
            '\n' => out.push_str("\\n"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Undoes TEXT escapes (§3.3.11): `\\`, `\;`, `\,`, `\n` and `\N`. A
/// backslash before anything else is dropped.
pub fn unescape_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// Undoes RFC 6868 caret encoding in a parameter value: `^n` is a line
/// break, `^'` a DQUOTE and `^^` a caret.
fn uncaret(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '^' {
            match chars.peek() {
                Some('n') => {
                    chars.next();
                    out.push('\n');
                    continue;
                }
                Some('\'') => {
                    chars.next();
                    out.push('"');
                    continue;
                }
                Some('^') => {
                    chars.next();
                    out.push('^');
                    continue;
                }
                _ => {}
            }
        }
        out.push(c);
    }
    out
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-'
}

/// Splits one unfolded content line (§3.1). `None` if it isn't one.
pub(crate) fn parse_line(line: &str) -> Option<Property> {
    let name_end = line.find([';', ':'])?;
    let name = line.get(..name_end)?;
    if name.is_empty() || !name.chars().all(is_name_char) {
        return None;
    }
    let mut params = Vec::new();
    let mut rest = line.get(name_end..)?;
    loop {
        let mut chars = rest.chars();
        match chars.next()? {
            ':' => {
                return Some(Property {
                    name: name.to_ascii_uppercase(),
                    params,
                    value: chars.as_str().to_owned(),
                })
            }
            ';' => {
                let body = chars.as_str();
                let eq = body.find('=')?;
                let pname = body.get(..eq)?;
                if pname.is_empty() || !pname.chars().all(is_name_char) {
                    return None;
                }
                let mut values = Vec::new();
                let mut after = body.get(eq + 1..)?;
                loop {
                    let (value, next) = if let Some(quoted) = after.strip_prefix('"') {
                        let close = quoted.find('"')?;
                        (quoted.get(..close)?, quoted.get(close + 1..)?)
                    } else {
                        let end = after.find([',', ';', ':'])?;
                        (after.get(..end)?, after.get(end..)?)
                    };
                    values.push(uncaret(value));
                    match next.strip_prefix(',') {
                        Some(more) => after = more,
                        None => {
                            after = next;
                            break;
                        }
                    }
                }
                params.push((pname.to_ascii_uppercase(), values));
                rest = after;
            }
            _ => return None,
        }
    }
}
