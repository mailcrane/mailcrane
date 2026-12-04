//! Reads the `<string>` values an Android `strings*.xml` file holds (#1408).
//!
//! `build.rs` uses it to collect the names the apps show standard folders
//! by; the crate compiles it in its tests too. It reads only what Android
//! resource files hold: comments, `<string name="...">` elements with text,
//! CDATA and inline tags such as `<xliff:g>`, XML entities and Android's
//! backslash escapes. Std only, so the build adds no dependency.

/// The `(name, body)` of every `<string>` in `xml`, in file order, with
/// comments skipped. Each body is raw: only the strings a caller needs go
/// through [`unescape`], so a string it doesn't use can't fail the build.
/// `Err` names what couldn't be read.
pub fn strings(xml: &str) -> Result<Vec<(String, String)>, String> {
    let xml = without_comments(xml)?;
    let mut out = Vec::new();
    let mut rest = xml.as_str();
    while let Some(start) = rest.find("<string") {
        let after = rest.get(start + "<string".len()..).unwrap_or_default();
        // `<string-array>` and the like aren't strings.
        if !after.starts_with(|c: char| c.is_whitespace() || c == '>' || c == '/') {
            rest = after;
            continue;
        }
        let tag_end = after
            .find('>')
            .ok_or_else(|| "a <string> tag isn't closed".to_owned())?;
        let tag = after.get(..tag_end).unwrap_or_default();
        let body_and_rest = after.get(tag_end + 1..).unwrap_or_default();
        let name = attribute(tag, "name").ok_or_else(|| "a <string> has no name".to_owned())?;
        if tag.trim_end().ends_with('/') {
            out.push((name, String::new()));
            rest = body_and_rest;
            continue;
        }
        let close = body_and_rest
            .find("</string>")
            .ok_or_else(|| format!("<string name=\"{name}\"> isn't closed"))?;
        let body = body_and_rest.get(..close).unwrap_or_default();
        out.push((name, body.to_owned()));
        rest = body_and_rest
            .get(close + "</string>".len()..)
            .unwrap_or_default();
    }
    Ok(out)
}

/// `xml` without its `<!-- ... -->` comments.
fn without_comments(xml: &str) -> Result<String, String> {
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(start) = rest.find("<!--") {
        out.push_str(rest.get(..start).unwrap_or_default());
        let after = rest.get(start + 4..).unwrap_or_default();
        let end = after
            .find("-->")
            .ok_or_else(|| "a comment isn't closed".to_owned())?;
        rest = after.get(end + 3..).unwrap_or_default();
    }
    out.push_str(rest);
    Ok(out)
}

/// The value of attribute `name` in a tag's text, in `"` or `'`.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let mut rest = tag;
    while let Some(at) = rest.find(name) {
        let before_ok = at == 0
            || rest
                .get(..at)
                .and_then(|b| b.chars().last())
                .is_some_and(char::is_whitespace);
        let after = rest.get(at + name.len()..)?.trim_start();
        if let (true, Some(value)) = (before_ok, after.strip_prefix('=')) {
            let value = value.trim_start();
            let quote = value.chars().next().filter(|&q| q == '"' || q == '\'')?;
            let value = value.get(1..)?;
            return value
                .find(quote)
                .and_then(|end| value.get(..end))
                .map(str::to_owned);
        }
        rest = rest.get(at + name.len()..)?;
    }
    None
}

/// A `<string>` body as the app shows it: CDATA kept as written, inline
/// tags dropped with their text kept, XML entities decoded, and then, as
/// Android's resource compiler (aapt2) does, unescaped double quotes
/// removed wherever they are, `\n`, `\t` and `\uXXXX` decoded, and any
/// other backslash dropped with the character after it kept (`\'`, `\"`,
/// `\\`, `\@`, `\?`, `\#`).
pub fn unescape(body: &str) -> Result<String, String> {
    // XML first: tags, CDATA and entities.
    let mut text = String::with_capacity(body.len());
    let mut rest = body;
    loop {
        let Some(lt) = rest.find(['<', '&']) else {
            text.push_str(rest);
            break;
        };
        text.push_str(rest.get(..lt).unwrap_or_default());
        let at = rest.get(lt..).unwrap_or_default();
        if let Some(cdata) = at.strip_prefix("<![CDATA[") {
            let end = cdata
                .find("]]>")
                .ok_or_else(|| "a CDATA section isn't closed".to_owned())?;
            text.push_str(cdata.get(..end).unwrap_or_default());
            rest = cdata.get(end + 3..).unwrap_or_default();
        } else if at.starts_with('<') {
            let end = at
                .find('>')
                .ok_or_else(|| "a tag isn't closed".to_owned())?;
            rest = at.get(end + 1..).unwrap_or_default();
        } else {
            let end = at
                .find(';')
                .ok_or_else(|| "an entity isn't closed".to_owned())?;
            let entity = at.get(1..end).unwrap_or_default();
            text.push(entity_char(entity).ok_or_else(|| format!("unknown entity &{entity};"))?);
            rest = at.get(end + 1..).unwrap_or_default();
        }
    }
    // Then Android's own quoting.
    let mut out = String::with_capacity(text.len());
    let mut chars = text.trim().chars();
    while let Some(c) = chars.next() {
        if c == '"' {
            continue;
        }
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                let code = u32::from_str_radix(&hex, 16)
                    .ok()
                    .filter(|_| hex.len() == 4)
                    .and_then(char::from_u32)
                    .ok_or_else(|| format!("bad escape \\u{hex}"))?;
                out.push(code);
            }
            Some(c) => out.push(c),
            None => return Err("a value ends in a backslash".to_owned()),
        }
    }
    Ok(out)
}

/// The character an XML entity's name (between `&` and `;`) stands for.
fn entity_char(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => {
            let number = entity.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => number.parse().ok()?,
            };
            char::from_u32(code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bodies are raw, so an escape no caller unescapes can't fail.
    fn one(xml: &str) -> Vec<(String, String)> {
        strings(xml).unwrap_or_else(|e| vec![("error".to_owned(), e)])
    }

    #[test]
    fn reads_plain_strings_and_skips_others() {
        let xml = r#"<resources>
            <string name="folder_trash">Trash</string>
            <string-array name="x"><item>No</item></string-array>
            <string name="folder_spam" translatable="false">Spam</string>
            <plurals name="p"><item quantity="one">No</item></plurals>
            <string name="empty"></string>
            <string name="closed"/>
            <string name="raw">a\q &amp;</string>
        </resources>"#;
        assert_eq!(
            one(xml),
            [
                ("folder_trash", "Trash"),
                ("folder_spam", "Spam"),
                ("empty", ""),
                ("closed", ""),
                ("raw", r"a\q &amp;"),
            ]
            .map(|(n, v)| (n.to_owned(), v.to_owned()))
        );
    }

    #[test]
    fn skips_comments_even_ones_holding_a_string() {
        let xml = r#"<resources>
            <!-- <string name="folder_trash">Old</string> -->
            <string name="folder_trash">Bin</string>
        </resources>"#;
        assert_eq!(one(xml), [("folder_trash".to_owned(), "Bin".to_owned())]);
    }

    #[test]
    fn decodes_each_escape() {
        for (body, want) in [
            (r"Don\'t", "Don't"),
            (r#"Say \"hi\""#, "Say \"hi\""),
            (r"a\\b", "a\\b"),
            (r"a\nb", "a\nb"),
            (r"a\tb", "a\tb"),
            (r"\@home", "@home"),
            (r"\?x", "?x"),
            (r"\u00e9t\u00E9", "\u{e9}t\u{e9}"),
            (r#""  quoted  ""#, "  quoted  "),
            (r#""Alle" Mails"#, "Alle Mails"),
            (r"\#work \x", "#work x"),
            // An `&quot;` is an unescaped quote to aapt2 too.
            ("&amp;&lt;&gt;&quot;&apos;", "&<>'"),
            ("&#233;&#xE9;", "\u{e9}\u{e9}"),
            ("<![CDATA[<b>&amp;</b>]]>", "<b>&amp;</b>"),
            (r#"<xliff:g id="n">Alle</xliff:g> Mails"#, "Alle Mails"),
            ("  Trash\n  ", "Trash"),
        ] {
            assert_eq!(unescape(body).as_deref(), Ok(want), "{body}");
        }
    }

    #[test]
    fn refuses_what_it_cannot_read() {
        for body in [r"a\", r"\u12", "&nope;", "&amp", "<b", "<![CDATA[x"] {
            assert!(unescape(body).is_err(), "{body}");
        }
        assert!(strings("<string name=\"a\">x").is_err());
        assert!(strings("<!-- x").is_err());
        assert!(strings("<string>x</string>").is_err());
    }
}
