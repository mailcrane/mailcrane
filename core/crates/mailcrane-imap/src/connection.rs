//! The byte stream under a session: reading whole responses within the
//! size limits, and writing commands.

use crate::error::ImapError;
use crate::parser::{
    ends_at_line, frame_resume, literal_suffix, parse_response_with, FrameScan, Limits, ParseError,
    Response, Untagged,
};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

/// How many lines [`Connection::skip_to_tagged`] reads between yields to
/// the runtime, so a command timeout around it can fire (#1395).
pub(crate) const SKIP_YIELD_LINES: usize = 4096;

/// How many times `max_command_bytes` the short lines of one read-past may
/// add up to (#1917): 2 GiB with the default limit, so a reply of small lines
/// far over the budget is still read past in step, and an endless run of them
/// still ends well before the command timeout.
pub(crate) const SHORT_LINES_FACTOR: usize = 16;

pub(crate) trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// Runs `fut`, failing with [`ImapError::Timeout`] after `limit`.
pub(crate) async fn within<T>(
    limit: Duration,
    fut: impl Future<Output = T>,
) -> Result<T, ImapError> {
    tokio::time::timeout(limit, fut)
        .await
        .map_err(|_| ImapError::Timeout)
}

/// Opens the TCP connection within `limit`.
pub(crate) async fn connect_tcp(
    host: &str,
    port: u16,
    limit: Duration,
) -> Result<TcpStream, ImapError> {
    within(limit, TcpStream::connect((host, port)))
        .await?
        .map_err(|_| ImapError::CannotConnect)
}

pub(crate) struct Connection {
    io: Box<dyn Io>,
    buf: Vec<u8>,
    limits: Limits,
    /// How far the response being read has been scanned (issue #309).
    scan: FrameScan,
    /// Set by an error that leaves the connection in an unknown state, and
    /// never cleared (#614): see [`Connection::note`].
    poisoned: bool,
    /// The limits for the command being run: `limits`, with a smaller
    /// `max_literal` when the command asked for one (#1286).
    active: Limits,
    /// Bytes the command being run may still read (#1286); `None` outside
    /// a command, as while idling.
    budget: Option<usize>,
    /// A smaller literal limit for the next command only (#1286).
    next_literal_cap: Option<usize>,
    /// Where each read lands before it is appended to `buf`.
    chunk: Box<[u8; 8192]>,
    /// Bytes read from the server so far (#2340): a caller can tell a
    /// server that is slow but still sending from one that went silent.
    received: Arc<AtomicU64>,
    /// Whose FETCH lines over the line cap the last
    /// [`Connection::skip_to_tagged`] read past (#1916): the UID at the
    /// start of each, or `None` where it isn't known. Holds at most
    /// [`LONG_LINES_KEPT`]; past that, one `None` stands for the rest.
    long_lines: Vec<Option<u32>>,
    /// The selected folder's message count as the last response parsed
    /// left it (#2341 review): set by `EXISTS`, lowered by `EXPUNGE`,
    /// unknown after a `VANISHED` and after the session leaves the folder.
    /// An `EXISTS` that only repeats it is no news, so losing it with an
    /// answer over a limit costs nothing.
    pub(crate) known_exists: Option<u32>,
    /// Bytes [`Connection::skip_to_tagged`] moved to the front of `buf`,
    /// for the test that keeps the skip linear (#1395 review).
    #[cfg(test)]
    pub(crate) skip_moved: usize,
}

/// Whether `error` leaves a connection in an unknown state (#614): it
/// closed, a command was abandoned on a timeout (its reply can still
/// arrive), or the server sent bytes that couldn't be read (they stay in the
/// buffer). Nothing more should be sent on it.
pub(crate) fn breaks(error: &ImapError) -> bool {
    matches!(
        error,
        ImapError::ConnectionClosed
            | ImapError::ServerBye
            | ImapError::Timeout
            | ImapError::Protocol
            | ImapError::LineTooLong
            | ImapError::ResponseTooLarge
    )
}

impl Connection {
    pub(crate) fn new(io: Box<dyn Io>, limits: Limits) -> Self {
        Self {
            io,
            buf: Vec::new(),
            limits,
            scan: FrameScan::default(),
            poisoned: false,
            active: limits,
            budget: None,
            next_literal_cap: None,
            chunk: Box::new([0u8; 8192]),
            received: Arc::new(AtomicU64::new(0)),
            long_lines: Vec::new(),
            known_exists: None,
            #[cfg(test)]
            skip_moved: 0,
        }
    }

    /// Caps literals at `cap` bytes for the next command only (#1286): one
    /// that asked for data of a known size, so a larger answer fails at the
    /// framer before it is buffered.
    pub(crate) fn cap_next_literals(&mut self, cap: usize) {
        self.next_literal_cap = Some(cap);
    }

    /// Starts counting a command's bytes against
    /// [`Limits::max_command_bytes`], with the literal cap set for it, if
    /// any. Whatever an earlier command left set is replaced.
    pub(crate) fn begin_command(&mut self) {
        self.active = self.limits;
        if let Some(cap) = self.next_literal_cap.take() {
            self.active.max_literal = self.active.max_literal.min(cap);
        }
        // Room for one whole response at the session's own literal limit,
        // however that was raised, and a line either side (#1286 review).
        let one_response = self
            .limits
            .max_literal
            .saturating_add(self.limits.max_line.saturating_mul(2));
        self.budget = Some(self.limits.max_command_bytes.max(one_response));
    }

    /// Ends what [`Connection::begin_command`] started: the session's own
    /// limits apply again, with no budget.
    pub(crate) fn end_command(&mut self) {
        self.active = self.limits;
        self.budget = None;
        self.next_literal_cap = None;
    }

    /// Marks the connection unusable if `result` failed in a way that leaves
    /// it in an unknown state ([`breaks`]). Reads and writes note their own
    /// errors; callers note the timeouts they wrap them in (#614).
    pub(crate) fn note<T>(&mut self, result: &Result<T, ImapError>) {
        if let Err(error) = result {
            if breaks(error) {
                self.poisoned = true;
            }
        }
    }

    /// Marks the connection unusable whatever the last result was: for an
    /// answer that was read past, so the connection is in step, to a command
    /// that may have changed the session's state on the server while the
    /// client kept nothing of its reply (#1512).
    pub(crate) fn poison(&mut self) {
        self.poisoned = true;
    }

    /// [`Connection::note`] for a command wrapped in [`within`]: its timeout
    /// (#614). The command's own error, such as a reply with the wrong tag,
    /// was noted by the exchange that ran it, which knows whether an answer
    /// over a limit was read past (#1285 review).
    pub(crate) fn note_within<T>(&mut self, result: &Result<Result<T, ImapError>, ImapError>) {
        if result.is_err() {
            self.note(result);
        }
    }

    /// What the command being run may still read.
    #[cfg(test)]
    pub(crate) fn budget_left(&self) -> Option<usize> {
        self.budget
    }

    /// Whether an earlier error left the connection unusable (#614).
    /// The count of bytes read from the server so far (#2340), shared.
    pub(crate) fn received(&self) -> Arc<AtomicU64> {
        self.received.clone()
    }

    pub(crate) fn is_poisoned(&self) -> bool {
        self.poisoned
    }

    /// Whether bytes have arrived that nothing has read yet.
    pub(crate) fn has_buffered(&self) -> bool {
        !self.buf.is_empty()
    }

    pub(crate) fn into_io(self) -> Box<dyn Io> {
        self.io
    }

    /// Reads one complete response. Callers wrap this in a timeout, and
    /// note it (#614).
    pub(crate) async fn read_response(&mut self) -> Result<Response, ImapError> {
        let result = self.read_response_inner().await;
        self.note(&result);
        result
    }

    /// [`Connection::read_response`] without noting the result: for an
    /// exchange, which notes its own errors once it knows whether an answer
    /// over a limit could be read past ([`Connection::skip_to_tagged`]).
    pub(crate) async fn read_response_unnoted(&mut self) -> Result<Response, ImapError> {
        self.read_response_inner().await
    }

    async fn read_response_inner(&mut self) -> Result<Response, ImapError> {
        loop {
            if self.flags_line_over_cap() {
                self.cut_flags_line().await?;
            }
            let framed =
                frame_resume(&self.buf, &self.active, &mut self.scan).map_err(map_parse)?;
            if let Some(end) = framed {
                self.spend(end)?;
                let (response, used) =
                    parse_response_with(self.buf.get(..end).unwrap_or_default(), &self.active)
                        .map_err(map_parse)?;
                self.buf.drain(..used.min(self.buf.len()));
                if let Response::Untagged(u) = &response {
                    self.follow_count(u);
                }
                return Ok(response);
            }
            // Fails as soon as the response is known to need more than the
            // command has left, before the rest of it is read.
            if let Some(left) = self.budget {
                if self.scan.need() > left {
                    return Err(ImapError::ResponseTooLarge);
                }
            }
            self.fill().await?;
        }
    }

    /// Whether the response at the front of the buffer starts with a
    /// `* FLAGS` or `* OK [PERMANENTFLAGS` line that has reached the line
    /// cap without its LF (#1795), so the framer would refuse it.
    fn flags_line_over_cap(&self) -> bool {
        let max = self.active.max_line;
        self.buf.len() >= max
            && is_flags_line(&self.buf)
            && !self
                .buf
                .get(..max)
                .is_some_and(|head| head.contains(&b'\n'))
    }

    /// Reads the rest of the over-long flags line at the front of the
    /// buffer (up to [`LONG_LINE_MAX`] bytes, all counted against the
    /// command's budget) and replaces it with a shorter one that keeps
    /// the flags listed in its first `max_line` bytes and ends the list
    /// there (#1795). The keywords of both lines are only ever looked up
    /// by name, so a cut list is a shorter list. For `PERMANENTFLAGS` the
    /// whole line is read for `\*` and the five colour keywords, and those
    /// listed past the cut are added to the shorter line (Dovecot lists
    /// `\*` last), so the answer about keywords is the server's. A line that ends in a literal, or has no flag in its
    /// first `max_line` bytes, is [`ImapError::Protocol`]: a flag list has
    /// no literal, and the bytes that follow could not be framed.
    async fn cut_flags_line(&mut self) -> Result<(), ImapError> {
        let max = self.active.max_line;
        let lf = loop {
            if let Some(lf) = self.buf.iter().position(|&b| b == b'\n') {
                break lf;
            }
            if self.buf.len() > LONG_LINE_MAX {
                return Err(ImapError::LineTooLong);
            }
            if self.budget.is_some_and(|left| self.buf.len() > left) {
                return Err(ImapError::ResponseTooLarge);
            }
            self.fill().await?;
        };
        if lf > LONG_LINE_MAX {
            return Err(ImapError::LineTooLong);
        }
        let line = self.buf.get(..lf).unwrap_or_default();
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if literal_suffix(line).is_some() {
            return Err(ImapError::Protocol);
        }
        let permanent = line
            .get(2..4)
            .is_some_and(|w| w.eq_ignore_ascii_case(b"OK"));
        // Room for the closing `)]` and the line end, and for the keywords found past the cut
        // ([`PERMANENT_KEEP`]).
        let room = if permanent {
            PERMANENT_KEEP.min(max / 2) + 4
        } else {
            4
        };
        let head = line.get(..max.saturating_sub(room)).unwrap_or_default();
        let from = head
            .iter()
            .position(|&b| b == b'(')
            .ok_or(ImapError::Protocol)?;
        let cut = match head.iter().skip(from).position(|&b| b == b')') {
            Some(close) => from.saturating_add(close),
            // The cap falls at the end of a word: all of it is kept.
            None if matches!(line.get(head.len()), Some(b' ' | b')')) => head.len(),
            None => head
                .iter()
                .rposition(|&b| b == b' ')
                .filter(|&space| space > from)
                .ok_or(ImapError::Protocol)?,
        };
        let mut kept = head.get(..cut).unwrap_or_default().to_vec();
        if permanent {
            // Dovecot lists `\*` last: past the cut, but the whole line is in the buffer (#1795 review).
            kept.extend(permanent_keepers(
                line.get(cut..).unwrap_or_default(),
                kept.as_slice(),
            ));
        }
        kept.extend_from_slice(if permanent { b")]\r\n" } else { b")\r\n" });
        // The line counts whole against the budget, as one read past does.
        let whole = lf.saturating_add(1);
        self.spend(whole.saturating_sub(kept.len()))?;
        self.buf.splice(..whole, kept);
        self.scan = FrameScan::default();
        Ok(())
    }

    /// Keeps [`Connection::known_exists`] in step with `u` (#2341 review).
    fn follow_count(&mut self, u: &Untagged) {
        match u {
            Untagged::Exists(n) => self.known_exists = Some(*n),
            Untagged::Expunge(_) => {
                self.known_exists = self.known_exists.map(|n| n.saturating_sub(1));
            }
            // How many of the UIDs were still in the folder is unknown.
            // `(EARLIER)` reports ones gone before the count was given.
            Untagged::Vanished { earlier: false, .. } => self.known_exists = None,
            // A count that doesn't parse (#1496), or a VANISHED line that
            // doesn't (#3193): the count is unknown.
            Untagged::Other { name }
                if name == "EXISTS" || name == "EXPUNGE" || name == "VANISHED" =>
            {
                self.known_exists = None;
            }
            _ => {}
        }
    }

    /// Reads what has arrived, up to 8 KiB, onto the end of the buffer.
    async fn fill(&mut self) -> Result<(), ImapError> {
        // Through a chunk on the heap: an 8 KiB array would be held in
        // every future that reads (#1285 review). Read first, then append,
        // so a read dropped by IDLE's `select!` leaves the buffer as it was.
        let n = self
            .io
            .read(self.chunk.as_mut_slice())
            .await
            .map_err(|_| ImapError::ConnectionClosed)?;
        if n == 0 {
            return Err(ImapError::ConnectionClosed);
        }
        self.received
            .fetch_add(u64::try_from(n).unwrap_or(u64::MAX), Ordering::Relaxed);
        self.buf
            .extend_from_slice(self.chunk.get(..n).unwrap_or_default());
        Ok(())
    }

    /// After a command's answer went over a limit (the command budget, a
    /// literal cap or the response count), reads and drops the rest of it
    /// up to and including the tagged reply `tag` (#1285 review), so the
    /// connection is in step again and the next command can run. The
    /// response being read starts at the front of the buffer, and what
    /// follows the tagged reply stays there for the next read.
    ///
    /// Bounded however the server answers (#1395): the bytes are walked
    /// with a read offset, and the read part is dropped only just before a
    /// read, when what's left unread is less than a line, so the cost is
    /// linear in what's skipped (a line still waiting for its LF is
    /// searched only from where the last search stopped); literals are
    /// stepped over by count; it yields to the runtime every
    /// [`SKIP_YIELD_LINES`] lines, without moving anything, so the caller's
    /// command timeout can fire even when everything is already buffered.
    /// A timeout leaves the read part in the buffer, which does no harm: it
    /// poisons the connection, so the buffer is never read again. How much
    /// it reads isn't capped for literals: the bodies a command refused are
    /// read past so the session goes on (#1285 review), and the timeout
    /// bounds the time. Short lines are capped: together they may add up to
    /// [`SHORT_LINES_FACTOR`] times `max_command_bytes` (a count of their
    /// own, not the command's budget the answer ran out of), then it is
    /// [`ImapError::ResponseTooLarge`] with the connection poisoned (#1917).
    /// That is far past any real reply, such as a QRESYNC SELECT of a huge
    /// folder, which is still read past in step.
    /// A FETCH line of `max_line` bytes or more (as in `frame_resume`), such
    /// as an ENVELOPE with thousands of addresses (#1751), is read past
    /// too, up to [`LONG_LINE_MAX`] bytes, keeping only its last bytes for a literal that may end it; its
    /// bytes, and those of the literals in the rest of its response, count
    /// against the command's budget, and running out of it is
    /// [`ImapError::ResponseTooLarge`] with the connection poisoned. A
    /// response whose first line is that long and not a FETCH, a malformed
    /// literal or a failed read poisons the connection; a long line after
    /// a literal is read past whatever its response (no news response has
    /// one). It returns how much news was read past: 1 for each `EXISTS`
    /// or `EXPUNGE`, and for a `VANISHED` 1 plus 1 a range, as
    /// `MAX_COMMAND_ITEMS` counts them (#1751 review, #1915). That news
    /// is lost, so the caller decides whether the session can go on. Whose
    /// long FETCH lines were read past is in [`Connection::long_lines`]
    /// (#1916). Status and tagged lines end at their LF
    /// whatever they end with, as the framer reads them: RFC 9051 §7.1's
    /// `resp-text` has no literal.
    pub(crate) async fn skip_to_tagged(&mut self, tag: &str) -> Result<usize, ImapError> {
        let result = self.skip_to_tagged_inner(tag).await;
        self.note(&result);
        // What an over-limit literal left allocated is given back.
        self.buf.shrink_to(self.limits.max_line);
        result
    }

    async fn skip_to_tagged_inner(&mut self, tag: &str) -> Result<usize, ImapError> {
        self.scan = FrameScan::default();
        self.long_lines.clear();
        // Where the unread bytes start in `buf`; the bytes before it are
        // read and dropped together.
        let mut pos = 0usize;
        // Literal bytes still to step over, across reads.
        let mut literal = 0usize;
        let mut lines = 0usize;
        // How much of the line at `pos` was already searched for its LF.
        let mut searched = 0usize;
        // Whether the next line starts a response, rather than following a
        // literal inside one: only a first line can be a status line or the
        // tagged reply, as in `frame_resume`.
        let mut first = true;
        // The last bytes of an over-long data line being read past (#1751),
        // or `None` outside one.
        let mut long: Option<Vec<u8>> = None;
        // Whether the response being read past has an over-long line: its
        // literals count against the budget too.
        let mut long_response = false;
        // Bytes of the over-long line read so far.
        let mut long_read = 0usize;
        // How much news was read past.
        let mut news = 0usize;
        let known = self.known_exists;
        // What short lines may add up to (#1917): the skip restarts at the
        // front of the answer, so what the framer read is read again, and a
        // real reply may go on well past the budget it ran out of.
        let mut short_left = self
            .limits
            .max_command_bytes
            .saturating_mul(SHORT_LINES_FACTOR);
        loop {
            let rest = self.buf.get(pos..).unwrap_or_default();
            if literal > 0 {
                let here = literal.min(rest.len());
                if long_response {
                    self.spend(here)?;
                }
                pos = pos.saturating_add(here);
                literal = literal.saturating_sub(here);
                if literal > 0 {
                    self.drop_read(&mut pos);
                    self.fill().await?;
                }
                continue;
            }
            if let Some(tail) = long.as_mut() {
                // Past the cap: nothing of this line is kept but its end.
                let found = rest.iter().position(|&b| b == b'\n');
                let upto = found.unwrap_or(rest.len());
                keep_tail(tail, rest.get(..upto).unwrap_or_default());
                long_read = long_read.saturating_add(upto);
                if long_read > LONG_LINE_MAX {
                    // No header is this long; each halving step would
                    // download it again (#1751 self-review).
                    return Err(ImapError::LineTooLong);
                }
                let Some(lf) = found else {
                    let all = rest.len();
                    self.spend(all)?;
                    pos = pos.saturating_add(all);
                    self.drop_read(&mut pos);
                    self.fill().await?;
                    continue;
                };
                let line = tail.strip_suffix(b"\r").unwrap_or(tail);
                let suffix = literal_suffix(line);
                // A size that overflows, or a `{` cut off by the kept
                // bytes: every kept byte before the `}` is a digit, so the
                // size has more digits than any literal can. Any other line
                // ending in `}` (an atom may) ends its response, as the
                // framer reads it.
                let cut_off = suffix.is_none()
                    && tail.len() >= LONG_LINE_TAIL
                    && line.strip_suffix(b"}").is_some_and(|inner| {
                        let inner = inner.strip_suffix(b"+").unwrap_or(inner);
                        !inner.is_empty() && inner.iter().all(u8::is_ascii_digit)
                    });
                let malformed = matches!(suffix, Some(None)) || cut_off;
                long = None;
                self.spend(lf.saturating_add(1))?;
                if malformed {
                    return Err(ImapError::Protocol);
                }
                if let Some(Some(len)) = suffix {
                    literal = len;
                    first = false;
                } else {
                    first = true;
                    long_response = false;
                }
                pos = pos.saturating_add(lf).saturating_add(1);
                continue;
            }
            let unsearched = rest.get(searched..).unwrap_or_default();
            let found = unsearched.iter().position(|&b| b == b'\n');
            let lf = found.map(|f| searched.saturating_add(f));
            if lf.unwrap_or(rest.len()) >= self.active.max_line {
                // A status or tagged line has no business being this long,
                // and might be ours: the connection can't be trusted. Only
                // a FETCH is read past: another response that long (a
                // `* VANISHED` or `* SEARCH`) would be lost unread, so it
                // poisons as before, and the next session hears it again.
                if first && (ends_at_line(rest) || !is_fetch_line(rest)) {
                    return Err(ImapError::LineTooLong);
                }
                // A data line: read past it from its start, its bytes
                // counted against the budget as they go (#1751). One that
                // follows a literal belongs to a response whose start was
                // already read past: whose it is isn't known.
                let uid = if first { fetch_line_uid(rest) } else { None };
                self.note_long_line(uid);
                searched = 0;
                long_read = 0;
                long = Some(Vec::new());
                long_response = true;
                continue;
            }
            let Some(lf) = lf else {
                searched = rest.len();
                self.drop_read(&mut pos);
                self.fill().await?;
                continue;
            };
            searched = 0;
            let line = rest.get(..lf).unwrap_or_default();
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let next = pos.saturating_add(lf).saturating_add(1);
            if first && ends_at_line(line) {
                let ours = line
                    .strip_prefix(tag.as_bytes())
                    .is_some_and(|rest| rest.first() == Some(&b' '));
                if ours {
                    self.buf.drain(..next.min(self.buf.len()));
                    return Ok(news);
                }
            } else {
                // RFC 9051 §4.3 and RFC 7888: `{n}` or `{n+}` ends the line
                // and `n` bytes of literal follow.
                match literal_suffix(line) {
                    Some(Some(len)) => {
                        literal = len;
                        first = false;
                    }
                    Some(None) => return Err(ImapError::Protocol),
                    None => {
                        if first {
                            news = news.saturating_add(news_items(line, known));
                        }
                        first = true;
                        long_response = false;
                    }
                }
            }
            // A short line counts too, so an endless run of them (`a {0}`
            // over and over) ends at `SHORT_LINES_FACTOR` times
            // `max_command_bytes`, not at the command timeout (#1917). They count against a budget of
            // their own: the command's is what the answer just ran out of,
            // and an over-budget answer of small lines must still be read
            // past in step. The bytes of a literal still count only in a
            // response with an over-long line.
            short_left = short_left
                .checked_sub(next.saturating_sub(pos))
                .ok_or(ImapError::ResponseTooLarge)?;
            pos = next;
            lines = lines.wrapping_add(1);
            if lines.is_multiple_of(SKIP_YIELD_LINES) {
                // Nothing is dropped here: with tens of MiB still buffered,
                // moving them at every yield would make the skip quadratic
                // again (#1395 review).
                tokio::task::yield_now().await;
            }
        }
    }

    /// Whose FETCH lines over the line cap the last
    /// [`Connection::skip_to_tagged`] read past, in order (#1916): the UID
    /// at the start of each line, `None` where it isn't known.
    pub(crate) fn long_lines(&self) -> &[Option<u32>] {
        &self.long_lines
    }

    /// Notes a long FETCH line for [`Connection::long_lines`], keeping at
    /// most [`LONG_LINES_KEPT`]: each costs at least a line's worth of the
    /// budget, but the list need not grow with it.
    fn note_long_line(&mut self, uid: Option<u32>) {
        if self.long_lines.len() < LONG_LINES_KEPT {
            self.long_lines.push(uid);
        } else if let Some(last) = self.long_lines.last_mut() {
            *last = None;
        }
    }

    /// Drops the bytes before `pos` from the buffer, all at once. Only
    /// called before a read, when less than a line is left after `pos`.
    fn drop_read(&mut self, pos: &mut usize) {
        let at = (*pos).min(self.buf.len());
        #[cfg(test)]
        {
            self.skip_moved = self.skip_moved.saturating_add(self.buf.len() - at);
        }
        self.buf.drain(..at);
        *pos = 0;
    }

    /// Counts a framed response of `len` bytes against the command's budget.
    fn spend(&mut self, len: usize) -> Result<(), ImapError> {
        if let Some(left) = self.budget {
            self.budget = Some(left.checked_sub(len).ok_or(ImapError::ResponseTooLarge)?);
        }
        Ok(())
    }

    pub(crate) async fn write(&mut self, bytes: &[u8]) -> Result<(), ImapError> {
        let result = self.write_inner(bytes).await;
        self.note(&result);
        result
    }

    async fn write_inner(&mut self, bytes: &[u8]) -> Result<(), ImapError> {
        self.io
            .write_all(bytes)
            .await
            .map_err(|_| ImapError::ConnectionClosed)?;
        self.io
            .flush()
            .await
            .map_err(|_| ImapError::ConnectionClosed)
    }

    pub(crate) async fn shutdown(&mut self) {
        let _ = self.io.shutdown().await;
    }
}

/// How many bytes of an over-long line [`Connection::skip_to_tagged`]
/// keeps: enough for any `{n+}` literal size that fits a `usize`.
const LONG_LINE_TAIL: usize = 64;

/// How far one FETCH line over the line cap is read past before the
/// connection is given up on: an ENVELOPE with 2,500 addresses is about
/// 76 KiB, and the halving in `uid_fetch_headers` reads the line once per
/// step, so a header of tens of MiB must not be read past (#1751).
const LONG_LINE_MAX: usize = 1 << 20;

/// Whether `line` starts `* <number> FETCH ` (RFC 9051 §7.5.2).
fn is_fetch_line(line: &[u8]) -> bool {
    let Some(rest) = line.strip_prefix(b"* ") else {
        return false;
    };
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    digits > 0
        && rest
            .get(digits..digits.saturating_add(7))
            .is_some_and(|w| w.eq_ignore_ascii_case(b" FETCH "))
}

/// What a cut `PERMANENTFLAGS` line still says about keywords (#1795 review): `\*` and the five colour keywords
/// are the only ones the client reads, so those found in the part that was cut off are put back, each with its
/// leading space, unless `kept` already has them. At most [`PERMANENT_KEEP`] bytes.
fn permanent_keepers(rest: &[u8], kept: &[u8]) -> Vec<u8> {
    let list = rest
        .iter()
        .position(|&b| b == b')')
        .map_or(rest, |close| rest.get(..close).unwrap_or_default());
    let words = |bytes: &[u8]| -> Vec<Vec<u8>> {
        bytes
            .split(|&b| b == b' ')
            .map(|w| w.strip_prefix(b"(").unwrap_or(w).to_ascii_lowercase())
            .filter(|w| is_keeper(w))
            .collect()
    };
    let mut seen = words(kept);
    let mut out = Vec::new();
    for word in list.split(|&b| b == b' ') {
        let lower = word.to_ascii_lowercase();
        if is_keeper(&lower) && !seen.contains(&lower) {
            out.push(b' ');
            out.extend_from_slice(word);
            seen.push(lower);
        }
    }
    out.truncate(PERMANENT_KEEP);
    out
}

/// `\*`, or `$label1` to `$label5` in any case (the argument is lower case): what `fetch::select_info` reads
/// from `PERMANENTFLAGS`; keep the two in step.
fn is_keeper(word: &[u8]) -> bool {
    word == b"\\*"
        || word
            .strip_prefix(b"$label")
            .is_some_and(|n| matches!(n, b"1" | b"2" | b"3" | b"4" | b"5"))
}

/// The most bytes [`permanent_keepers`] adds: `\*` and five labels, each with a space.
const PERMANENT_KEEP: usize = 3 + 5 * 8;

/// Whether `line` starts `* FLAGS ` (RFC 9051 §7.3.1) or
/// `* OK [PERMANENTFLAGS ` (§7.1), in any case.
fn is_flags_line(line: &[u8]) -> bool {
    let Some(rest) = line.strip_prefix(b"* ") else {
        return false;
    };
    let starts = |word: &[u8]| {
        rest.get(..word.len())
            .is_some_and(|w| w.eq_ignore_ascii_case(word))
    };
    starts(b"FLAGS ") || starts(b"OK [PERMANENTFLAGS ")
}

/// How many FETCH lines over the line cap [`Connection::long_lines`] keeps.
const LONG_LINES_KEPT: usize = 16;

/// How far into a long FETCH line [`fetch_line_uid`] looks for its UID.
const UID_LOOKAHEAD: usize = 1024;

/// The UID a FETCH line starts with (#1916): `* <n> FETCH (` and then
/// items, `UID <number>` among them (RFC 9051 §7.5.2). Only the items in
/// the first [`UID_LOOKAHEAD`] bytes are read, and only while they are
/// atoms, numbers or lists of them: a string or a literal could hold
/// anything, `UID 7` included, so the search stops there. `None` if the
/// UID isn't found that way.
fn fetch_line_uid(line: &[u8]) -> Option<u32> {
    let head = line.get(..UID_LOOKAHEAD.min(line.len()))?;
    let open = head.iter().position(|&b| b == b'(')?;
    let mut i = open.saturating_add(1);
    // Nesting inside the item list: an item's own value list is depth 1.
    let mut depth = 0usize;
    // Whether the last item name at depth 0 was `UID`.
    let mut after_uid = false;
    while let Some(&byte) = head.get(i) {
        match byte {
            b' ' => i = i.saturating_add(1),
            b'(' => {
                depth = depth.saturating_add(1);
                after_uid = false;
                i = i.saturating_add(1);
            }
            b')' => {
                // The item list ends without a UID.
                depth = depth.checked_sub(1)?;
                after_uid = false;
                i = i.saturating_add(1);
            }
            b'"' | b'{' | b'\r' | b'\n' => return None,
            _ => {
                let len = head
                    .get(i..)
                    .unwrap_or_default()
                    .iter()
                    .take_while(|&&b| {
                        !matches!(b, b' ' | b'(' | b')' | b'"' | b'{' | b'\r' | b'\n')
                    })
                    .count();
                let atom = head.get(i..i.saturating_add(len)).unwrap_or_default();
                // An atom cut off at the end of the head may be longer.
                if i.saturating_add(len) >= head.len() {
                    return None;
                }
                if depth == 0 {
                    if after_uid {
                        if atom.is_empty() || !atom.iter().all(u8::is_ascii_digit) {
                            return None;
                        }
                        return std::str::from_utf8(atom).ok()?.parse().ok();
                    }
                    after_uid = atom.eq_ignore_ascii_case(b"UID");
                }
                i = i.saturating_add(len);
            }
        }
    }
    None
}

/// How much news `line` is, as [`Connection::skip_to_tagged`] counts it:
/// 0 if it isn't any, 1 for `* <number> EXISTS` or `* <number> EXPUNGE`,
/// and for `* VANISHED ...` 1 plus 1 a range (#1915).
fn news_items(line: &[u8], known_exists: Option<u32>) -> usize {
    if !is_news_line(line) || repeats_count(line, known_exists) {
        return 0;
    }
    let vanished = line
        .get(2..10)
        .is_some_and(|w| w.eq_ignore_ascii_case(b"VANISHED"));
    if vanished {
        let commas = line.iter().filter(|&&b| b == b',').count();
        commas.saturating_add(2)
    } else {
        1
    }
}

/// Whether `line` is `* <known> EXISTS`: the count the session already
/// has, so no news (#2341 review).
fn repeats_count(line: &[u8], known_exists: Option<u32>) -> bool {
    let Some(known) = known_exists else {
        return false;
    };
    let Some(rest) = line.strip_prefix(b"* ") else {
        return false;
    };
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    let (Some(number), Some(word)) = (rest.get(..digits), rest.get(digits..)) else {
        return false;
    };
    let word = word.strip_suffix(b"\r").unwrap_or(word);
    word.eq_ignore_ascii_case(b" EXISTS")
        && std::str::from_utf8(number)
            .ok()
            .and_then(|n| n.parse::<u32>().ok())
            == Some(known)
}

/// Whether `line` is `* <number> EXISTS`, `* <number> EXPUNGE` or
/// `* VANISHED ...` (RFC 9051 §7.4.1, §7.5.1; RFC 7162 §3.2.10): news the
/// session must not lose.
fn is_news_line(line: &[u8]) -> bool {
    fn word(w: &[u8], name: &[u8]) -> bool {
        w.get(..name.len())
            .is_some_and(|h| h.eq_ignore_ascii_case(name))
            && matches!(w.get(name.len()), None | Some(b' '))
    }
    let Some(rest) = line.strip_prefix(b"* ") else {
        return false;
    };
    if word(rest, b"VANISHED") {
        return true;
    }
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    digits > 0
        && rest.get(digits) == Some(&b' ')
        && rest
            .get(digits.saturating_add(1)..)
            .is_some_and(|w| word(w, b"EXISTS") || word(w, b"EXPUNGE"))
}

/// Appends `more` to `tail`, keeping only its last [`LONG_LINE_TAIL`] bytes.
fn keep_tail(tail: &mut Vec<u8>, more: &[u8]) {
    let from = more.len().saturating_sub(LONG_LINE_TAIL);
    tail.extend_from_slice(more.get(from..).unwrap_or_default());
    let over = tail.len().saturating_sub(LONG_LINE_TAIL);
    tail.drain(..over);
}

fn map_parse(error: ParseError) -> ImapError {
    match error {
        ParseError::LineTooLong => ImapError::LineTooLong,
        ParseError::TooLarge => ImapError::ResponseTooLarge,
        ParseError::Incomplete | ParseError::Invalid { .. } => ImapError::Protocol,
    }
}

#[cfg(test)]
mod long_line_tests {
    use super::{fetch_line_uid, news_items};

    #[test]
    fn the_uid_of_a_long_fetch_line_is_read_from_its_start() {
        // #1916: the UID item, wherever it is among the leading atoms,
        // numbers and lists of them.
        let cases: [(&[u8], Option<u32>); 9] = [
            (b"* 3 FETCH (UID 99 FLAGS (a b c", Some(99)),
            (b"* 3 FETCH (FLAGS (\\Seen) UID 42 ENVELOPE (\"x", Some(42)),
            (b"* 3 FETCH (X-GM-MSGID 123 uid 7 BODY", Some(7)),
            // A string or literal could hold anything: the search stops.
            (b"* 3 FETCH (ENVELOPE (\"UID 5\") UID 6 X", None),
            (b"* 3 FETCH (BODY[HEADER] {12}", None),
            // A flag named UID inside FLAGS isn't the item.
            (b"* 3 FETCH (FLAGS (UID 8) X", None),
            // The number may go on past what was kept.
            (b"* 3 FETCH (UID 12", None),
            (b"* 3 FETCH (UID x1 FLAGS ()", None),
            (b"* 3 FETCH (FLAGS ()) UID 5", None),
        ];
        for (line, want) in cases {
            assert_eq!(
                fetch_line_uid(line),
                want,
                "{}",
                String::from_utf8_lossy(line)
            );
        }
    }

    #[test]
    fn news_is_counted_as_command_items_are() {
        // #1915.
        assert_eq!(news_items(b"* 5 EXPUNGE", None), 1);
        assert_eq!(news_items(b"* 9 EXISTS", None), 1);
        assert_eq!(news_items(b"* VANISHED 1:3,7,9:12", None), 4);
        assert_eq!(news_items(b"* vanished (EARLIER) 4", None), 2);
        assert_eq!(news_items(b"* 5 FETCH (FLAGS ())", None), 0);
    }

    #[test]
    fn an_exists_repeating_the_known_count_is_no_news() {
        // #2341 review.
        assert_eq!(news_items(b"* 9 EXISTS", Some(9)), 0);
        assert_eq!(news_items(b"* 9 exists\r", Some(9)), 0);
        assert_eq!(news_items(b"* 10 EXISTS", Some(9)), 1);
        assert_eq!(news_items(b"* 9 EXPUNGE", Some(9)), 1);
        assert_eq!(news_items(b"* 99 EXISTS", Some(9)), 1);
    }
}
