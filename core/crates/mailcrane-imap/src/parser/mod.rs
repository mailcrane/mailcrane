//! IMAP response parser (RFC 9051 §7 and the formal syntax in §9).
//!
//! A small hand-written parser rather than `imap-codec`: we only need the
//! response shapes used for connecting, logging in and listing folders,
//! the fuzzing entry point needs a `(Response, usize)` signature over raw
//! bytes, and framing must enforce our own line and literal limits before
//! anything is buffered. Responses we do not understand yet are framed
//! correctly (literals included) and returned as [`Untagged::Other`].

use std::fmt;

mod fetch;
#[cfg(test)]
pub(crate) use fetch::MAX_FLAGS;
pub(crate) use fetch::{parse_uid_ranges, valid_modseq};
pub use fetch::{
    Envelope, EnvelopeAddress, FetchData, RawAttachmentName, TextLocation, TextPart,
    MAX_ATTACHMENT_KEY_BYTES, MAX_ATTACHMENT_NAMES, MAX_ATTACHMENT_NAME_BYTES,
    MAX_ATTACHMENT_NAME_PARAMS, MAX_ATTACHMENT_PARAMS,
};

/// Which revision of the header reading this is (#3222): the `ENVELOPE`,
/// `BODYSTRUCTURE` and header-field parsing whose failure leaves a message as
/// an unreadable placeholder row (#3214). Add one when a change lets it read
/// an answer it couldn't before: on the first sync after the update, every
/// placeholder is read again, once.
pub const HEADER_PARSER_REVISION: u32 = 1;

/// Size limits applied while reading responses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Longest response line, CRLF included. Default 64 KiB.
    pub max_line: usize,
    /// Largest literal, and the largest whole response is this plus
    /// `max_line`. Default 64 MiB.
    pub max_literal: usize,
    /// Most bytes one command may read before its tagged reply: every
    /// untagged response, continuation and the reply itself (#1286). The
    /// count cap of 100,000 responses stays as a second limit. Default
    /// 128 MiB, room for one whole maximum response and the lines around it.
    pub max_command_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_line: 64 * 1024,
            max_literal: 64 * 1024 * 1024,
            max_command_bytes: 128 * 1024 * 1024,
        }
    }
}

/// Most atoms kept from one `CAPABILITY` or `ENABLED` response, or one
/// `[CAPABILITY ...]` response code (#1497). Real servers send a few dozen;
/// each atom costs a `String` (about 20 times its 2 raw bytes), so a
/// response with more is refused as [`ParseError::TooLarge`]. A response
/// code with more is dropped instead (the status line keeps no code): the
/// tagged reply it rides on still says whether the command was done, and
/// without the code the caller asks with `CAPABILITY`, which is refused.
pub const MAX_CAPABILITIES: usize = 512;
/// Most attributes kept from one `LIST` response (#1497). Real servers send
/// a handful; a response with more is refused as [`ParseError::TooLarge`].
pub const MAX_LIST_ATTRIBUTES: usize = 4096;

/// Why bytes could not be parsed as a response.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    /// More bytes are needed to finish the response.
    #[error("incomplete response")]
    Incomplete,
    /// A line is longer than [`Limits::max_line`].
    #[error("response line too long")]
    LineTooLong,
    /// A literal or the whole response is over the limit, or the response
    /// holds more list items than [`MAX_CAPABILITIES`] or
    /// [`MAX_LIST_ATTRIBUTES`] allow (#1497).
    #[error("response too large")]
    TooLarge,
    /// The bytes are not a valid response; `offset` is where it went wrong.
    #[error("invalid response at byte {offset}")]
    Invalid {
        /// Byte offset of the problem.
        offset: usize,
    },
}

/// `OK`, `NO` or `BAD` (RFC 9051 §7.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Ok,
    No,
    Bad,
}

/// A status condition on an untagged response, which adds `PREAUTH` and
/// `BYE` (RFC 9051 §7.1.4 and §7.1.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Condition {
    Ok,
    No,
    Bad,
    PreAuth,
    Bye,
}

/// A response code in square brackets (RFC 9051 §7.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Code {
    /// `[CAPABILITY ...]`.
    Capability(Vec<String>),
    /// Any other code, with its argument text if present.
    Other { name: String, args: Option<String> },
}

/// Response code and human-readable text. The text is never logged.
#[derive(Clone, PartialEq, Eq)]
pub struct RespText {
    pub code: Option<Code>,
    pub text: String,
}

impl fmt::Debug for RespText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Server text can echo credentials; keep it out of Debug output.
        f.debug_struct("RespText")
            .field("code", &self.code)
            .field("text", &format_args!("<{} bytes>", self.text.len()))
            .finish()
    }
}

/// One `LIST` response (RFC 9051 §7.3.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItem {
    /// Attributes such as `\HasChildren` or `\Sent`, as sent.
    pub attributes: Vec<String>,
    /// Hierarchy delimiter, or `None` for `NIL`.
    pub delimiter: Option<char>,
    /// Mailbox name exactly as sent (modified UTF-7 or UTF-8).
    pub name: Vec<u8>,
}

/// Untagged response data (RFC 9051 §7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Untagged {
    Condition {
        condition: Condition,
        text: RespText,
    },
    Capability(Vec<String>),
    Enabled(Vec<String>),
    List(ListItem),
    /// `* n FETCH (...)` (RFC 9051 §7.5.2).
    Fetch(Box<FetchData>),
    /// A `FETCH` response that could not be read. `uid` is set when it
    /// could still be found. The rest of the command's responses are fine.
    FetchMalformed {
        uid: Option<u32>,
    },
    /// `* n EXISTS` (RFC 9051 §7.4.1).
    Exists(u32),
    /// `* n EXPUNGE` (RFC 9051 §7.5.1): the message with sequence number
    /// `n` is gone. Never zero.
    Expunge(u32),
    /// `* SEARCH ...` (RFC 9051 §7.3.2): UIDs or sequence numbers.
    Search(Vec<u32>),
    /// `* ESEARCH [(TAG "<tag>")] [UID] [ALL <set>] ..` (RFC 9051 §7.3.4,
    /// RFC 4731 §3.1): how an IMAP4rev2 server answers `SEARCH` (#1753).
    /// `all` holds the `ALL` set as inclusive ranges `(low, high)` with
    /// `low <= high`, empty when the server sent none (nothing matched).
    /// `MIN`, `MAX`, `COUNT`, `MODSEQ` and, after `ALL`, extension data
    /// are read past. One that can't be read is [`Untagged::Other`], and so
    /// is one that counts matches (`MIN`, `MAX`, a `COUNT` above 0) or
    /// carries extension data without an `ALL`: its UIDs are unknown.
    Esearch {
        /// The tag of the command this answers, from `(TAG ..)`.
        tag: Option<String>,
        /// Whether the numbers are UIDs (`UID`), not sequence numbers.
        uid: bool,
        all: Vec<(u32, u32)>,
    },
    /// `* VANISHED [(EARLIER)] <uids>` (RFC 7162 §3.2.10): UIDs that were
    /// expunged, as inclusive ranges `(low, high)` with `low <= high`. Kept
    /// as ranges so a hostile `1:4294967295` costs nothing. A line that
    /// can't be read is [`Untagged::Other`] named `VANISHED` (#3193): some
    /// UIDs vanished, but which is unknown.
    Vanished {
        /// `(EARLIER)`: an answer to QRESYNC rather than a new expunge.
        earlier: bool,
        uids: Vec<(u32, u32)>,
    },
    /// `* NAMESPACE` (RFC 2342 §5): the first personal namespace, if the
    /// server has one: its prefix (raw, such as `INBOX.`) and delimiter.
    /// Other users' and shared namespaces aren't kept.
    Namespace {
        personal: Option<(Vec<u8>, Option<char>)>,
    },
    /// Something this parser does not interpret yet, named by its keyword.
    Other {
        name: String,
    },
}

/// One complete server response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Response {
    /// `+ ...` (RFC 9051 §7.5).
    Continuation { text: String },
    /// `* ...`.
    Untagged(Untagged),
    /// `<tag> OK|NO|BAD ...`, completing a command.
    Tagged {
        tag: String,
        status: StatusKind,
        text: RespText,
    },
}

/// Parses one response from the start of `input` using the default
/// [`Limits`]. Returns the response and the number of bytes it used.
///
/// This is the fuzzing entry point: it must never panic, whatever the bytes.
pub fn parse_response(input: &[u8]) -> Result<(Response, usize), ParseError> {
    parse_response_with(input, &Limits::default())
}

/// [`parse_response`] with explicit limits.
pub fn parse_response_with(input: &[u8], limits: &Limits) -> Result<(Response, usize), ParseError> {
    let end = frame_end(input, limits)?.ok_or(ParseError::Incomplete)?;
    let frame = input.get(..end).ok_or(ParseError::Incomplete)?;
    let mut c = Cursor { buf: frame, pos: 0 };
    let response = c.response()?;
    Ok((response, end))
}

/// Finds where the first complete response ends: after the CRLF of its
/// last line, following any `{n}` literals. `Ok(None)` means more bytes
/// are needed. Limits are checked on what has arrived so far, so a hostile
/// server cannot make us buffer more than the limits allow.
pub(crate) fn frame_end(buf: &[u8], limits: &Limits) -> Result<Option<usize>, ParseError> {
    frame_resume(buf, limits, &mut FrameScan::default())
}

/// How far [`frame_resume`] got in the response being read, so the next call
/// carries on from there instead of starting over (issue #309). Without it,
/// every read of a large literal rescanned the response from its first byte.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct FrameScan {
    /// Where the line being looked at starts: after the previous line or
    /// literal of the same response.
    line_start: usize,
    /// How many bytes from `line_start` are known to hold no LF.
    searched: usize,
    /// The buffer length needed before scanning again: the end of a literal
    /// still arriving, or one more byte for an unfinished line.
    need: usize,
    /// Bytes searched in total, for tests of the scanning cost.
    #[cfg(test)]
    pub(crate) inspected: usize,
}

impl FrameScan {
    /// The buffer length the response being framed needs at least, or 0
    /// before anything of it is scanned.
    pub(crate) fn need(&self) -> usize {
        self.need
    }
}

/// [`frame_end`], carrying on from `scan`, which must come from earlier
/// calls on the same buffer with only bytes appended since. When a frame
/// is complete, `scan` is reset for the next response, which starts at the
/// beginning of the buffer once the caller has removed this one.
pub(crate) fn frame_resume(
    buf: &[u8],
    limits: &Limits,
    scan: &mut FrameScan,
) -> Result<Option<usize>, ParseError> {
    let max_frame = limits.max_literal.saturating_add(limits.max_line);
    if buf.len() < scan.need {
        return Ok(None);
    }
    loop {
        let pos = scan.line_start;
        let from = pos.saturating_add(scan.searched);
        let unsearched = buf.get(from..).unwrap_or_default();
        let Some(found) = unsearched.iter().position(|&b| b == b'\n') else {
            #[cfg(test)]
            {
                scan.inspected = scan.inspected.saturating_add(unsearched.len());
            }
            scan.searched = buf.len().saturating_sub(pos);
            if scan.searched >= limits.max_line {
                return Err(ParseError::LineTooLong);
            }
            if buf.len() > max_frame {
                return Err(ParseError::TooLarge);
            }
            scan.need = buf.len().saturating_add(1);
            return Ok(None);
        };
        #[cfg(test)]
        {
            scan.inspected = scan.inspected.saturating_add(found.saturating_add(1));
        }
        let lf = scan.searched.saturating_add(found);
        if lf >= limits.max_line {
            return Err(ParseError::LineTooLong);
        }
        let line = buf.get(pos..pos.saturating_add(lf)).unwrap_or_default();
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let after_line = pos.saturating_add(lf).saturating_add(1);
        // Braces at the end of a status or continuation line are text, not a
        // literal: only the first line of a response is classified, since
        // later lines follow a literal inside data.
        let suffix = if pos == 0 && ends_at_line(line) {
            None
        } else {
            literal_suffix(line)
        };
        match suffix {
            Some(Some(n)) => {
                if n > limits.max_literal {
                    return Err(ParseError::TooLarge);
                }
                let end = after_line.checked_add(n).ok_or(ParseError::TooLarge)?;
                if end > max_frame {
                    return Err(ParseError::TooLarge);
                }
                // The next line starts after the literal; nothing in the
                // literal itself is ever searched.
                scan.line_start = end;
                scan.searched = 0;
                if end > buf.len() {
                    scan.need = end;
                    return Ok(None);
                }
            }
            // A literal size too big to even represent.
            Some(None) => return Err(ParseError::TooLarge),
            None => {
                if after_line > max_frame {
                    return Err(ParseError::TooLarge);
                }
                *scan = FrameScan {
                    #[cfg(test)]
                    inspected: scan.inspected,
                    ..FrameScan::default()
                };
                return Ok(Some(after_line));
            }
        }
    }
}

/// Whether the first line of a response is one whose text may not hold a
/// literal: a continuation request, a tagged response, or an untagged
/// `OK`, `NO`, `BAD`, `BYE` or `PREAUTH`. Their text is `resp-text`
/// (RFC 9051 §7.1, and `continue-req`, `resp-cond-state`, `resp-cond-bye`
/// and `resp-text` in §9), where braces are plain text. Only `* <data>`
/// responses (FETCH, LIST, STATUS, NAMESPACE and the rest) may announce a
/// literal on their first line. A keyword not followed by a space or the
/// line end (`* OK{2}`) is read as data.
pub(crate) fn ends_at_line(line: &[u8]) -> bool {
    if line.first() == Some(&b'+') {
        return true;
    }
    let Some(rest) = line.strip_prefix(b"* ") else {
        // Tagged: the first token isn't `*`.
        return line.first() != Some(&b'*') || line.get(1).is_some_and(|&b| b != b' ');
    };
    let word_end = rest.iter().position(|&b| b == b' ').unwrap_or(rest.len());
    let word = rest.get(..word_end).unwrap_or_default();
    [&b"OK"[..], b"NO", b"BAD", b"BYE", b"PREAUTH"]
        .iter()
        .any(|k| word.eq_ignore_ascii_case(k))
}

/// If `line` ends with `{n}` or `{n+}` (RFC 9051 §4.3 and RFC 7888),
/// returns `Some(Some(n))`, or `Some(None)` if `n` overflows.
pub(crate) fn literal_suffix(line: &[u8]) -> Option<Option<usize>> {
    let inner = line.strip_suffix(b"}")?;
    let open = inner.iter().rposition(|&b| b == b'{')?;
    let digits = inner.get(open + 1..)?;
    let digits = digits.strip_suffix(b"+").unwrap_or(digits);
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut n: usize = 0;
    for &d in digits {
        let Some(next) = n
            .checked_mul(10)
            .and_then(|n| n.checked_add(usize::from(d - b'0')))
        else {
            return Some(None);
        };
        n = next;
    }
    Some(Some(n))
}

/// `ATOM-CHAR`: any CHAR except atom-specials (RFC 9051 §9).
pub(crate) fn is_atom_char(b: u8) -> bool {
    (0x21..=0x7e).contains(&b) && !b"(){ %*\"\\]".contains(&b)
}

/// `ASTRING-CHAR`: `ATOM-CHAR` or `]`.
fn is_astring_char(b: u8) -> bool {
    is_atom_char(b) || b == b']'
}

/// A tag is `ASTRING-CHAR` except `+`.
fn is_tag_char(b: u8) -> bool {
    is_astring_char(b) && b != b'+'
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl Cursor<'_> {
    fn err(&self) -> ParseError {
        ParseError::Invalid { offset: self.pos }
    }

    fn peek(&self) -> Option<u8> {
        self.buf.get(self.pos).copied()
    }

    fn bump(&mut self) {
        self.pos = self.pos.saturating_add(1);
    }

    fn eat(&mut self, b: u8) -> bool {
        if self.peek() == Some(b) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, b: u8) -> Result<(), ParseError> {
        if self.eat(b) {
            Ok(())
        } else {
            Err(self.err())
        }
    }

    fn take_while(&mut self, pred: impl Fn(u8) -> bool) -> &[u8] {
        let start = self.pos;
        while self.peek().is_some_and(&pred) {
            self.bump();
        }
        self.buf.get(start..self.pos).unwrap_or_default()
    }

    fn at_eol(&self) -> bool {
        matches!(self.peek(), Some(b'\r' | b'\n'))
    }

    fn crlf(&mut self) -> Result<(), ParseError> {
        // Be lenient about a bare LF; framing already found the line end.
        self.eat(b'\r');
        self.expect(b'\n')
    }

    fn atom(&mut self) -> Result<String, ParseError> {
        let bytes = self.take_while(is_atom_char);
        if bytes.is_empty() {
            return Err(self.err());
        }
        Ok(String::from_utf8_lossy(bytes).into_owned())
    }

    /// Text up to the end of the line.
    fn text(&mut self) -> String {
        let bytes = self.take_while(|b| b != b'\r' && b != b'\n');
        String::from_utf8_lossy(bytes).into_owned()
    }

    fn response(&mut self) -> Result<Response, ParseError> {
        let response = match self.peek() {
            Some(b'+') => {
                self.bump();
                self.eat(b' ');
                let text = self.text();
                self.crlf()?;
                Response::Continuation { text }
            }
            Some(b'*') => {
                self.bump();
                self.expect(b' ')?;
                Response::Untagged(self.untagged()?)
            }
            _ => {
                let tag = self.take_while(is_tag_char);
                if tag.is_empty() {
                    return Err(self.err());
                }
                let tag = String::from_utf8_lossy(tag).into_owned();
                self.expect(b' ')?;
                let status = match self.atom()?.to_ascii_uppercase().as_str() {
                    "OK" => StatusKind::Ok,
                    "NO" => StatusKind::No,
                    "BAD" => StatusKind::Bad,
                    _ => return Err(self.err()),
                };
                let text = self.resp_text()?;
                self.crlf()?;
                Response::Tagged { tag, status, text }
            }
        };
        if self.pos != self.buf.len() {
            return Err(self.err());
        }
        Ok(response)
    }

    fn untagged(&mut self) -> Result<Untagged, ParseError> {
        if self.peek().is_some_and(|b| b.is_ascii_digit()) {
            // "* 3 EXISTS", "* 1 FETCH (...)" and the like.
            // RFC 9051 §9: `number` is a 32-bit unsigned value. One that
            // doesn't fit is unreadable, never 0 (#1496): `* 4294967296
            // EXISTS` must not read as an empty folder.
            let digits = self.take_while(|b| b.is_ascii_digit());
            let seq = std::str::from_utf8(digits)
                .ok()
                .and_then(|d| d.parse::<u32>().ok());
            self.expect(b' ')?;
            let name = self.atom()?.to_ascii_uppercase();
            if name == "FETCH" {
                return self.fetch_response(seq);
            }
            // RFC 9051 §7.4.1: EXISTS may be 0 (an empty folder).
            if let Some(n) = seq.filter(|_| name == "EXISTS") {
                self.skip_to_end();
                return Ok(Untagged::Exists(n));
            }
            // RFC 9051 §7.5.1: the number is an nz-number; a zero (or one
            // too large to read) is kept as an unknown response.
            if let Some(n) = seq.filter(|n| *n > 0 && name == "EXPUNGE") {
                self.skip_to_end();
                return Ok(Untagged::Expunge(n));
            }
            self.skip_to_end();
            return Ok(Untagged::Other { name });
        }
        let name = self.atom()?;
        let upper = name.to_ascii_uppercase();
        let condition = match upper.as_str() {
            "OK" => Some(Condition::Ok),
            "NO" => Some(Condition::No),
            "BAD" => Some(Condition::Bad),
            "PREAUTH" => Some(Condition::PreAuth),
            "BYE" => Some(Condition::Bye),
            _ => None,
        };
        if let Some(condition) = condition {
            let text = self.resp_text()?;
            self.crlf()?;
            return Ok(Untagged::Condition { condition, text });
        }
        match upper.as_str() {
            // RFC 9051 §7.2.2
            "CAPABILITY" => {
                let (caps, skipped) = self.atom_list(MAX_CAPABILITIES)?;
                self.crlf()?;
                // A list that kept nothing because every token was skipped is
                // no list, as in the `[CAPABILITY]` code: an empty one would be
                // taken as the server's whole set, and without it the session
                // asks with `CAPABILITY` (#3200 review).
                if skipped && caps.is_empty() {
                    return Ok(Untagged::Other { name: upper });
                }
                Ok(Untagged::Capability(caps))
            }
            // RFC 5161 §3.2
            "ENABLED" => {
                // All skipped reads as "not enabled" (RFC 5161 §3.2).
                let (caps, _) = self.atom_list(MAX_CAPABILITIES)?;
                self.crlf()?;
                Ok(Untagged::Enabled(caps))
            }
            // RFC 9051 §7.3.2
            "SEARCH" => Ok(self.search_response()),
            // RFC 9051 §7.3.4
            "ESEARCH" => Ok(self.esearch_response()),
            // RFC 7162 §3.2.10
            "VANISHED" => Ok(self.vanished_response()),
            // RFC 2342 §5
            "NAMESPACE" => self.namespace_response(),
            // RFC 9051 §7.3.1
            "LIST" => {
                self.expect(b' ')?;
                let item = self.mailbox_list()?;
                Ok(Untagged::List(item))
            }
            _ => {
                self.skip_to_end();
                Ok(Untagged::Other { name: upper })
            }
        }
    }

    /// Zero or more space-separated atoms up to the end of the line, at most
    /// `cap` of them ([`ParseError::TooLarge`] past it, #1497). Tolerates a
    /// trailing space. A token that isn't an atom is skipped and doesn't
    /// count toward `cap` (#3200): a client ignores what it doesn't
    /// understand (RFC 9051 §7.1), and one such token must not drop the
    /// connection. Skipping can only remove a capability, never add one.
    /// The flag says whether a token was skipped.
    fn atom_list(&mut self, cap: usize) -> Result<(Vec<String>, bool), ParseError> {
        let mut out = Vec::new();
        let mut skipped = false;
        while self.eat(b' ') {
            let before = self.pos;
            let Some(token) = self.capability_token(false) else {
                skipped |= self.pos > before;
                continue;
            };
            if out.len() >= cap {
                return Err(ParseError::TooLarge);
            }
            out.push(String::from_utf8_lossy(token).into_owned());
        }
        if !self.at_eol() {
            return Err(self.err());
        }
        Ok((out, skipped))
    }

    /// One token of a capability list (#3200): the bytes up to the next SP
    /// or the line end, or, inside a response code (`in_code`), up to `]`,
    /// which always ends the code (RFC 9051 §9). Returns the token if it is
    /// a non-empty atom; otherwise it is skipped and `None` returned. Byte
    /// based and allocation free, so a line of bad tokens is read in one
    /// pass. A bare CR is part of a token: only CRLF or LF ends the line.
    fn capability_token(&mut self, in_code: bool) -> Option<&[u8]> {
        let start = self.pos;
        while let Some(b) = self.peek() {
            let line_end = match b {
                b'\n' => true,
                b'\r' => matches!(self.buf.get(self.pos.saturating_add(1)), Some(b'\n') | None),
                _ => false,
            };
            if b == b' ' || line_end || (in_code && b == b']') {
                break;
            }
            self.bump();
        }
        let token = self.buf.get(start..self.pos).unwrap_or_default();
        (!token.is_empty() && token.iter().all(|&b| is_atom_char(b))).then_some(token)
    }

    /// The frame is already complete, so the rest of it (literals and all)
    /// belongs to this response.
    fn skip_to_end(&mut self) {
        self.pos = self.buf.len();
    }

    /// `resp-text = ["[" resp-text-code "]" SP] text` (RFC 9051 §9).
    /// Lenient: the SP and the text may both be missing.
    fn resp_text(&mut self) -> Result<RespText, ParseError> {
        if self.at_eol() {
            return Ok(RespText {
                code: None,
                text: String::new(),
            });
        }
        self.expect(b' ')?;
        let mut code = None;
        if self.eat(b'[') {
            let name = self.atom()?;
            if name.eq_ignore_ascii_case("CAPABILITY") {
                let mut caps = Vec::new();
                let mut over = false;
                let mut skipped = false;
                // A token that isn't an atom is skipped, up to the next SP
                // or `]`, and doesn't count toward the cap (#3200).
                while self.eat(b' ') {
                    let before = self.pos;
                    let Some(token) = self.capability_token(true) else {
                        skipped |= self.pos > before;
                        continue;
                    };
                    if over {
                        continue;
                    }
                    if caps.len() >= MAX_CAPABILITIES {
                        // Read past the rest, keeping none (#1497).
                        over = true;
                        caps = Vec::new();
                        continue;
                    }
                    caps.push(String::from_utf8_lossy(token).into_owned());
                }
                // A code that kept nothing because every token was skipped
                // is dropped, like one over the cap: an empty list would be
                // taken as the server's whole set, and without the code the
                // session asks with `CAPABILITY` (#3200 self-review).
                let unreadable = skipped && caps.is_empty();
                code = (!over && !unreadable).then_some(Code::Capability(caps));
            } else {
                let args = if self.eat(b' ') {
                    let bytes = self.take_while(|b| b != b']' && b != b'\r' && b != b'\n');
                    Some(String::from_utf8_lossy(bytes).into_owned())
                } else {
                    None
                };
                code = Some(Code::Other { name, args });
            }
            self.expect(b']')?;
            self.eat(b' ');
        }
        let text = self.text();
        Ok(RespText { code, text })
    }

    /// `mailbox-list` (RFC 9051 §9), then the line end. Extended data
    /// after the name (RFC 5258) is skipped.
    /// `namespace-response` (RFC 2342 §5), reading only the first personal
    /// namespace description; the rest of the line is skipped.
    fn namespace_response(&mut self) -> Result<Untagged, ParseError> {
        self.expect(b' ')?;
        if !self.eat(b'(') {
            let nil = self.atom()?;
            if !nil.eq_ignore_ascii_case("NIL") {
                return Err(self.err());
            }
            self.skip_to_end();
            return Ok(Untagged::Namespace { personal: None });
        }
        self.expect(b'(')?;
        let prefix = match self.peek() {
            Some(b'{') => self.literal()?,
            _ => self.quoted()?,
        };
        self.expect(b' ')?;
        let delimiter = self.quoted_char_or_nil()?;
        self.skip_to_end();
        Ok(Untagged::Namespace {
            personal: Some((prefix, delimiter)),
        })
    }

    /// `DQUOTE QUOTED-CHAR DQUOTE / nil`, as for a hierarchy delimiter.
    fn quoted_char_or_nil(&mut self) -> Result<Option<char>, ParseError> {
        if self.eat(b'"') {
            let c = match self.peek() {
                Some(b'\\') => {
                    self.bump();
                    match self.peek() {
                        Some(q @ (b'\\' | b'"')) => q,
                        _ => return Err(self.err()),
                    }
                }
                // A NUL is no delimiter (RFC 9051 §9 `QUOTED-CHAR`): read
                // as NIL, a flat namespace, rather than fail the line (#2465).
                Some(0) => {
                    self.bump();
                    self.expect(b'"')?;
                    return Ok(None);
                }
                Some(b) if (0x20..=0x7e).contains(&b) && b != b'"' => b,
                _ => return Err(self.err()),
            };
            self.bump();
            self.expect(b'"')?;
            Ok(Some(char::from(c)))
        } else {
            let nil = self.atom()?;
            if !nil.eq_ignore_ascii_case("NIL") {
                return Err(self.err());
            }
            Ok(None)
        }
    }

    fn mailbox_list(&mut self) -> Result<ListItem, ParseError> {
        self.expect(b'(')?;
        let mut attributes = Vec::new();
        loop {
            if self.eat(b')') {
                break;
            }
            if !attributes.is_empty() {
                self.expect(b' ')?;
            }
            if attributes.len() >= MAX_LIST_ATTRIBUTES {
                return Err(ParseError::TooLarge);
            }
            let backslash = self.eat(b'\\');
            let atom = self.atom()?;
            attributes.push(if backslash { format!("\\{atom}") } else { atom });
        }
        self.expect(b' ')?;
        let delimiter = self.quoted_char_or_nil()?;
        self.expect(b' ')?;
        // As sent, a NUL too: a name with one is no folder, and dropping
        // the byte could turn `"IN\0BOX"` into the real `INBOX` (#2476
        // review). `list_folders` skips it, as a name that isn't UTF-8.
        let name = match self.peek() {
            Some(b'"') => self.quoted_raw()?,
            _ => self.astring()?,
        };
        if self.eat(b' ') {
            // mbox-list-extended (RFC 5258 §6), not needed yet.
            self.skip_to_end();
            return Ok(ListItem {
                attributes,
                delimiter,
                name,
            });
        }
        self.crlf()?;
        Ok(ListItem {
            attributes,
            delimiter,
            name,
        })
    }

    /// `astring = 1*ASTRING-CHAR / string` (RFC 9051 §9).
    fn astring(&mut self) -> Result<Vec<u8>, ParseError> {
        match self.peek() {
            Some(b'"') => self.quoted(),
            Some(b'{') => self.literal(),
            _ => {
                let bytes = self.take_while(is_astring_char);
                if bytes.is_empty() {
                    return Err(self.err());
                }
                Ok(bytes.to_vec())
            }
        }
    }

    /// `quoted` as text (NAMESPACE prefixes, envelope fields):
    /// [`Self::quoted_raw`] without its NUL bytes. RFC 9051 §9 leaves NUL
    /// out of `QUOTED-CHAR`; a server that sends one anyway loses that
    /// byte, not the reply (#2465), so a quoted prefix or subject carries
    /// no NUL into the core. A literal (`{n}`) is read as sent, and a LIST
    /// name is read raw so the entry can be skipped (#2476 review).
    pub(super) fn quoted(&mut self) -> Result<Vec<u8>, ParseError> {
        let mut out = self.quoted_raw()?;
        out.retain(|&b| b != 0);
        Ok(out)
    }

    /// `quoted` with `\\` and `\"` escapes, no CR or LF, every other byte
    /// kept: for message data (a quoted `BODY[]`), whose bytes are the
    /// message's own.
    pub(super) fn quoted_raw(&mut self) -> Result<Vec<u8>, ParseError> {
        self.expect(b'"')?;
        let mut out = Vec::new();
        loop {
            match self.peek() {
                Some(b'"') => {
                    self.bump();
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.bump();
                    match self.peek() {
                        Some(q @ (b'\\' | b'"')) => {
                            out.push(q);
                            self.bump();
                        }
                        _ => return Err(self.err()),
                    }
                }
                Some(b'\r' | b'\n') | None => return Err(self.err()),
                Some(b) => {
                    out.push(b);
                    self.bump();
                }
            }
        }
    }

    /// `literal = "{" number ["+"] "}" CRLF *CHAR8` (RFC 9051 §4.3).
    ///
    /// A size too big for `usize` is [`ParseError::TooLarge`] only once the
    /// `}` and CRLF show it really is a literal. Before that, the line is
    /// just malformed ([`ParseError::Invalid`]), so a FETCH with an
    /// overflowing `{…}` in the middle of a line skips that one message,
    /// like any other broken literal there, and the batch goes on (#2991).
    fn literal(&mut self) -> Result<Vec<u8>, ParseError> {
        self.expect(b'{')?;
        let digits = self.take_while(|b| b.is_ascii_digit());
        if digits.is_empty() {
            return Err(self.err());
        }
        let n = digits.iter().try_fold(0usize, |n, &d| {
            n.checked_mul(10)?.checked_add(usize::from(d - b'0'))
        });
        self.eat(b'+');
        self.expect(b'}')?;
        self.crlf()?;
        let n = n.ok_or(ParseError::TooLarge)?;
        let end = self.pos.checked_add(n).ok_or(ParseError::TooLarge)?;
        let bytes = self.buf.get(self.pos..end).ok_or(ParseError::Incomplete)?;
        self.pos = end;
        Ok(bytes.to_vec())
    }
}

#[cfg(test)]
mod tests;
