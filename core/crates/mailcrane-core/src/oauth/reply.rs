//! A token endpoint's reply (RFC 6749 §5.1, §5.2), read from its JSON
//! (RFC 8259) without leaving a token behind (#2415, #2417).
//!
//! serde_json decodes a string that has an escape in a scratch buffer of its
//! own, and drops a half-built value (a reply that breaks after a token) or
//! a replaced one (a repeated key), all unwiped (#2418 review). So the reply
//! is read here instead, in place from the wiped body: each string is
//! decoded into a [`Zeroizing`] buffer sized once to its escaped length,
//! which its decoded form never passes, so it never grows and leaves no
//! copy behind; and on every path, an error, a broken reply or a replaced
//! value included, it is wiped when dropped.

use zeroize::Zeroizing;

/// How deep arrays and objects may nest, as in serde_json.
const MAX_DEPTH: usize = 128;

/// The members of a token reply the app reads. A member whose value is of
/// another type counts as absent: `expires_in` must be an integer of at
/// least 0 that fits a `u64`. A repeated key counts its last value.
#[derive(Default)]
pub(crate) struct TokenReply {
    pub error: Option<Zeroizing<String>>,
    pub token_type: Option<Zeroizing<String>>,
    pub access_token: Option<Zeroizing<String>>,
    pub refresh_token: Option<Zeroizing<String>>,
    pub expires_in: Option<u64>,
}

impl TokenReply {
    /// The reply in `body`, or `None` if `body` isn't one JSON value (with
    /// only whitespace around it, RFC 8259 §2). A value other than an
    /// object has none of the members.
    pub(crate) fn parse(body: &[u8]) -> Option<Self> {
        // RFC 8259 §8.1: JSON text is UTF-8.
        let text = std::str::from_utf8(body).ok()?;
        let mut p = Parser { text, i: 0 };
        p.ws();
        let reply = if p.peek() == Some(b'{') {
            p.top_object()?
        } else {
            p.skip_value(1)?;
            Self::default()
        };
        p.ws();
        (p.i == text.len()).then_some(reply)
    }
}

struct Parser<'a> {
    text: &'a str,
    i: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.i).copied()
    }

    fn eat(&mut self, b: u8) -> Option<()> {
        (self.peek() == Some(b)).then(|| self.i += 1)
    }

    /// RFC 8259 §2: whitespace is space, tab, line feed and carriage return.
    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn top_object(&mut self) -> Option<TokenReply> {
        let mut reply = TokenReply::default();
        self.eat(b'{')?;
        self.ws();
        if self.eat(b'}').is_some() {
            return Some(reply);
        }
        loop {
            self.ws();
            let key = self.string()?;
            self.ws();
            self.eat(b':')?;
            self.ws();
            if key.as_str() == "expires_in" {
                reply.expires_in = self.u64_value()?;
            } else {
                let value = self.string_value()?;
                let slot = match key.as_str() {
                    "error" => Some(&mut reply.error),
                    "token_type" => Some(&mut reply.token_type),
                    "access_token" => Some(&mut reply.access_token),
                    "refresh_token" => Some(&mut reply.refresh_token),
                    _ => None,
                };
                // A repeated key: the earlier value is wiped as it drops.
                if let Some(slot) = slot {
                    *slot = value;
                }
            }
            if !self.next_member(b'}')? {
                return Some(reply);
            }
        }
    }

    /// After a member or an element: `true` at a `,` (another follows),
    /// `false` at `close`.
    fn next_member(&mut self, close: u8) -> Option<bool> {
        self.ws();
        if self.eat(b',').is_some() {
            Some(true)
        } else {
            self.eat(close)?;
            Some(false)
        }
    }

    /// A value, as a string if it is one; any other value is read and
    /// dropped.
    fn string_value(&mut self) -> Option<Option<Zeroizing<String>>> {
        if self.peek() == Some(b'"') {
            self.string().map(Some)
        } else {
            self.skip_value(2).map(|()| None)
        }
    }

    /// A value, as a `u64` if it is a whole number from 0 to `u64::MAX`
    /// written without a fraction or an exponent.
    fn u64_value(&mut self) -> Option<Option<u64>> {
        if !self.peek().is_some_and(|b| b.is_ascii_digit()) {
            return self.skip_value(2).map(|()| None);
        }
        let start = self.i;
        self.number()?;
        Some(self.text[start..self.i].parse::<u64>().ok())
    }

    /// Reads one value and drops it; `depth` is how deep it would nest.
    fn skip_value(&mut self, depth: usize) -> Option<()> {
        match self.peek()? {
            b'"' => self.string().map(drop),
            b'{' | b'[' if depth > MAX_DEPTH => None,
            b'{' => {
                self.i += 1;
                self.ws();
                if self.eat(b'}').is_some() {
                    return Some(());
                }
                loop {
                    self.ws();
                    drop(self.string()?);
                    self.ws();
                    self.eat(b':')?;
                    self.ws();
                    self.skip_value(depth + 1)?;
                    if !self.next_member(b'}')? {
                        return Some(());
                    }
                }
            }
            b'[' => {
                self.i += 1;
                self.ws();
                if self.eat(b']').is_some() {
                    return Some(());
                }
                loop {
                    self.ws();
                    self.skip_value(depth + 1)?;
                    if !self.next_member(b']')? {
                        return Some(());
                    }
                }
            }
            b't' => self.literal("true"),
            b'f' => self.literal("false"),
            b'n' => self.literal("null"),
            _ => self.number(),
        }
    }

    fn literal(&mut self, word: &str) -> Option<()> {
        self.text[self.i..]
            .starts_with(word)
            .then(|| self.i += word.len())
    }

    /// RFC 8259 §6: `-? (0 | [1-9][0-9]*) (.[0-9]+)? ([eE][+-]?[0-9]+)?`.
    fn number(&mut self) -> Option<()> {
        self.eat(b'-');
        match self.peek()? {
            b'0' => self.i += 1,
            b'1'..=b'9' => self.digits(),
            _ => return None,
        }
        if self.eat(b'.').is_some() {
            self.at_digit()?;
            self.digits();
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.i += 1;
            }
            self.at_digit()?;
            self.digits();
        }
        Some(())
    }

    fn at_digit(&self) -> Option<()> {
        self.peek().filter(u8::is_ascii_digit).map(drop)
    }

    fn digits(&mut self) {
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.i += 1;
        }
    }

    /// A string (RFC 8259 §7), decoded into a buffer that is wiped when
    /// dropped. The buffer is sized to the string as written, which its
    /// decoded form never passes (each escape decodes to fewer bytes than
    /// it takes), so it never grows.
    fn string(&mut self) -> Option<Zeroizing<String>> {
        self.eat(b'"')?;
        let bytes = self.text.as_bytes();
        // Where it ends, so the buffer is sized once.
        let start = self.i;
        let mut end = start;
        loop {
            match *bytes.get(end)? {
                b'"' => break,
                b'\\' => end += 2,
                // RFC 8259 §7: control characters must be escaped.
                0x00..=0x1f => return None,
                _ => end += 1,
            }
        }
        let mut out = Zeroizing::new(String::with_capacity(end - start));
        while self.i < end {
            // `"` and `\` are ASCII, so every cut is at a char boundary.
            let run = bytes[self.i..end]
                .iter()
                .position(|&b| b == b'\\')
                .map_or(end, |n| self.i + n);
            out.push_str(&self.text[self.i..run]);
            self.i = run;
            if self.i < end {
                self.i += 1;
                out.push(self.escape()?);
            }
        }
        self.i = end + 1;
        Some(out)
    }

    /// The character an escape stands for, read after its `\`.
    fn escape(&mut self) -> Option<char> {
        let b = self.peek()?;
        self.i += 1;
        Some(match b {
            b'"' => '"',
            b'\\' => '\\',
            b'/' => '/',
            b'b' => '\u{8}',
            b'f' => '\u{c}',
            b'n' => '\n',
            b'r' => '\r',
            b't' => '\t',
            b'u' => {
                let unit = self.hex4()?;
                match unit {
                    // A high surrogate needs a low one right after it.
                    0xd800..=0xdbff => {
                        self.eat(b'\\')?;
                        self.eat(b'u')?;
                        let low = self.hex4()?;
                        if !(0xdc00..=0xdfff).contains(&low) {
                            return None;
                        }
                        char::from_u32(0x10000 + ((unit - 0xd800) << 10) + (low - 0xdc00))?
                    }
                    // `char::from_u32` refuses a lone low surrogate.
                    _ => char::from_u32(unit)?,
                }
            }
            _ => return None,
        })
    }

    fn hex4(&mut self) -> Option<u32> {
        let hex = self.text.get(self.i..self.i + 4)?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        self.i += 4;
        u32::from_str_radix(hex, 16).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &Option<Zeroizing<String>>) -> Option<&str> {
        v.as_deref().map(String::as_str)
    }

    /// RFC 8259 §7: every escape is decoded, `\uXXXX` with surrogate pairs
    /// included (#2418 review: `\u002B` and `\u003d` in a token).
    #[test]
    fn every_escape_is_decoded() {
        let reply = TokenReply::parse(
            br#"{"access_token":"a\u002Bb\u003d\/\"\\\b\f\n\r\t\u00e9\ud83d\ude00z","token_type":"x"}"#,
        )
        .expect("json");
        assert_eq!(
            s(&reply.access_token),
            Some("a+b=/\"\\\u{8}\u{c}\n\r\t\u{e9}\u{1f600}z")
        );
        // Raw UTF-8 is kept as it is.
        let reply =
            TokenReply::parse("{\"error\":\"caf\u{e9} \u{1f600}\"}".as_bytes()).expect("json");
        assert_eq!(s(&reply.error), Some("caf\u{e9} \u{1f600}"));
    }

    /// The decoded string's buffer is the one sized to it as written: it
    /// never grew.
    #[test]
    fn a_decoded_string_never_outgrows_its_buffer() {
        for token in [
            r"plain",
            r"\u002B\u003d",
            r"\ud83d\ude00",
            r"\/\/\/",
            r#"\"\\"#,
            "",
        ] {
            let body = format!(r#"{{"access_token":"{token}"}}"#);
            let reply = TokenReply::parse(body.as_bytes()).expect(token);
            let decoded = reply.access_token.expect(token);
            assert_eq!(decoded.capacity(), token.len(), "{token}");
        }
    }

    /// `expires_in` counts only as a whole number from 0 to `u64::MAX`, as
    /// serde_json's `as_u64` read it before.
    #[test]
    fn expires_in_is_a_whole_number() {
        for (value, expected) in [
            ("3600", Some(3600)),
            ("0", Some(0)),
            ("18446744073709551615", Some(u64::MAX)),
            ("18446744073709551616", None),
            ("-1", None),
            ("3600.0", None),
            ("36e2", None),
            (r#""3600""#, None),
            ("null", None),
            ("[3600]", None),
        ] {
            let body = format!(r#"{{"expires_in":{value}}}"#);
            let reply = TokenReply::parse(body.as_bytes()).expect(value);
            assert_eq!(reply.expires_in, expected, "{value}");
        }
    }

    /// A member of another type counts as absent; a repeated key counts its
    /// last value; members of nested values are not the reply's.
    #[test]
    fn only_the_top_objects_string_members_count() {
        let reply = TokenReply::parse(
            br#"{"access_token":"a","access_token":{"access_token":"inner"},"refresh_token":"r1","refresh_token":"r2","nested":[{"token_type":"Bearer"}]}"#,
        )
        .expect("json");
        assert_eq!(s(&reply.access_token), None);
        assert_eq!(s(&reply.refresh_token), Some("r2"));
        assert_eq!(s(&reply.token_type), None);
        // Not an object: none of the members.
        let reply = TokenReply::parse(br#" ["access_token","a"] "#).expect("json");
        assert_eq!(s(&reply.access_token), None);
    }

    /// The parser takes what serde_json takes and refuses what it refuses,
    /// so no reply the app read before is now refused, nor the reverse.
    #[test]
    fn it_accepts_what_serde_json_accepts() {
        for body in [
            "{}",
            " {\t}\r\n",
            "[]",
            "null",
            "true",
            "false",
            "0",
            "-0.5e-3",
            "1E+2",
            r#""s""#,
            r#"{"a":[1,2,{"b":null}],"c":"d"}"#,
            r#"{"a" : "b" , "c" : [ ] }"#,
            r#"{"a":"\u0000"}"#,
            "",
            " ",
            "{",
            "}",
            r#"{"a"}"#,
            r#"{"a":}"#,
            r#"{"a":1,}"#,
            r#"{,"a":1}"#,
            r#"{"a":1 "b":2}"#,
            "[1,]",
            "[1 2]",
            r#"{a:1}"#,
            r#"{'a':1}"#,
            "01",
            "1.",
            ".5",
            "1e",
            "+1",
            "-",
            "--1",
            "tru",
            "nul",
            "True",
            "NaN",
            r#"{"a":1}x"#,
            r#"{"a":1}{"b":2}"#,
            "{\"a\":\"\x01\"}",
            "{\"a\":\"line\nbreak\"}",
            r#"{"a":"\q"}"#,
            r#"{"a":"\u12"}"#,
            r#"{"a":"\u12G4"}"#,
            r#"{"a":"\ud800"}"#,
            r#"{"a":"\ud800x"}"#,
            r#"{"a":"\ud800\u0041"}"#,
            r#"{"a":"\udc00"}"#,
            r#"{"a":"unterminated}"#,
            r#"{"a":"ends in a backslash\"#,
            "\u{feff}{}",
            "{}\u{0}",
            "{}\u{a0}",
        ] {
            assert_eq!(
                TokenReply::parse(body.as_bytes()).is_some(),
                serde_json::from_str::<serde_json::Value>(body).is_ok(),
                "{body:?}"
            );
        }
        // Bytes that aren't UTF-8 inside a string.
        let bytes = b"{\"a\":\"\xff\"}";
        assert!(TokenReply::parse(bytes).is_none());
        assert!(serde_json::from_slice::<serde_json::Value>(bytes).is_err());
    }

    /// Nesting is limited as in serde_json, so a reply can't run the stack
    /// out.
    #[test]
    fn deep_nesting_is_refused() {
        let nested = |n: usize| format!(r#"{{"a":{}{}}}"#, "[".repeat(n), "]".repeat(n));
        assert!(TokenReply::parse(nested(MAX_DEPTH - 1).as_bytes()).is_some());
        assert!(TokenReply::parse(nested(MAX_DEPTH).as_bytes()).is_none());
        assert!(TokenReply::parse(nested(60_000).as_bytes()).is_none());
        assert!(TokenReply::parse("[".repeat(60_000).as_bytes()).is_none());
    }
}
