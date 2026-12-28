//! The sender's direction for the whole message (#1861): a `dir` on the
//! document's `<body>`, else on its `<html>`. The sanitiser keeps neither tag
//! (it parses the message as a fragment), so the value is read here and
//! handed on as a typed [`Dir`], never as markup: only `ltr`, `rtl` and
//! `auto` are taken (HTML Living Standard §3.2.6.4, "The `dir` attribute",
//! whose keywords match without regard to ASCII case), and anything else is
//! ignored. `dir` is an enumerated attribute, so its value is compared whole,
//! with no whitespace trimmed (HTML Living Standard §2.3.3, "Keywords and
//! enumerated attributes": an ASCII case-insensitive match for a keyword):
//! `dir="LTR "` is an invalid value, as it is to a browser.
//!
//! A linear scan of the document's start, as far as its body: whitespace,
//! comments, the doctype, `<html>`, `<head>` and what may go in a head
//! (HTML Living Standard §13.2.6.4.2 to §13.2.6.4.6, the "before html" to
//! "after head" insertion modes). It stops at the first `<body>` start tag,
//! and at anything that would start the body without one (text or any other
//! tag), so a `<body>` after content, in a table or in a quoted reply is not
//! the document's and is never read. (A browser would add such a later
//! `<body>`'s or `<html>`'s `dir` to the body or root when it has none,
//! §13.2.6.4.7, "in body", a start tag whose name is `body` or `html`; this
//! scan doesn't, so a quoted reply's own `<body dir>` never sets the whole
//! message's direction.) The `dir` on the first `<html>` start
//! tag counts, and of a repeated attribute the first, as the tokenizer keeps
//! it (§13.2.5.33, "Attribute name state").
//!
//! It is simpler than a parser where that can only make it miss a direction,
//! never invent one: character references in the value aren't decoded (such
//! a value is ignored); `<noscript>`, `<template>` and `<frameset>` stop the
//! scan; a script's escape states aren't followed. Whatever it reads, the
//! result is one of three fixed values or `None`, so the sender can only
//! choose the direction, as a `dir` on a `<div>` around everything already
//! lets them.

/// A direction a `dir` attribute names (HTML Living Standard §3.2.6.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    /// `ltr`: left to right.
    Ltr,
    /// `rtl`: right to left.
    Rtl,
    /// `auto`: from the text's first strong character.
    Auto,
}

impl Dir {
    /// The attribute value, lower-case.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ltr => "ltr",
            Self::Rtl => "rtl",
            Self::Auto => "auto",
        }
    }

    /// The direction `value` names, compared whole without regard to ASCII
    /// case; `None` for anything else, whitespace around a keyword included
    /// (§2.3.3: an enumerated attribute's value isn't trimmed).
    fn parse(value: &[u8]) -> Option<Self> {
        [Self::Ltr, Self::Rtl, Self::Auto]
            .into_iter()
            .find(|d| value.eq_ignore_ascii_case(d.as_str().as_bytes()))
    }
}

/// ASCII whitespace as the tokenizer reads it (§13.2.5): tab, line feed,
/// form feed, space, and carriage return (which preprocessing turns into a
/// line feed, §13.2.3.5).
fn is_space(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | b'\x0C' | b'\r' | b' ')
}

/// The message-wide direction of `html`: the valid `dir` of the document's
/// `<body>`, else of its `<html>` (as a browser lays the body out: an
/// invalid value on the body leaves it inheriting the root's). Linear in
/// the length of the document's head.
pub(crate) fn message_dir(html: &str) -> Option<Dir> {
    let b = html.as_bytes();
    let mut at = 0;
    // The first `<html>` start tag's `dir`, once that tag is seen.
    let mut root: Option<Option<Dir>> = None;
    let mut body: Option<Dir> = None;
    loop {
        while b.get(at).copied().is_some_and(is_space) {
            at += 1;
        }
        // A byte-order mark is dropped before tokenizing (§13.2.3.1).
        if at == 0 && b.starts_with("\u{feff}".as_bytes()) {
            at = 3;
            continue;
        }
        if b.get(at) != Some(&b'<') {
            break;
        }
        let rest = b.get(at..).unwrap_or_default();
        if rest.starts_with(b"<!--") {
            match comment_end(b, at + 4) {
                Some(end) => at = end,
                None => break,
            }
        } else if rest.starts_with(b"<!") || rest.starts_with(b"<?") {
            // The doctype, or a bogus comment: up to the next `>`.
            match find(b, at + 2, b">") {
                Some(gt) => at = gt + 1,
                None => break,
            }
        } else if rest.starts_with(b"</") {
            let Some(tag) = read_tag(b, at + 2) else {
                break;
            };
            // `</body>`, `</html>` and `</br>` start the body; any other
            // end tag before it is ignored (§13.2.6.4.4 to §13.2.6.4.6).
            if matches!(tag.name.as_str(), "body" | "html" | "br") {
                break;
            }
            at = tag.end;
        } else if rest.get(1).is_some_and(u8::is_ascii_alphabetic) {
            let Some(tag) = read_tag(b, at + 1) else {
                break;
            };
            at = tag.end;
            match tag.name.as_str() {
                "html" => {
                    if root.is_none() {
                        root = Some(tag.dir);
                    }
                }
                "head" | "meta" | "link" | "base" | "basefont" | "bgsound" => {}
                "title" | "style" | "script" | "noframes" => match raw_text_end(b, at, &tag.name) {
                    Some(end) => at = end,
                    None => break,
                },
                "body" => {
                    body = tag.dir;
                    break;
                }
                // Anything else starts the body (or, for `noscript`,
                // `template` and `frameset`, isn't followed).
                _ => break,
            }
        } else {
            // A `<` that starts no tag is text.
            break;
        }
    }
    body.or(root.flatten())
}

/// The next occurrence of `needle` at or after `from`.
fn find(b: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    b.get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| from + p)
}

/// Past the end of a comment whose text starts at `from` (§13.2.5.43 to
/// §13.2.5.52): `<!-->` and `<!--->` end at once; otherwise the first `-->`
/// or `--!>`.
fn comment_end(b: &[u8], from: usize) -> Option<usize> {
    let rest = b.get(from..)?;
    if rest.starts_with(b">") {
        return Some(from + 1);
    }
    if rest.starts_with(b"->") {
        return Some(from + 2);
    }
    let mut at = from;
    loop {
        let dash = find(b, at, b"--")?;
        let after = b.get(dash + 2..).unwrap_or_default();
        if after.starts_with(b">") {
            return Some(dash + 3);
        }
        if after.starts_with(b"!>") {
            return Some(dash + 4);
        }
        at = dash + 1;
    }
}

/// Past the end tag `</name` (any case, then whitespace, `/` or `>`) that
/// closes raw text or RCDATA starting at `from` (§13.2.5.2, §13.2.5.3).
fn raw_text_end(b: &[u8], from: usize, name: &str) -> Option<usize> {
    let mut at = from;
    loop {
        let open = find(b, at, b"</")?;
        let after = open + 2;
        let named = b
            .get(after..after + name.len())
            .is_some_and(|n| n.eq_ignore_ascii_case(name.as_bytes()));
        let ends = b
            .get(after + name.len())
            .is_some_and(|&c| is_space(c) || c == b'/' || c == b'>');
        if named && ends {
            return read_tag(b, after).map(|t| t.end);
        }
        at = after;
    }
}

/// A tag read from its name onwards.
struct Tag {
    /// The name, ASCII lower-case.
    name: String,
    /// Its first `dir` attribute's value, if that is a direction.
    dir: Option<Dir>,
    /// Past its closing `>`.
    end: usize,
}

/// Reads the tag whose name starts at `from` (§13.2.5.8 to §13.2.5.40):
/// the name, then attributes up to the `>` that isn't in a quoted value.
/// `None` when the input ends first: the tokenizer drops such a tag.
fn read_tag(b: &[u8], from: usize) -> Option<Tag> {
    let mut at = from;
    while b
        .get(at)
        .is_some_and(|&c| !is_space(c) && c != b'/' && c != b'>')
    {
        at += 1;
    }
    let name = String::from_utf8_lossy(b.get(from..at)?).to_ascii_lowercase();
    let mut dir_seen = false;
    let mut dir = None;
    loop {
        // Before attribute name: whitespace and `/` are skipped.
        while b.get(at).is_some_and(|&c| is_space(c) || c == b'/') {
            at += 1;
        }
        if *b.get(at)? == b'>' {
            return Some(Tag {
                name,
                dir,
                end: at + 1,
            });
        }
        // Attribute name: a leading `=` is part of it.
        let name_start = at;
        at += 1;
        while b
            .get(at)
            .is_some_and(|&c| !is_space(c) && !matches!(c, b'/' | b'>' | b'='))
        {
            at += 1;
        }
        let attr = b.get(name_start..at)?;
        while b.get(at).copied().is_some_and(is_space) {
            at += 1;
        }
        let mut value: &[u8] = &[];
        if b.get(at) == Some(&b'=') {
            at += 1;
            while b.get(at).copied().is_some_and(is_space) {
                at += 1;
            }
            match b.get(at)? {
                &q @ (b'"' | b'\'') => {
                    let close = find(b, at + 1, &[q])?;
                    value = b.get(at + 1..close)?;
                    at = close + 1;
                }
                // A missing value: the `>` ends the tag next time round.
                b'>' => {}
                _ => {
                    let start = at;
                    while b.get(at).is_some_and(|&c| !is_space(c) && c != b'>') {
                        at += 1;
                    }
                    value = b.get(start..at)?;
                }
            }
        }
        if attr.eq_ignore_ascii_case(b"dir") && !dir_seen {
            dir_seen = true;
            dir = Dir::parse(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The issue's table (#1861), each expected value by hand from what a
    /// browser does with the markup.
    #[test]
    fn the_message_direction_table() {
        let long = format!("<body dir=\"{}\">x", "r".repeat(10 * 1024));
        let cases: &[(&str, Option<Dir>)] = &[
            ("<body dir=\"rtl\">x", Some(Dir::Rtl)),
            ("<html dir=\"rtl\"><body>x", Some(Dir::Rtl)),
            ("<html dir=rtl><body>x", Some(Dir::Rtl)),
            ("<BODY DIR=\"Auto\">x", Some(Dir::Auto)),
            ("<body dir=\"LTR\">x", Some(Dir::Ltr)),
            // An enumerated attribute's value isn't trimmed (§2.3.3): with
            // whitespace it's invalid, and the body inherits the root's.
            ("<body dir=\"LTR \">x", None),
            ("<body dir=\"\n rtl\n\">x", None),
            ("<body dir=\" rtl\">x", None),
            ("<html dir=\"rtl\"><body dir=\"LTR \">x", Some(Dir::Rtl)),
            ("<html dir=\" rtl\"><body>x", None),
            ("<html dir=\"ltr\"><body dir=\"rtl\">x", Some(Dir::Rtl)),
            ("<html dir=\"rtl\"><body dir=\"evil\">x", Some(Dir::Rtl)),
            // Not a direction: ignored.
            ("<body dir=\"evil\">x", None),
            ("<body dir=\"\">x", None),
            ("<body dir>x", None),
            ("<body dir=\"rtl;color:red\">x", None),
            ("<body dir=\"r\0tl\">x", None),
            ("<body dir=\"&#114;tl\">x", None),
            (&long, None),
            // The first of a repeated attribute, as the tokenizer keeps it.
            ("<body dir=\"rtl\" dir=\"ltr\">x", Some(Dir::Rtl)),
            ("<body dir=\"evil\" DIR=\"ltr\">x", None),
            // The first `<body>` is the document's.
            ("<body dir=\"rtl\"><body dir=\"ltr\">x", Some(Dir::Rtl)),
            ("<body><body dir=\"rtl\">x", None),
            // A `<body>` after content, in a table or in a quote isn't.
            ("<p>x</p><body dir=\"rtl\">", None),
            ("hi<body dir=\"rtl\">", None),
            ("<table><tr><td><body dir=\"rtl\">", None),
            ("<blockquote><html><body dir=\"rtl\">q", None),
            ("<html><body><p>Hi</p><blockquote><body dir=\"rtl\">q", None),
            // What may come before the body is skipped.
            (
                "\u{feff} <!DOCTYPE html>\n<!-- c <body dir=ltr> -->\
                 <html lang=ar dir=\"rtl\"><head><meta charset=\"utf-8\">\
                 <title>t <body dir=ltr></title>\
                 <style>p{color:red}</style><script>var a = '<body dir=ltr>';</script>\
                 </head>\n<body dir=\"rtl\" style=\"x\">x",
                Some(Dir::Rtl),
            ),
            ("<!--><body dir=rtl>", Some(Dir::Rtl)),
            ("<!---><body dir=rtl>", Some(Dir::Rtl)),
            ("<!-- a --!><body dir=rtl>", Some(Dir::Rtl)),
            ("<?xml version=\"1.0\"?><body dir=rtl>", Some(Dir::Rtl)),
            ("<html><head></head></p><body dir=rtl>", Some(Dir::Rtl)),
            ("<style>a</STYLE ><body dir=rtl>", Some(Dir::Rtl)),
            ("<body title=\"a>b\" dir=rtl>", Some(Dir::Rtl)),
            ("<body\ndir\n=\nrtl\n>", Some(Dir::Rtl)),
            ("<body/dir=rtl>", Some(Dir::Rtl)),
            // Unfinished: no direction.
            ("<body dir=\"rtl", None),
            ("<!-- <body dir=rtl>", None),
            ("<style><body dir=rtl>", None),
            ("<html dir=rtl", None),
            // Not followed: the scan stops.
            ("<template><body dir=rtl>", None),
            ("<noscript><body dir=rtl>", None),
            ("</body><body dir=rtl>", None),
            ("< body dir=rtl>", None),
            ("", None),
            ("<p dir=\"rtl\">x</p>", None),
        ];
        for (html, want) in cases {
            assert_eq!(message_dir(html), *want, "{html:?}");
        }
    }

    /// A long head, comment or style is read once: about a megabyte of each
    /// finishes at once, with the body's direction still found after it.
    #[test]
    fn a_long_head_is_read_in_linear_time() {
        let mb = 1 << 20;
        for head in [
            format!("<style>{}</style>", "-<a</b ".repeat(mb / 7)),
            format!("<!--{}-->", "- -".repeat(mb / 3)),
            format!("<title>{}</title>", "<".repeat(mb)),
            "<meta a=b>".repeat(mb / 10),
        ] {
            let html = format!("{head}<body dir=\"rtl\">x");
            let start = std::time::Instant::now();
            assert_eq!(message_dir(&html), Some(Dir::Rtl));
            assert!(start.elapsed() < std::time::Duration::from_secs(2));
        }
    }
}
