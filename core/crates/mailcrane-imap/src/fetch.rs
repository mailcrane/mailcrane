//! Selecting a folder and fetching headers and bodies (RFC 9051 §6.3.2,
//! §6.4.4 and §6.4.5).

use std::collections::{HashMap, HashSet};

use crate::append::SearchKey;
use crate::command::Arg;
use crate::error::ImapError;
use crate::parser::{Code, FetchData, Untagged};
use crate::session::{expect_ok, Session};
use crate::store_cmds::{refused_for_now, ChangeError};

/// The most messages one `UID SEARCH` asks about. Its `* SEARCH` answer is
/// then at most 4096 UIDs of at most 10 digits and a space each, about
/// 44 KiB, under the 64 KiB line limit. Keep it below `max_line / 11`.
pub const SEARCH_WINDOW: u32 = 4096;

/// The most `UID SEARCH` windows one round of a UID scan sends when `SELECT`
/// gave no usable message count (#1506); [`Session::uid_search_newest_scan`] makes
/// up to four rounds, so a sparse or hostile UID space can't cost unbounded
/// round trips.
pub const MAX_UID_WINDOWS: u32 = 256;

/// How many times a newest-first UID scan goes on after [`MAX_UID_WINDOWS`]
/// windows found fewer than wanted (#1506): at most this many times that many
/// round trips in one call.
const MAX_UID_ROUNDS: u32 = 4;

/// The most `UID SEARCH` windows a scan by sequence number sends in one call
/// beyond what the caller holds (#2681): the same budget as a UID scan's
/// rounds, about 4.2 million messages, so a hostile `EXISTS` (up to
/// 4,294,967,295) costs at most this many round trips, not a million. A
/// caller adds a window per [`SEARCH_WINDOW`] UIDs its stored mail spans
/// ([`Session::uid_search_newest_scan_held`]), so a real folder of any size
/// it has read is still scanned in full. A scan stopped here sets
/// [`UidScan::unanswered`]: the windows below were never asked, so a caller
/// deletes nothing, stores nothing past it. A scan with no keys stopped here
/// isn't [`UidScan::capped`]: its windows can't be empty, so with nothing
/// found it has no answer (#2694 review). A search (with keys) is: its empty
/// windows are answers, so what it found, or nothing, is an answer for the
/// newer messages it asked about, and the caller says older ones weren't
/// searched (#2699; before, it asked every window, a million round trips
/// for a hostile `EXISTS`).
const MAX_SEQ_WINDOWS: u32 = MAX_UID_WINDOWS * MAX_UID_ROUNDS;

/// The most windows a caller's stored span adds to [`MAX_SEQ_WINDOWS`]
/// (#2694 self-review): the stored UIDs are the server's too, and one
/// message stored at UID 1 and one at 4,294,967,295 would buy a million
/// windows again. With it a scan sends at most 4,096 windows, about 16.7
/// million messages, far past any real folder.
const MAX_HELD_WINDOWS: u32 = MAX_SEQ_WINDOWS * 3;

/// What a UID scan found, and where it stopped (#1506).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UidScan {
    /// The UIDs found, in the order of the scan.
    pub uids: Vec<u32>,
    /// Where the scan was cut short by [`MAX_UID_WINDOWS`], if it was: the
    /// first UID of the range it didn't reach (an upward scan: the lowest
    /// unscanned; a downward one: the highest unscanned).
    pub next: Option<u32>,
    /// Whether the scan stopped at a window whose answer is
    /// [`SearchAnswer::Unknown`](crate::SearchAnswer::Unknown) (#1923), or a UID scan stopped at its round
    /// cap with UIDs below it unscanned (#1922 review). The scan stops at
    /// the first unknown window, so `uids` holds only what lies before it
    /// in scan order (an upward scan's `next` is that window's bottom):
    /// what lies past it is unknown, so a caller must not read a UID
    /// missing from `uids` as gone, nor move past the gap (#1753).
    pub unanswered: bool,
    /// Whether `unanswered` is set only because a UID scan stopped at its
    /// round cap, or a search by sequence number at its window cap (#2699):
    /// every window it asked was answered, so finding nothing there is a
    /// real "nothing found" for what it asked, not a server that didn't
    /// answer (#1923 review).
    pub capped: bool,
}

/// What `SELECT` told us about a folder (RFC 9051 §6.3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SelectInfo {
    /// Number of messages.
    pub exists: u32,
    /// Whether `SELECT` carried a readable `EXISTS`. Without one `exists` is 0
    /// and means "unknown"; with one, 0 means the folder is empty (#1506).
    pub exists_known: bool,
    /// `UIDVALIDITY` (RFC 9051 §2.3.1.1).
    pub uidvalidity: u32,
    /// `UIDNEXT`.
    pub uidnext: u32,
    /// `HIGHESTMODSEQ` (RFC 7162 §3.1.2.1), or `None` if the server did not
    /// send one or said `NOMODSEQ` (§3.1.2.2): then mod-sequences cannot be
    /// used for this folder.
    pub highestmodseq: Option<u64>,
    /// Whether new keywords can be stored permanently: `PERMANENTFLAGS`
    /// lists `\*`, or the server sent no `PERMANENTFLAGS`, in which case all
    /// flags can be changed permanently (RFC 9051 §7.1).
    pub custom_keywords: bool,
    /// Which of the five colour keywords `$label1`..`$label5` `PERMANENTFLAGS`
    /// lists (index 0 is `$label1`): those are stored for good even without
    /// `\*`. Any other keyword may be kept "for the remainder of the current
    /// session only" (RFC 9051 §7.1). Only these five are recorded (#1039), so
    /// a long list cuts nothing off and the struct stays `Copy`.
    pub permanent_labels: [bool; 5],
}

impl SelectInfo {
    /// The server said the folder holds no messages (`* 0 EXISTS`), as
    /// against sending no readable count: nothing to search for (#1506).
    pub fn is_empty(&self) -> bool {
        self.exists_known && self.exists == 0
    }

    /// Whether `keyword` is stored for good in this folder: `\*`, or
    /// `PERMANENTFLAGS` lists it (one of the five colour keywords; RFC 9051
    /// keywords are case-insensitive).
    pub fn keeps_keyword(&self, keyword: &str) -> bool {
        self.custom_keywords
            || label_index(keyword)
                .and_then(|i| self.permanent_labels.get(i).copied())
                .unwrap_or(false)
    }
}

/// Which of `$label1`..`$label5` `keyword` is, exactly and ignoring case:
/// `$label02` or `$label+2` is another atom (#1112 review).
fn label_index(keyword: &str) -> Option<usize> {
    ["$label1", "$label2", "$label3", "$label4", "$label5"]
        .iter()
        .position(|l| l.eq_ignore_ascii_case(keyword))
}

/// How many answers over a limit in a row one [`Session::uid_fetch_headers`]
/// call reads past before it skips the rest (#1285 review): enough to
/// single out one or two oversized messages side by side in a batch of a
/// few hundred by halving. An answer that is read counts them from 0 again
/// (#1913), so a batch with a few such messages spread through it reaches
/// each, and a server that answers every request over the limit still
/// costs this many commands.
const MAX_OVER_LIMIT: usize = 20;

/// How many answers over a limit one [`Session::uid_fetch_headers`] call
/// reads past in all, in a row or not (#1913 review): a few oversized
/// messages in a batch cost about one answer per halving each, but a server
/// that answers every request for two or more UIDs over the limit, and
/// each single UID within it, would otherwise cost a command per message.
const MAX_OVER_LIMIT_TOTAL: usize = 4 * MAX_OVER_LIMIT;

/// The result of fetching headers for a set of UIDs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FetchedHeaders {
    /// Messages that were read.
    pub messages: Vec<FetchData>,
    /// UIDs (where known) of messages whose response could not be read.
    /// Their content is never logged, only the UID.
    pub skipped: Vec<Option<u32>>,
    /// Of `skipped`, the UIDs never asked for: what was left once too many
    /// answers were over the limit ([`MAX_OVER_LIMIT`]). Nothing was read
    /// for them, so nothing is known about them (#3219 review).
    pub unasked: Vec<u32>,
}

/// The items fetched for each message in the message list.
const HEADER_ITEMS: &str = "(UID FLAGS INTERNALDATE RFC822.SIZE ENVELOPE BODYSTRUCTURE \
    BODY.PEEK[HEADER.FIELDS (REFERENCES IN-REPLY-TO LIST-UNSUBSCRIBE LIST-UNSUBSCRIBE-POST LIST-ID \
    X-PRIORITY IMPORTANCE PRIORITY)])";

fn code_number<T: std::str::FromStr>(done: &[Untagged], wanted: &str) -> Option<T> {
    done.iter().find_map(|u| match u {
        Untagged::Condition {
            text:
                crate::parser::RespText {
                    code: Some(Code::Other { name, args }),
                    ..
                },
            ..
        } if name.eq_ignore_ascii_case(wanted) => args.as_deref()?.trim().parse().ok(),
        _ => None,
    })
}

fn code_args<'a>(done: &'a [Untagged], wanted: &str) -> Option<&'a str> {
    done.iter().find_map(|u| match u {
        Untagged::Condition {
            text:
                crate::parser::RespText {
                    code: Some(Code::Other { name, args }),
                    ..
                },
            ..
        } if name.eq_ignore_ascii_case(wanted) => Some(args.as_deref().unwrap_or_default()),
        _ => None,
    })
}

fn has_code(done: &[Untagged], wanted: &str) -> bool {
    done.iter().any(|u| {
        matches!(u, Untagged::Condition {
            text: crate::parser::RespText {
                code: Some(Code::Other { name, .. }),
                ..
            },
            ..
        } if name.eq_ignore_ascii_case(wanted))
    })
}

/// The untagged responses of a `SELECT` or `EXAMINE` that describe the folder
/// it opened: those after the last untagged `OK [CLOSED]`, or all of them when
/// there is none (#1624). With a folder already selected, a server first sends
/// what is still pending for that old folder (`VANISHED`, `FETCH`, `EXISTS`,
/// even `HIGHESTMODSEQ`), then `OK [CLOSED]`, then the new folder's answers
/// (RFC 9051 §7.1, RFC 7162 §3.2.11). Only an untagged `OK` counts, matched
/// without regard to case; `[CLOSED]` on a `NO` or `BAD` is not the marker.
pub(crate) fn after_closed(untagged: &[Untagged]) -> &[Untagged] {
    let closed = untagged.iter().rposition(|u| {
        matches!(u, Untagged::Condition {
            condition: crate::parser::Condition::Ok,
            text: crate::parser::RespText {
                code: Some(Code::Other { name, .. }),
                ..
            },
        } if name.eq_ignore_ascii_case("CLOSED"))
    });
    match closed {
        Some(i) => untagged.get(i + 1..).unwrap_or_default(),
        None => untagged,
    }
}

/// Reads what a successful `SELECT` reported. Fails if `UIDVALIDITY` or
/// `UIDNEXT` is missing. Reads only the responses after the last `[CLOSED]`
/// ([`after_closed`]), so an old folder's answers never describe the new one.
pub(crate) fn select_info(untagged: &[Untagged]) -> Result<SelectInfo, ImapError> {
    let untagged = after_closed(untagged);
    // RFC 9051 §7.4.1: each EXISTS gives the folder's size now, so the last
    // one counts, not the first (#1624). An unreadable last one (parsed as
    // `Other`) leaves the count unknown rather than falling back to an
    // older, smaller one (#1496).
    let count = untagged
        .iter()
        .rev()
        .find_map(|u| match u {
            Untagged::Exists(n) => Some(Some(*n)),
            Untagged::Other { name } if name == "EXISTS" => Some(None),
            _ => None,
        })
        .flatten();
    let exists = count.unwrap_or(0);
    // RFC 9051 §9 makes both an `nz-number`, but 0 is accepted on purpose
    // (#1993): refusing it would fail the folder at every SELECT. The sync
    // never uses a zero UIDVALIDITY for QRESYNC, and its UIDNEXT arithmetic
    // saturates.
    let uidvalidity = code_number(untagged, "UIDVALIDITY").ok_or(ImapError::Protocol)?;
    let uidnext = code_number(untagged, "UIDNEXT").ok_or(ImapError::Protocol)?;
    // RFC 7162 §3.1.2.2: NOMODSEQ wins over anything else; §7 limits a
    // mod-sequence to 63 bits, and zero is not a valid HIGHESTMODSEQ.
    let highestmodseq = if has_code(untagged, "NOMODSEQ") {
        None
    } else {
        code_number::<u64>(untagged, "HIGHESTMODSEQ").and_then(crate::parser::valid_modseq)
    };
    let permanent = code_args(untagged, "PERMANENTFLAGS");
    let listed = || {
        permanent
            .iter()
            .flat_map(|args| args.split_whitespace())
            .map(|f| f.trim_matches(['(', ')']))
            .filter(|f| !f.is_empty())
    };
    let custom_keywords = permanent.is_none() || listed().any(|f| f == "\\*");
    // Only the five colour keywords matter (#1039): every other one is
    // skipped, however long the list (a server at its keyword limit lists
    // every keyword in use, #1000 review).
    let mut permanent_labels = [false; 5];
    for i in listed().filter_map(label_index) {
        if let Some(on) = permanent_labels.get_mut(i) {
            *on = true;
        }
    }
    Ok(SelectInfo {
        exists,
        exists_known: count.is_some(),
        uidvalidity,
        uidnext,
        highestmodseq,
        custom_keywords,
        permanent_labels,
    })
}

pub(crate) fn uid_set(uids: &[u32]) -> String {
    let mut out = String::new();
    for (i, uid) in uids.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&uid.to_string());
    }
    out
}

impl Session {
    /// `SELECT` (RFC 9051 §6.3.2). `raw_name` is the folder's name exactly as
    /// the server listed it. Fails if the server does not report
    /// `UIDVALIDITY` and `UIDNEXT`.
    pub async fn select(&mut self, raw_name: &str) -> Result<SelectInfo, ImapError> {
        self.select_telling(raw_name).await.map_err(|(e, _)| e)
    }

    /// [`Session::select`], its error paired with whether the server refused
    /// the folder only for now: a `NO` with a temporary RFC 5530 §3 code such
    /// as `[INUSE]` or `[UNAVAILABLE]` (#2197 review).
    async fn select_telling(&mut self, raw_name: &str) -> Result<SelectInfo, (ImapError, bool)> {
        // A failed SELECT leaves no folder selected (RFC 9051 §6.3.2): forget
        // the old one first, so `select_reusing` never skips a SELECT on its
        // say-so (#1107 review).
        self.selected = None;
        let done = self
            .run_command("SELECT", &[Arg::Str(raw_name.as_bytes())])
            .await
            .map_err(|e| (e, false))?;
        expect_ok(&done).map_err(|e| (e, refused_for_now(&done)))?;
        let info = select_info(&done.untagged).map_err(|e| (e, false))?;
        self.selected = Some((raw_name.to_owned(), info));
        // The count is this folder's, from after any `[CLOSED]`: never the
        // old folder's, sent before it (#2341 review).
        self.conn.known_exists = info.exists_known.then_some(info.exists);
        Ok(info)
    }

    /// What the `SELECT` of the folder selected now reported (with or without
    /// QRESYNC), or `None` when no folder is selected. No command is sent.
    pub fn selected_info(&self) -> Option<SelectInfo> {
        self.selected.as_ref().map(|(_, info)| *info)
    }

    /// The raw name of the folder selected now, or `None` when no folder is selected (#1129).
    /// No command is sent.
    pub fn selected_folder(&self) -> Option<&str> {
        self.selected.as_ref().map(|(name, _)| name.as_str())
    }

    /// Runs `work` with `other` selected, then selects again the folder that was selected
    /// before, on every exit, `Ok` or `Err` (#1129). `work` gets what `other`'s `SELECT`
    /// reported. If selecting the folder back fails, no folder counts as selected and this
    /// returns an error (`work`'s own error first), so a caller never carries on believing it's
    /// still in its folder. With nothing selected before, nothing is selected back.
    pub async fn in_folder<T, E: From<ImapError>>(
        &mut self,
        other: &str,
        work: impl AsyncFnOnce(&mut Session, SelectInfo) -> Result<T, E>,
    ) -> Result<T, E> {
        self.in_folder_or(other, |e, _| e.into(), work).await
    }

    /// [`Session::in_folder`], but a `SELECT` of `other` the server refuses
    /// only for now (a `NO` with a temporary RFC 5530 §3 code such as
    /// `[INUSE]`) fails as `ChangeError::Refused { transient: true }`, so the
    /// caller tries again later rather than take the folder for one it can't
    /// select (#2197 review). Any other failure is `ChangeError::Imap`, as
    /// there.
    pub async fn in_folder_for_now<T>(
        &mut self,
        other: &str,
        work: impl AsyncFnOnce(&mut Session, SelectInfo) -> Result<T, ChangeError>,
    ) -> Result<T, ChangeError> {
        self.in_folder_or(
            other,
            |e, for_now| {
                if for_now {
                    ChangeError::Refused { transient: true }
                } else {
                    ChangeError::Imap(e)
                }
            },
            work,
        )
        .await
    }

    /// [`Session::in_folder`], with `refused` making the error of a failed
    /// `SELECT` of `other` from its `ImapError` and whether the server
    /// refused only for now.
    async fn in_folder_or<T, E: From<ImapError>>(
        &mut self,
        other: &str,
        refused: impl FnOnce(ImapError, bool) -> E,
        work: impl AsyncFnOnce(&mut Session, SelectInfo) -> Result<T, E>,
    ) -> Result<T, E> {
        let before = self.selected.as_ref().map(|(name, _)| name.clone());
        let result = match self.select_telling(other).await {
            Ok(info) => work(self, info).await,
            Err((e, for_now)) => Err(refused(e, for_now)),
        };
        if let Some(before) = before {
            if self.selected_folder() != Some(before.as_str()) {
                if let Err(e) = self.select(&before).await {
                    self.selected = None;
                    return result.and(Err(e.into()));
                }
            }
        }
        result
    }

    /// Like [`Session::select`], but when `raw_name` is already the selected
    /// folder of this session, returns what its `SELECT` reported without
    /// sending anything. For a reused connection that opens messages one
    /// after another in the same folder (issue #294). The cached
    /// `UIDVALIDITY` is the one from that `SELECT`; a server can't change it
    /// while the folder stays selected without ending the session.
    pub async fn select_reusing(&mut self, raw_name: &str) -> Result<SelectInfo, ImapError> {
        match &self.selected {
            Some((name, info)) if name == raw_name => Ok(*info),
            _ => self.select(raw_name).await,
        }
    }

    /// `NOOP` (RFC 9051 §6.1.2): a cheap check that the connection still
    /// works, and lets the server send pending updates. Never retried
    /// automatically by this crate.
    pub async fn noop(&mut self) -> Result<(), ImapError> {
        let done = self.run_command("NOOP", &[]).await?;
        expect_ok(&done)
    }

    /// The UIDs in `low..=high` that match every key in `keys`, newest
    /// first, at most `want` of them (RFC 9051 §6.4.4). `exists` is the
    /// folder's message count from `SELECT`.
    ///
    /// A large folder's `* SEARCH` answer would be one line longer than
    /// [`Limits::max_line`](crate::Limits), and raising that limit would
    /// weaken the defence against hostile servers. So the folder is searched
    /// by message sequence number, newest first, [`SEARCH_WINDOW`] messages
    /// at a time: `UID SEARCH [CHARSET UTF-8] <a:b> [keys]`. No answer can
    /// hold more than `SEARCH_WINDOW` UIDs, and the number of round trips
    /// depends on how many messages are scanned, not on gaps between UIDs
    /// (Gmail folders are sparse). The scan stops once `want` UIDs are
    /// found, or, without keys, once a window reaches below `low`.
    ///
    /// Sequence numbers and UIDs rise together, so windows come newest
    /// first. A message expunged during the scan only shifts newer messages
    /// down into the next window, so nothing is missed (duplicates are
    /// dropped). The first window ends at `*`, the current last message.
    /// Each vanished UID lowers the running count once, however often or in
    /// how many overlapping ranges the server repeats it (RFC 7162 §3.2.10,
    /// #1345).
    ///
    /// A count of 0 means "empty or unknown": `SELECT` without an `EXISTS`
    /// line, or one too large to read, gives 0 as well (RFC 9051 §7.4.1). So
    /// with `exists == 0` the range is scanned by UID instead,
    /// `UID SEARCH [CHARSET UTF-8] UID <a:b> [keys]`, [`SEARCH_WINDOW`] UIDs
    /// per window from `high` down to `low`, [`MAX_UID_WINDOWS`] windows a
    /// round and at most four rounds, while fewer than `want` are found
    /// (RFC 9051 §6.4.4; #1506). Callers pass the highest UID that
    /// can exist (`UIDNEXT` - 1) as `high`.
    ///
    /// [`UidScan::unanswered`] says whether the scan stopped at a window
    /// with no answer it could read (#1753, #1923): then `uids` holds only
    /// what is above that window, and a caller must not take a UID it
    /// didn't find as expunged, nor store anything that moves past the gap.
    /// `next` is always `None`; a UID scan stopped at its round cap, or one
    /// by sequence number with keys stopped at [`MAX_SEQ_WINDOWS`] (#2699),
    /// sets `unanswered` and [`UidScan::capped`]; one by sequence number with
    /// no keys stopped there only `unanswered`.
    pub async fn uid_search_newest_scan(
        &mut self,
        exists: u32,
        low: u32,
        high: u32,
        keys: &[SearchKey],
        want: usize,
    ) -> Result<UidScan, ImapError> {
        self.uid_search_newest_scan_held(exists, low, high, keys, want, 0)
            .await
    }

    /// [`Session::uid_search_newest_scan`] for a caller whose stored mail
    /// spans `span` UIDs (its highest stored UID minus its lowest, plus
    /// one): the cap on windows by sequence number grows by one per
    /// [`SEARCH_WINDOW`] of them (#2681 self-review), so a folder of more
    /// than [`MAX_SEQ_WINDOWS`] windows that is really stored is still read
    /// to its end, and a hostile `EXISTS` costs no more than the stored UIDs
    /// already allow. The span, not the count: mail stored sparsely (old
    /// matches of a server search) still lies across every message between
    /// (#2694 review). It adds at most [`MAX_HELD_WINDOWS`].
    pub async fn uid_search_newest_scan_held(
        &mut self,
        exists: u32,
        low: u32,
        high: u32,
        keys: &[SearchKey],
        want: usize,
        span: usize,
    ) -> Result<UidScan, ImapError> {
        let held_windows =
            u32::try_from(span.div_ceil(usize::try_from(SEARCH_WINDOW).unwrap_or(usize::MAX)))
                .unwrap_or(u32::MAX)
                .min(MAX_HELD_WINDOWS);
        let max_windows = MAX_SEQ_WINDOWS.saturating_add(held_windows);
        let scan = self
            .uid_search_newest_once(exists, low, high, keys, want, max_windows)
            .await?;
        if exists != 0 {
            return Ok(UidScan { next: None, ..scan });
        }
        let mut unanswered = scan.unanswered;
        let mut capped = false;
        // A UID scan cut at the window cap goes on below where it stopped, a
        // few more rounds, while it has found fewer than wanted, so a gap of
        // millions of UIDs doesn't hide what's below it for good (#1506
        // review).
        let mut found = scan.uids;
        let mut next = scan.next;
        let mut rounds = 1;
        while let Some(top) = next {
            // Past an unknown window nothing is read (#1923).
            if found.len() >= want || unanswered {
                break;
            }
            if rounds >= MAX_UID_ROUNDS {
                tracing::warn!(rounds, "stopped the UID scan at the round cap");
                // The UIDs below `top` weren't scanned (#1922 review).
                unanswered = true;
                capped = true;
                break;
            }
            let more = self
                .uid_search_by_uid(low, top, keys, want.saturating_sub(found.len()))
                .await?;
            found.extend(more.uids);
            next = more.next;
            unanswered |= more.unanswered;
            rounds += 1;
        }
        Ok(UidScan {
            uids: found,
            next: None,
            unanswered,
            capped,
        })
    }

    /// One pass of [`Session::uid_search_newest_scan`], saying where a UID scan
    /// was cut short by [`MAX_UID_WINDOWS`].
    async fn uid_search_newest_once(
        &mut self,
        exists: u32,
        low: u32,
        high: u32,
        keys: &[SearchKey],
        want: usize,
        max_windows: u32,
    ) -> Result<UidScan, ImapError> {
        let mut found: Vec<u32> = Vec::new();
        if low == 0 || low > high || want == 0 {
            return Ok(UidScan::default());
        }
        if exists == 0 {
            return self.uid_search_by_uid(low, high, keys, want).await;
        }
        let mut seen: HashSet<u32> = HashSet::new();
        // A count the session heard lowered since the caller read it (an
        // `EXPUNGE` during an earlier command, RFC 3501 §7.4.1) is the one
        // the windows are judged by: a window above it is empty, not
        // unanswered (#2694 self-review).
        let mut exists = self
            .conn
            .known_exists
            .map_or(exists, |known| known.min(exists));
        // The UIDs already taken off the count in this scan.
        let mut vanished = CountedRanges::default();
        let mut top = exists;
        let mut first = true;
        let mut windows = 0u32;
        loop {
            // A hostile `EXISTS` can't buy a million round trips (#2681,
            // #2699): stop, and say the rest is unread. With no keys no
            // window below was asked, so finding nothing here is no answer
            // (#2694 review); a search's windows were all answered, empty or
            // not, so it is capped: an answer for the newer messages.
            if windows >= max_windows {
                tracing::warn!(windows, "stopped the sequence scan at the window cap");
                found.sort_unstable_by(|a, b| b.cmp(a));
                return Ok(UidScan {
                    uids: found,
                    next: None,
                    unanswered: true,
                    capped: !keys.is_empty(),
                });
            }
            windows += 1;
            let bottom = top.saturating_sub(SEARCH_WINDOW.saturating_sub(1)).max(1);
            let set = if first {
                format!("{bottom}:*")
            } else {
                format!("{bottom}:{top}")
            };
            first = false;
            let mut args = vec![Arg::Raw("SEARCH")];
            if !keys.is_empty() {
                args.extend([Arg::Raw("CHARSET"), Arg::Raw("UTF-8")]);
            }
            args.push(Arg::Built(&set));
            crate::append::push_search_keys(&mut args, keys);
            let done = self.run_command("UID", &args).await?;
            expect_ok(&done)?;

            // A VANISHED line that can't be read (#3193) lowered the count by
            // an unknown amount, so the numbers below this window are unknown.
            let mut count_unknown = false;
            for untagged in &done.untagged {
                match untagged {
                    // RFC 9051 §7.4.1: the count only drops through
                    // EXPUNGE or VANISHED (below), so a lower EXISTS can't
                    // cut the scan short (#1496). A higher one only
                    // re-scans; `seen` drops the duplicates.
                    Untagged::Exists(n) => exists = exists.max(*n),
                    Untagged::Other { name } if name == "VANISHED" => count_unknown = true,
                    Untagged::Expunge(_) => exists = exists.saturating_sub(1),
                    Untagged::Vanished {
                        earlier: false,
                        uids,
                    } => {
                        let gone = uids
                            .iter()
                            .fold(0u64, |n, (a, b)| n.saturating_add(vanished.add(*a, *b)));
                        exists = exists.saturating_sub(u32::try_from(gone).unwrap_or(u32::MAX));
                    }
                    _ => {}
                }
            }
            // `* SEARCH`, or `* ESEARCH` from an IMAP4rev2 server (#1753).
            // With no keys the window lists every message in `bottom:top`,
            // which all exist (RFC 9051 §2.3.1.2), so it can't be empty: no
            // answer, or an empty one (#2681), is unknown even from an
            // IMAP4rev1 server (#1923). The scan stops there: what is below
            // it is unknown. The count is read after this reply's EXPUNGE
            // and VANISHED, above: a window they emptied can be empty.
            let must_hold = keys.is_empty() && bottom <= exists;
            let answer = if count_unknown {
                tracing::warn!("a UID SEARCH answer held a VANISHED line that can't be read");
                None
            } else {
                done.search_answer(self.capabilities(), must_hold).hits()
            };
            let Some(mut window) = answer else {
                found.sort_unstable_by(|a, b| b.cmp(a));
                return Ok(UidScan {
                    uids: found,
                    next: None,
                    unanswered: true,
                    capped: false,
                });
            };
            window.sort_unstable_by(|a, b| b.cmp(a));
            let window_oldest = window.last().copied();
            for uid in window {
                // A server may answer outside the range we asked for.
                if (low..=high).contains(&uid) && seen.insert(uid) {
                    found.push(uid);
                    if found.len() >= want {
                        return Ok(UidScan {
                            uids: found,
                            next: None,
                            unanswered: false,
                            capped: false,
                        });
                    }
                }
            }
            // Without keys the window lists every message in it, so its
            // oldest UID shows whether older windows can still be in range.
            let below_range = keys.is_empty() && window_oldest.is_some_and(|uid| uid < low);
            if below_range || bottom <= 1 {
                break;
            }
            top = bottom.saturating_sub(1).min(exists);
            if top == 0 {
                break;
            }
        }
        found.sort_unstable_by(|a, b| b.cmp(a));
        Ok(UidScan {
            uids: found,
            next: None,
            unanswered: false,
            capped: false,
        })
    }

    /// The scan of [`Session::uid_search_newest_scan`] by UID, for a folder whose
    /// message count is 0 or unknown (#1506).
    async fn uid_search_by_uid(
        &mut self,
        low: u32,
        high: u32,
        keys: &[SearchKey],
        want: usize,
    ) -> Result<UidScan, ImapError> {
        let mut found: Vec<u32> = Vec::new();
        let mut seen: HashSet<u32> = HashSet::new();
        let mut top = high;
        for _ in 0..MAX_UID_WINDOWS {
            let bottom = top.saturating_sub(SEARCH_WINDOW.saturating_sub(1)).max(low);
            let set = format!("{bottom}:{top}");
            let mut args = vec![Arg::Raw("SEARCH")];
            if !keys.is_empty() {
                args.extend([Arg::Raw("CHARSET"), Arg::Raw("UTF-8")]);
            }
            args.push(Arg::Raw("UID"));
            args.push(Arg::Built(&set));
            crate::append::push_search_keys(&mut args, keys);
            let done = self.run_command("UID", &args).await?;
            expect_ok(&done)?;
            // A UID window may hold no mail, so only the shared rule makes
            // no answer unknown; the scan stops there (#1923).
            let Some(mut window) = done.search_answer(self.capabilities(), false).hits() else {
                found.sort_unstable_by(|a, b| b.cmp(a));
                return Ok(UidScan {
                    uids: found,
                    next: None,
                    unanswered: true,
                    capped: false,
                });
            };
            window.sort_unstable_by(|a, b| b.cmp(a));
            for uid in window {
                // A server may answer outside the range we asked for.
                if (low..=high).contains(&uid) && seen.insert(uid) {
                    found.push(uid);
                    if found.len() >= want {
                        return Ok(UidScan {
                            uids: found,
                            next: None,
                            unanswered: false,
                            capped: false,
                        });
                    }
                }
            }
            if bottom <= low {
                found.sort_unstable_by(|a, b| b.cmp(a));
                return Ok(UidScan {
                    uids: found,
                    next: None,
                    unanswered: false,
                    capped: false,
                });
            }
            top = bottom.saturating_sub(1);
        }
        found.sort_unstable_by(|a, b| b.cmp(a));
        Ok(UidScan {
            uids: found,
            next: Some(top),
            unanswered: false,
            capped: false,
        })
    }

    /// The UIDs in `low..=high`, oldest first, by UID: `UID SEARCH UID <a:b>`,
    /// [`SEARCH_WINDOW`] UIDs per window from `low` up, at most
    /// [`MAX_UID_WINDOWS`] windows. When the cap is hit, `next` is the first
    /// UID not scanned, so a caller that stores what it got can go on from
    /// there next time, with no gap below it (#1506 review). For a folder
    /// whose message count is unknown; a known count scans by sequence number.
    pub async fn uid_scan_up(&mut self, low: u32, high: u32) -> Result<UidScan, ImapError> {
        let mut found: Vec<u32> = Vec::new();
        if low == 0 || low > high {
            return Ok(UidScan::default());
        }
        let mut bottom = low;
        for _ in 0..MAX_UID_WINDOWS {
            let top = bottom
                .saturating_add(SEARCH_WINDOW.saturating_sub(1))
                .min(high);
            let set = format!("{bottom}:{top}");
            let args = [Arg::Raw("SEARCH"), Arg::Raw("UID"), Arg::Built(&set)];
            let done = self.run_command("UID", &args).await?;
            expect_ok(&done)?;
            // An unknown window stops the scan; everything below it was
            // read, so a caller resumes at its bottom (#1923).
            let Some(hits) = done.search_answer(self.capabilities(), false).hits() else {
                return Ok(UidScan {
                    uids: found,
                    next: Some(bottom),
                    unanswered: true,
                    capped: false,
                });
            };
            let mut window: Vec<u32> = hits
                .into_iter()
                // A server may answer outside the range we asked for.
                .filter(|uid| (bottom..=top).contains(uid))
                .collect();
            window.sort_unstable();
            window.dedup();
            found.extend(window);
            if top >= high {
                return Ok(UidScan {
                    uids: found,
                    next: None,
                    unanswered: false,
                    capped: false,
                });
            }
            bottom = top.saturating_add(1);
        }
        tracing::warn!(
            windows = MAX_UID_WINDOWS,
            "stopped the upward UID scan at the window cap"
        );
        Ok(UidScan {
            uids: found,
            next: Some(bottom),
            unanswered: false,
            capped: false,
        })
    }

    /// `UID FETCH` of the list fields for `uids` (RFC 9051 §6.4.5). Uses
    /// `BODY.PEEK`, so nothing is marked `\Seen`. A message whose response
    /// cannot be read is skipped and reported in
    /// [`FetchedHeaders::skipped`].
    ///
    /// An answer over a limit (the command budget, one header literal over
    /// `max_literal`, or a FETCH line over the line cap, #1751) is read past, and the batch is asked for again in
    /// halves (#1285 review): one message whose answer alone is over the
    /// limit is skipped, so the same batch can't stop the folder syncing.
    /// After [`MAX_OVER_LIMIT`] such answers in a row, what is left is
    /// skipped too, so a server that answers every request that way costs a
    /// few commands, not one per message; an answer that is read starts the
    /// count again (#1913), up to [`MAX_OVER_LIMIT_TOTAL`] in all. An
    /// answer over the limit that loses news (EXISTS, EXPUNGE, VANISHED)
    /// gives the session up and fails the whole call (#1915): the next
    /// session's SELECT tells the news again, and the batch is asked for
    /// again then, since returning part of it as done could move a sync
    /// past messages it never read. A long FETCH line for none of the UIDs asked
    /// for, such as a flag change for another message pushed during the
    /// command, doesn't blame the batch: it is asked for once more as it is
    /// (#1916), and if that answer has one too, the call fails rather than
    /// skip healthy messages (#2341 review).
    pub async fn uid_fetch_headers(&mut self, uids: &[u32]) -> Result<FetchedHeaders, ImapError> {
        let mut out = FetchedHeaders::default();
        // Halves still to fetch, the next one last: kept in the order asked.
        // Each says whether it was already asked for again after a long
        // line that was another message's (#1916).
        let mut pending: Vec<(&[u32], bool)> = vec![(uids, false)];
        let mut over_limit = 0usize;
        let mut over_limit_total = 0usize;
        while let Some((part, retried)) = pending.pop() {
            if over_limit >= MAX_OVER_LIMIT || over_limit_total >= MAX_OVER_LIMIT_TOTAL {
                tracing::warn!(
                    batch = part.len(),
                    "skipped messages after too many answers over the limit"
                );
                out.skipped.extend(part.iter().map(|&uid| Some(uid)));
                out.unasked.extend_from_slice(part);
                continue;
            }
            match self.uid_fetch_header_batch(part).await {
                Ok(got) => {
                    out.messages.extend(got.messages);
                    out.skipped.extend(got.skipped);
                    over_limit = 0;
                }
                // Not poisoned: the rest of the answer was read past. A
                // data line over the line cap counts too (#1751): an
                // ENVELOPE with thousands of addresses, or a BODYSTRUCTURE
                // with thousands of parts, is one line from any sender.
                Err(e @ (ImapError::ResponseTooLarge | ImapError::LineTooLong))
                    if !self.is_poisoned() =>
                {
                    over_limit = over_limit.saturating_add(1);
                    over_limit_total = over_limit_total.saturating_add(1);
                    let elsewhere =
                        matches!(e, ImapError::LineTooLong) && self.long_lines_elsewhere(part);
                    if elsewhere && !retried {
                        tracing::warn!(
                            batch = part.len(),
                            "a long line for another message; asking again"
                        );
                        pending.push((part, true));
                    } else if elsewhere {
                        // Again another message's: halving would skip
                        // healthy messages for it (#2341 review). The call
                        // fails, so the sync asks for the batch again later.
                        return Err(e);
                    } else if let [only] = part {
                        tracing::warn!(
                            uid = only,
                            "skipped a message whose headers are over the limit"
                        );
                        out.skipped.push(Some(*only));
                    } else {
                        let (first, second) = part.split_at(part.len() / 2);
                        pending.push((second, false));
                        pending.push((first, false));
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    /// Whether every long FETCH line the last answer read past is known to
    /// be for a UID not in `part` (#1916). One whose UID isn't known could
    /// be any message's, so it blames the batch as before.
    fn long_lines_elsewhere(&self, part: &[u32]) -> bool {
        let lines = self.long_lines();
        !lines.is_empty()
            && lines
                .iter()
                .all(|uid| uid.is_some_and(|uid| !part.contains(&uid)))
    }

    /// One `UID FETCH` of [`Session::uid_fetch_headers`].
    async fn uid_fetch_header_batch(&mut self, uids: &[u32]) -> Result<FetchedHeaders, ImapError> {
        if uids.is_empty() {
            return Ok(FetchedHeaders::default());
        }
        let set = uid_set(uids);
        // No literal cap below the session's: the ENVELOPE strings come as
        // literals of whatever size the sender chose, and one oversized
        // Subject must not stop the folder syncing. The command budget
        // (#1286) still bounds the whole answer.
        let done = self
            .run_command(
                "UID",
                &[
                    Arg::Raw("FETCH"),
                    Arg::Str(set.as_bytes()),
                    Arg::Raw(HEADER_ITEMS),
                ],
            )
            .await?;
        expect_ok(&done)?;
        let mut out = FetchedHeaders::default();
        // Sets, not scans: a server may answer with 100,000 responses (#1285).
        let wanted: HashSet<u32> = uids.iter().copied().collect();
        // Where each UID's message is in `out.messages`.
        let mut taken: HashMap<u32, usize> = HashMap::new();
        // UIDs in `out.skipped`, to drop one when a good copy turns up.
        let mut skipped: HashSet<u32> = HashSet::new();
        // UIDs that got a copy carrying header items.
        let mut answered: HashSet<u32> = HashSet::new();
        for untagged in done.untagged {
            match untagged {
                Untagged::Fetch(data) => match data.uid {
                    // Only messages we asked for, each once. A server can
                    // answer one message in several FETCH responses, such
                    // as a flag change before the full one (RFC 9051
                    // §7.5.2, #1396), so later copies are merged in.
                    Some(uid) if wanted.contains(&uid) => {
                        // A copy with only flags (a QRESYNC server's
                        // unsolicited `* 13 FETCH (UID 43 FLAGS ..)`) isn't
                        // the answer we asked for: it neither clears a
                        // malformed one nor hides one that follows.
                        let good = answers_headers(&data);
                        match taken.get(&uid) {
                            Some(&at) => {
                                if let Some(kept) = out.messages.get_mut(at) {
                                    merge_fetch(kept, *data);
                                }
                            }
                            None => {
                                taken.insert(uid, out.messages.len());
                                out.messages.push(*data);
                            }
                        }
                        if good {
                            answered.insert(uid);
                            // A malformed copy came first: this one is good.
                            if skipped.remove(&uid) {
                                out.skipped.retain(|s| *s != Some(uid));
                            }
                        }
                    }
                    Some(_) => {}
                    // An unsolicited response without a UID and without any
                    // header item, such as `* 3 FETCH (FLAGS (\Seen))` from
                    // a server without QRESYNC (RFC 7162 §3.2.4), answers
                    // nothing we asked for (#1401). One with header items
                    // did answer us, and we can't tell which message.
                    None if answers_headers(&data) => out.skipped.push(None),
                    None => {}
                },
                // A good copy of the UID, before or after, outweighs this
                // one; a UID we didn't ask for isn't reported (#1401).
                Untagged::FetchMalformed { uid: Some(uid) } => {
                    if wanted.contains(&uid) && !answered.contains(&uid) && skipped.insert(uid) {
                        out.skipped.push(Some(uid));
                    }
                }
                Untagged::FetchMalformed { uid: None } => out.skipped.push(None),
                _ => {}
            }
        }
        Ok(out)
    }

    /// `UID FETCH <uid> BODY.PEEK[]`: the whole raw message, without
    /// setting `\Seen`. `None` if the server returned no such message;
    /// [`ImapError::NoBody`] if it answered for the message without a body.
    pub async fn uid_fetch_body(&mut self, uid: u32) -> Result<Option<Vec<u8>>, ImapError> {
        let set = uid.to_string();
        let done = self
            .run_command(
                "UID",
                &[
                    Arg::Raw("FETCH"),
                    Arg::Str(set.as_bytes()),
                    Arg::Raw("(UID BODY.PEEK[])"),
                ],
            )
            .await?;
        expect_ok(&done)?;
        // A FETCH for the UID, even an unreadable one, says the message is
        // there: without a body in any of them, that is [`ImapError::NoBody`],
        // not a message that is gone (#2466). Unless the same answer then
        // expunges it (`EXPUNGE` of its number, or `VANISHED` of its UID):
        // then it is gone after all (#2466 self-review).
        let mut answered: Option<u32> = None;
        let mut malformed = false;
        for response in done.untagged {
            match response {
                Untagged::Fetch(data) if data.uid == Some(uid) => {
                    if let Some(body) = data.body {
                        return Ok(Some(body));
                    }
                    answered = Some(data.seq);
                }
                Untagged::FetchMalformed { uid: Some(u) } if u == uid => malformed = true,
                Untagged::Expunge(n) => match answered {
                    Some(seq) if n == seq => {
                        answered = None;
                        malformed = false;
                    }
                    // A message before it went: its number moves down
                    // (RFC 9051 §7.5.1).
                    Some(seq) if n < seq => answered = Some(seq - 1),
                    _ => {}
                },
                Untagged::Vanished { uids, .. }
                    if uids.iter().any(|&(low, high)| (low..=high).contains(&uid)) =>
                {
                    answered = None;
                    malformed = false;
                }
                // A VANISHED line that can't be read (#3193) may or may not
                // name this UID: an answered message stays answered, so the
                // caller gets `NoBody` and asks again, never "gone".
                _ => {}
            }
        }
        if answered.is_some() || malformed {
            Err(ImapError::NoBody)
        } else {
            Ok(None)
        }
    }

    /// `UID FETCH <uids> (UID RFC822.SIZE BODY.PEEK[]<0.n>)` for downloading
    /// bodies ahead of time (M4-25): whole raw messages without setting
    /// `\Seen`, at most [`PREFETCH_MAX_OCTETS`] each. The partial fetch
    /// (RFC 9051 §6.4.5, `<origin.octets>`) asks for one octet more than
    /// the limit, so a longer message shows up as too long instead of
    /// being cut off. Only complete bodies come back: one longer than the
    /// limit, or whose length is not the `RFC822.SIZE` the server sent with
    /// it, is left out, as are UIDs not asked for and repeats.
    pub async fn uid_fetch_complete_bodies(
        &mut self,
        uids: &[u32],
    ) -> Result<Vec<(u32, Vec<u8>)>, ImapError> {
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let set = uid_set(uids);
        let done = match self
            .run_capped(
                "UID",
                &[
                    Arg::Raw("FETCH"),
                    Arg::Str(set.as_bytes()),
                    Arg::Raw(PREFETCH_ITEMS),
                ],
                PREFETCH_MAX_LITERAL,
            )
            .await
        {
            // Over a limit: a body far over the partial the server was
            // asked for (it ignored it), the command budget, or the
            // response count. Nothing of the batch is returned, as for any
            // body over the limit, so the caller counts the batch as tried
            // instead of asking for it again. The rest of the answer was
            // read past, so the session can go on; if that failed, the
            // error is returned and the batch isn't counted as tried
            // (#1285 review).
            // A data line over the line cap was read past too (#1751).
            Err(ImapError::ResponseTooLarge | ImapError::LineTooLong) if !self.is_poisoned() => {
                tracing::warn!(
                    batch = uids.len(),
                    "prefetch answer over a limit; batch skipped"
                );
                return Ok(Vec::new());
            }
            done => done?,
        };
        expect_ok(&done)?;
        Ok(complete_bodies(done.untagged, uids, PREFETCH_MAX_OCTETS))
    }
}

/// The complete bodies among `untagged` for the asked-for `uids`, each UID
/// once: a body longer than `limit`, or whose length isn't the
/// `RFC822.SIZE` sent with it, was cut off and is left out.
fn complete_bodies(untagged: Vec<Untagged>, uids: &[u32], limit: u32) -> Vec<(u32, Vec<u8>)> {
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    let mut out: Vec<(u32, Vec<u8>)> = Vec::new();
    // Sets, not scans: a server may answer with 100,000 responses (#1285).
    let wanted: HashSet<u32> = uids.iter().copied().collect();
    let mut taken: HashSet<u32> = HashSet::new();
    for response in untagged {
        let Untagged::Fetch(data) = response else {
            continue;
        };
        let (Some(uid), Some(body)) = (data.uid, data.body) else {
            continue;
        };
        let complete = body.len() <= limit
            && data
                .size
                .is_none_or(|size| u64::try_from(body.len()).is_ok_and(|len| len == size));
        if complete && wanted.contains(&uid) && taken.insert(uid) {
            out.push((uid, body));
        }
    }
    out
}

/// The largest message [`Session::uid_fetch_complete_bodies`] returns: 1 MiB.
pub const PREFETCH_MAX_OCTETS: u32 = 1_048_576;

/// The largest literal [`Session::uid_fetch_complete_bodies`] reads (#1286):
/// the partial fetch's `PREFETCH_MAX_OCTETS + 1`, and 64 KiB for any header
/// literal around it. A server answering with more is refused at the
/// framer, before the literal is buffered.
const PREFETCH_MAX_LITERAL: usize = PREFETCH_MAX_OCTETS as usize + 1 + 64 * 1024;

/// The items for [`Session::uid_fetch_complete_bodies`]; the partial length
/// is `PREFETCH_MAX_OCTETS + 1` (an `Arg::Raw` has to be a fixed string).
const PREFETCH_ITEMS: &str = "(UID RFC822.SIZE BODY.PEEK[]<0.1048577>)";

/// The most of one text part [`Session::uid_fetch_text_parts`] asks for:
/// 256 KiB of it as sent, still in its transfer encoding (#2052).
pub const TEXT_PART_MAX_OCTETS: u32 = 262_144;

/// The largest literal [`Session::uid_fetch_text_parts`] reads: the
/// partial fetch's [`TEXT_PART_MAX_OCTETS`] and 64 KiB more, for a server
/// that sends a little over what it was asked for. One far over that is
/// refused at the framer, before the literal is buffered.
const TEXT_PART_MAX_LITERAL: usize = TEXT_PART_MAX_OCTETS as usize + 64 * 1024;

/// What [`Session::uid_fetch_text_parts`] got for one message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartText {
    /// The part's first octets, at most [`TEXT_PART_MAX_OCTETS`], still in
    /// its transfer encoding. `cut` when the part may go on past them.
    Text {
        /// The octets.
        bytes: Vec<u8>,
        /// Whether the part may be longer than `bytes`.
        cut: bool,
    },
    /// The server refused this message alone (`NO`), or answered with
    /// more than the limit: asking again won't help.
    Refused,
    /// The server refused every message of the command, together and one
    /// at a time: the fault is likely the server's, so the message is asked
    /// for again in a later run.
    Later,
}

impl Session {
    /// `UID FETCH <uids> (UID BODY.PEEK[<part>]<0.262144>)` (RFC 9051
    /// §6.4.5) for indexing the text of messages never downloaded (#2052):
    /// the first [`TEXT_PART_MAX_OCTETS`] of each one's text part, without
    /// setting `\Seen` and without its other parts. `wanted` holds each
    /// message's UID and part number ([`crate::TextPart::section`]); one
    /// command is sent per part number.
    ///
    /// A message the server didn't answer for (it's gone, or its part is
    /// `NIL`) is left out. A command the server refuses (`NO`, `BAD`), or
    /// whose answer is over a limit, is asked again one message at a time:
    /// a message refused alone is [`PartText::Refused`], unless every one
    /// was, which says more about the server than the messages: then each
    /// is [`PartText::Later`]. A refusal the server calls temporary (RFC
    /// 5530 §3: `[UNAVAILABLE]`, `[SERVERBUG]` and the like) ends the call
    /// with [`ImapError::CommandFailed`], as does any other error, so no
    /// message is marked for an outage.
    pub async fn uid_fetch_text_parts(
        &mut self,
        wanted: &[(u32, String)],
    ) -> Result<Vec<(u32, PartText)>, ImapError> {
        let mut groups: std::collections::BTreeMap<&str, Vec<u32>> =
            std::collections::BTreeMap::new();
        for (uid, section) in wanted {
            groups.entry(section.as_str()).or_default().push(*uid);
        }
        let mut out: Vec<(u32, PartText)> = Vec::new();
        let mut taken: HashSet<u32> = HashSet::new();
        for (section, uids) in groups {
            let got = match self.uid_fetch_text_batch(&uids, section).await? {
                Answer::Got(got) => got,
                Answer::Refused => {
                    if let [uid] = uids.as_slice() {
                        tracing::warn!(uid, "text part refused or over the limit");
                        vec![(*uid, PartText::Refused)]
                    } else {
                        // Refused or over a limit together: one at a time,
                        // so one bad message doesn't keep the others from
                        // being read.
                        let mut got = Vec::new();
                        let mut refused = Vec::new();
                        for uid in uids {
                            match self.uid_fetch_text_batch(&[uid], section).await? {
                                Answer::Got(one) => got.extend(one),
                                Answer::Refused => refused.push(uid),
                            }
                        }
                        let alone = if got.is_empty() {
                            tracing::warn!("every text part refused; asked again later");
                            PartText::Later
                        } else {
                            PartText::Refused
                        };
                        for uid in refused {
                            if alone == PartText::Refused {
                                tracing::warn!(uid, "text part refused or over the limit");
                            }
                            got.push((uid, alone.clone()));
                        }
                        got
                    }
                }
            };
            for (uid, text) in got {
                if taken.insert(uid) {
                    out.push((uid, text));
                }
            }
        }
        Ok(out)
    }

    /// One `UID FETCH` of [`Session::uid_fetch_text_parts`]: part `section`
    /// of each of `uids`.
    async fn uid_fetch_text_batch(
        &mut self,
        uids: &[u32],
        section: &str,
    ) -> Result<Answer, ImapError> {
        let valid = !section.is_empty()
            && section
                .split('.')
                .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if uids.is_empty() || !valid {
            return Err(ImapError::InvalidInput);
        }
        let set = uid_set(uids);
        let items = format!("(UID BODY.PEEK[{section}]<0.{TEXT_PART_MAX_OCTETS}>)");
        let done = match self
            .run_capped(
                "UID",
                &[
                    Arg::Raw("FETCH"),
                    Arg::Str(set.as_bytes()),
                    Arg::Built(&items),
                ],
                TEXT_PART_MAX_LITERAL,
            )
            .await
        {
            Ok(done) => done,
            // An answer over a limit that was read past: the session goes
            // on, and one message at a time can single it out.
            Err(ImapError::ResponseTooLarge | ImapError::LineTooLong) if !self.is_poisoned() => {
                return Ok(Answer::Refused);
            }
            Err(e) => return Err(e),
        };
        if refused_for_now(&done) {
            return Err(ImapError::CommandFailed);
        }
        if expect_ok(&done).is_err() {
            return Ok(Answer::Refused);
        }
        let limit = usize::try_from(TEXT_PART_MAX_OCTETS).unwrap_or(usize::MAX);
        let wanted: HashSet<u32> = uids.iter().copied().collect();
        let mut taken: HashSet<u32> = HashSet::new();
        let mut out = Vec::new();
        for response in done.untagged {
            let Untagged::Fetch(data) = response else {
                continue;
            };
            let (Some(uid), Some((number, mut bytes))) = (data.uid, data.part_body) else {
                continue;
            };
            if number != section || !wanted.contains(&uid) || !taken.insert(uid) {
                continue;
            }
            // A server that ignored the partial: only what was asked for.
            let cut = bytes.len() >= limit;
            bytes.truncate(limit);
            out.push((uid, PartText::Text { bytes, cut }));
        }
        Ok(Answer::Got(out))
    }
}

/// How the server answered one text part command.
enum Answer {
    /// What it sent: the messages it answered for.
    Got(Vec<(u32, PartText)>),
    /// Refused (`NO` without a temporary code, `BAD`), or over a limit.
    Refused,
}

/// `text` as a number if it is `min` to `max` ASCII digits, with no sign.
fn digits(text: &str, min: usize, max: usize) -> Option<i64> {
    if !(min..=max).contains(&text.len()) || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Days in `month` (1–12) of `year`, Gregorian.
fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Parses `INTERNALDATE` (`24-Nov-2026 10:46:51 +0000`, RFC 9051 §9
/// `date-time`) to Unix seconds, UTC. Anything that isn't a real date in
/// that form gives `None`, and the caller falls back to the `Date` header.
pub fn parse_internal_date(text: &str) -> Option<i64> {
    let text = text.trim();
    let (date, rest) = text.split_once(' ')?;
    let (time, zone) = rest.split_once(' ')?;
    let mut d = date.split('-');
    // RFC 9051 §9: date-day-fixed = (SP DIGIT) / 2DIGIT; the space is
    // already trimmed.
    let day = digits(d.next()?, 1, 2)?;
    let month = match d.next()?.to_ascii_lowercase().as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    // RFC 9051 §9 `date-year` is 4DIGIT, so a sign, a fifth digit or a
    // short year is a broken server. Bounding it before the arithmetic
    // below keeps every step in range, as `search::query::parse_date` in
    // the core does (#410).
    let year = digits(d.next()?, 4, 4)?;
    if d.next().is_some() || !(1..=9999).contains(&year) {
        return None;
    }
    // time = 2DIGIT ":" 2DIGIT ":" 2DIGIT
    let mut t = time.split(':');
    let (h, m, s) = (
        digits(t.next()?, 2, 2)?,
        digits(t.next()?, 2, 2)?,
        digits(t.next()?, 2, 2)?,
    );
    if t.next().is_some() {
        return None;
    }
    // zone = ("+" / "-") 4DIGIT, hours then minutes.
    let zone = zone.trim();
    let sign = match zone.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let hhmm = zone.get(1..)?;
    if hhmm.len() != 4 {
        return None;
    }
    let (zone_h, zone_m) = (digits(hhmm.get(..2)?, 2, 2)?, digits(hhmm.get(2..)?, 2, 2)?);
    if zone_h > 23 || zone_m > 59 {
        return None;
    }
    let offset = sign * (zone_h * 3600 + zone_m * 60);
    // Seconds may be 60 for a leap second.
    if !(1..=days_in_month(year, month)).contains(&day)
        || !(0..24).contains(&h)
        || !(0..60).contains(&m)
        || !(0..61).contains(&s)
    {
        return None;
    }
    // Days since 1970-01-01 (days-from-civil, Howard Hinnant). The year is
    // bounded above, but each step is checked anyway, so a wider bound
    // later can't bring the overflow back (#410).
    let y = if month <= 2 {
        year.checked_sub(1)?
    } else {
        year
    };
    let era = y.div_euclid(400);
    let yoe = y.checked_sub(era.checked_mul(400)?)?;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe
        .checked_mul(365)?
        .checked_add(yoe / 4)?
        .checked_sub(yoe / 100)?
        .checked_add(doy)?;
    let days = era
        .checked_mul(146_097)?
        .checked_add(doe)?
        .checked_sub(719_468)?;
    days.checked_mul(86_400)?
        .checked_add(h * 3600 + m * 60 + s)?
        .checked_sub(offset)
}

/// Whether a FETCH response carries any of the items header sync asks for
/// besides the UID and FLAGS.
fn answers_headers(data: &FetchData) -> bool {
    data.envelope.is_some()
        || data.internal_date.is_some()
        || data.size.is_some()
        || data.header_fields.is_some()
        || data.has_attachment.is_some()
        || data.body.is_some()
}

/// UID ranges, merged, to count each UID once (#1345). A map from the
/// start of a range to its end, so `1:4294967295` is one entry, not 4 billion.
#[derive(Debug, Default)]
struct CountedRanges(std::collections::BTreeMap<u32, u32>);

impl CountedRanges {
    /// Adds the inclusive range `a..=b` (either order) and returns how many
    /// of its UIDs were not in the set before.
    fn add(&mut self, a: u32, b: u32) -> u64 {
        let (lo, hi) = (a.min(b), a.max(b));
        // The ranges that overlap or touch `lo..=hi`: from the last one
        // starting at or below `lo`, if it reaches `lo - 1`, up to `hi + 1`.
        let from = match self.0.range(..=lo).next_back() {
            Some((&start, &end)) if end.saturating_add(1) >= lo => start,
            _ => lo,
        };
        let near: Vec<(u32, u32)> = self
            .0
            .range(from..=hi.saturating_add(1))
            .map(|(&s, &e)| (s, e))
            .collect();
        let mut covered = 0u64;
        let (mut new_lo, mut new_hi) = (lo, hi);
        for (s, e) in near {
            self.0.remove(&s);
            new_lo = new_lo.min(s);
            new_hi = new_hi.max(e);
            let (from, to) = (s.max(lo), e.min(hi));
            if from <= to {
                covered = covered.saturating_add(u64::from(to) - u64::from(from) + 1);
            }
        }
        self.0.insert(new_lo, new_hi);
        (u64::from(hi) - u64::from(lo) + 1).saturating_sub(covered)
    }
}

/// The MODSEQ that goes with a message's flags after a later copy of its
/// FETCH data (RFC 7162 §3.1.4): a copy that carries FLAGS replaces the
/// flags and the mod-sequence together, so FLAGS without MODSEQ leave it
/// `None` (the old one described the old flags). A copy with MODSEQ but no
/// FLAGS only updates the mod-sequence: a server sends MODSEQ with every
/// FLAGS change, so such a copy reports another change and the kept flags
/// are still current. One with neither changes nothing. Header sync
/// ([`merge_fetch`]) and the flags path use this one rule (#1401).
pub(crate) fn next_modseq(
    kept: Option<u64>,
    later_has_flags: bool,
    later: Option<u64>,
) -> Option<u64> {
    if later_has_flags || later.is_some() {
        later
    } else {
        kept
    }
}

/// Merges a later FETCH response for the same message into `kept`
/// (#1396). `FLAGS` and `MODSEQ` are the message's state, so the later
/// copy's win, as a pair: later `FLAGS` without a `MODSEQ` leave none, as
/// the old one went with the old flags. Any other item fills one `kept`
/// doesn't have, and the first copy's stays when both have it, so a
/// repeat can't change a message already taken.
pub(crate) fn merge_fetch(kept: &mut FetchData, later: FetchData) {
    let FetchData {
        seq: _,
        uid: _,
        flags,
        internal_date,
        size,
        envelope,
        has_attachment,
        attachment_names,
        header_fields,
        body,
        text_part,
        part_body,
        modseq,
    } = later;
    kept.modseq = next_modseq(kept.modseq, flags.is_some(), modseq);
    if flags.is_some() {
        kept.flags = flags;
    }
    kept.internal_date = kept.internal_date.take().or(internal_date);
    kept.size = kept.size.or(size);
    kept.envelope = kept.envelope.take().or(envelope);
    kept.has_attachment = kept.has_attachment.or(has_attachment);
    kept.attachment_names = kept.attachment_names.take().or(attachment_names);
    kept.header_fields = kept.header_fields.take().or(header_fields);
    kept.body = kept.body.take().or(body);
    kept.text_part = kept.text_part.take().or(text_part);
    kept.part_body = kept.part_body.take().or(part_body);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_date_parses() {
        assert_eq!(parse_internal_date("01-Jan-1970 00:00:00 +0000"), Some(0));
        assert_eq!(
            parse_internal_date("24-Nov-2026 10:46:51 +0000"),
            Some(1_795_517_211)
        );
        assert_eq!(parse_internal_date(" 1-Jan-1970 01:00:00 +0100"), Some(0));
        assert_eq!(parse_internal_date("garbage"), None);
        assert_eq!(parse_internal_date("32-Jan-2026 00:00:00 +0000"), None);
        assert_eq!(parse_internal_date("01-Foo-2026 00:00:00 +0000"), None);
    }

    /// #410: a server can send any year. Out-of-range years give `None`
    /// instead of overflowing (a panic in debug builds, a garbage date in
    /// release); years 1 and 9999 still parse.
    #[test]
    fn internal_date_with_an_out_of_range_year_is_none_not_a_panic() {
        for text in [
            "01-Jan-9223372036854775807 00:00:00 +0000",
            "01-Mar-99999999999999999 00:00:00 +0000",
            "01-Jan--9223372036854775808 00:00:00 +0000",
            "01-Mar--1 00:00:00 +0000",
            "01-Jan-0 00:00:00 +0000",
            "01-Jan-0000 00:00:00 +0000",
            "01-Jan-10000 00:00:00 +0000",
            "31-Dec-99999999999999 23:59:60 -2359",
        ] {
            assert_eq!(parse_internal_date(text), None, "{text}");
        }
        assert_eq!(
            parse_internal_date("01-Jan-0001 00:00:00 +0000"),
            Some(-62_135_596_800)
        );
        assert_eq!(
            parse_internal_date("31-Dec-9999 23:59:59 +0000"),
            Some(253_402_300_799)
        );
    }

    /// #415 review: dates that aren't real, or aren't in the RFC 9051 §9
    /// form, give `None` instead of a shifted date.
    #[test]
    fn internal_date_must_be_a_real_date_in_rfc_form() {
        for text in [
            // A day past the month's end used to roll into the next month.
            "31-Feb-2026 00:00:00 +0000",
            "29-Feb-2025 00:00:00 +0000",
            "31-Apr-2026 00:00:00 +0000",
            "29-Feb-1900 00:00:00 +0000",
            // Zone hours over 23 or minutes over 59 used to be applied.
            "01-Jan-2026 00:00:00 -9999",
            "01-Jan-2026 00:00:00 +0060",
            "01-Jan-2026 00:00:00 +2400",
            "01-Jan-2026 00:00:00 +00:0",
            // date-year is 4DIGIT; time fields are 2DIGIT.
            "01-Jan-+2026 00:00:00 +0000",
            "01-Jan-02026 00:00:00 +0000",
            "01-Jan-7 00:00:00 +0000",
            "01-Jan-2026 1:00:00 +0000",
            "01-Jan-2026 +1:00:00 +0000",
            "+1-Jan-2026 00:00:00 +0000",
            "001-Jan-2026 00:00:00 +0000",
            // Nothing may be left over.
            "01-Jan-2026-05 00:00:00 +0000",
            "01-Jan-2026 00:00:00:00 +0000",
            "01-Jan-2026 00:00:00 +0000 x",
        ] {
            assert_eq!(parse_internal_date(text), None, "{text}");
        }
        // Real dates at the edges still parse.
        assert_eq!(
            parse_internal_date("29-Feb-2024 00:00:00 +0000"),
            Some(1_709_164_800)
        );
        assert_eq!(
            parse_internal_date("29-Feb-2000 00:00:00 +0000"),
            Some(951_782_400)
        );
        assert_eq!(parse_internal_date("01-Jan-1970 23:59:00 +2358"), Some(60));
        assert_eq!(parse_internal_date("31-Dec-1969 23:59:60 +0000"), Some(0));
    }

    fn code(name: &str, args: Option<&str>) -> Untagged {
        Untagged::Condition {
            condition: crate::parser::Condition::Ok,
            text: crate::parser::RespText {
                code: Some(Code::Other {
                    name: name.into(),
                    args: args.map(Into::into),
                }),
                text: String::new(),
            },
        }
    }

    /// #1000 review: a server at its keyword limit lists every keyword in use
    /// and no `\*`; a colour keyword far down the list still counts as stored.
    #[test]
    fn a_long_permanentflags_list_is_read_whole() {
        let raw = include_bytes!("../../../../tests/fixtures/imap/select-keyword-limit.imap");
        let mut untagged = Vec::new();
        let mut rest: &[u8] = raw;
        while !rest.is_empty() {
            let (response, used) = crate::parser::parse_response(rest).expect("parses");
            if let crate::parser::Response::Untagged(u) = response {
                untagged.push(u);
            }
            rest = &rest[used..];
        }
        let info = select_info(&untagged).expect("info");
        assert!(!info.custom_keywords);
        assert_eq!(info.permanent_labels, [false, true, false, false, false]);
        assert!(info.keeps_keyword("$label2"));
        assert!(!info.keeps_keyword("$label1"));
    }

    /// #1496: a SELECT whose EXISTS number is too large to read (RFC 9051
    /// §9) leaves the count unknown, never a read 0 (`Exists(0)`); sync
    /// treats unknown like 0 and compares UIDs before deleting any.
    #[test]
    fn an_unreadable_exists_in_a_select_is_not_read_as_a_count() {
        let raw = include_bytes!("../../../../tests/fixtures/imap/select-exists-unreadable.imap");
        let mut untagged = Vec::new();
        let mut rest: &[u8] = raw;
        while !rest.is_empty() {
            let (response, used) = crate::parser::parse_response(rest).expect("parses");
            if let crate::parser::Response::Untagged(u) = response {
                untagged.push(u);
            }
            rest = rest.get(used..).unwrap_or_default();
        }
        assert!(!untagged.iter().any(|u| matches!(u, Untagged::Exists(_))));
        assert!(untagged.contains(&Untagged::Other {
            name: "EXISTS".into()
        }));
        let info = select_info(&untagged).expect("info");
        assert_eq!(info.exists, 0);
        assert_eq!(info.uidnext, 4392);
    }

    fn untagged_of(raw: &[u8]) -> Vec<Untagged> {
        let mut untagged = Vec::new();
        let mut rest = raw;
        while !rest.is_empty() {
            let (response, used) = crate::parser::parse_response(rest).expect("parses");
            if let crate::parser::Response::Untagged(u) = response {
                untagged.push(u);
            }
            rest = rest.get(used..).unwrap_or_default();
        }
        untagged
    }

    /// #1624: what a server sends before `OK [CLOSED]` is the old folder's
    /// (RFC 7162 §3.2.11); the new folder's count is the EXISTS after it, and
    /// its HIGHESTMODSEQ too, not the old folder's 3 and 90.
    #[test]
    fn select_info_reads_only_what_follows_closed() {
        let raw = include_bytes!("../../../../tests/fixtures/imap/select-after-closed.imap");
        let info = select_info(&untagged_of(raw)).expect("info");
        assert_eq!(info.exists, 5);
        assert!(info.exists_known);
        assert_eq!(info.uidvalidity, 3_857_529_046);
        assert_eq!(info.uidnext, 120);
        assert_eq!(info.highestmodseq, Some(4100));
    }

    /// #1624: RFC 9051 §7.4.1, each EXISTS is the size now, so the last wins,
    /// with or without `[CLOSED]`.
    #[test]
    fn select_info_takes_the_last_exists() {
        let raw = b"* 3 EXISTS\r\n* 4 EXISTS\r\n* OK [UIDVALIDITY 7] x\r\n* OK [UIDNEXT 9] x\r\n";
        assert_eq!(select_info(&untagged_of(raw)).expect("info").exists, 4);
        // A last EXISTS too large to read leaves the count unknown, never
        // the smaller one before it (#1496).
        let raw = b"* 5 EXISTS\r\n* 4294967296 EXISTS\r\n* OK [UIDVALIDITY 7] x\r\n\
                    * OK [UIDNEXT 9] x\r\n";
        let info = select_info(&untagged_of(raw)).expect("info");
        assert_eq!((info.exists, info.exists_known), (0, false));
    }

    /// #1993: `UIDVALIDITY 0` and `UIDNEXT 0` break RFC 9051 §9 (both are
    /// `nz-number`), but they are read, not refused: refusing them would
    /// fail the folder at every SELECT. The sync never takes QRESYNC with a
    /// zero UIDVALIDITY instead.
    #[test]
    fn select_info_accepts_a_zero_uidvalidity_and_uidnext() {
        let raw = b"* 3 EXISTS\r\n* OK [UIDVALIDITY 0] x\r\n* OK [UIDNEXT 5] x\r\n";
        let info = select_info(&untagged_of(raw)).expect("info");
        assert_eq!((info.uidvalidity, info.uidnext), (0, 5));
        let raw = b"* 3 EXISTS\r\n* OK [UIDVALIDITY 7] x\r\n* OK [UIDNEXT 0] x\r\n";
        let info = select_info(&untagged_of(raw)).expect("info");
        assert_eq!((info.uidvalidity, info.uidnext), (7, 0));
    }

    /// #1624 tricky inputs: two `[CLOSED]` (the last one counts), any case,
    /// only on an untagged OK, and `[CLOSED]` after the new folder's
    /// UIDVALIDITY fails rather than falling back to the whole list.
    #[test]
    fn select_info_closed_edge_cases() {
        let tail = "* 6 EXISTS\r\n* OK [UIDVALIDITY 7] x\r\n* OK [UIDNEXT 9] x\r\n";
        let twice = format!(
            "* 1 EXISTS\r\n* OK [CLOSED] a\r\n* 2 EXISTS\r\n* OK [UIDVALIDITY 1] x\r\n\
             * OK [UIDNEXT 2] x\r\n* OK [CLOSED] b\r\n{tail}"
        );
        let info = select_info(&untagged_of(twice.as_bytes())).expect("info");
        assert_eq!((info.exists, info.uidvalidity, info.uidnext), (6, 7, 9));
        let lower = format!("* 1 EXISTS\r\n* OK [closed] done\r\n{tail}");
        let info = select_info(&untagged_of(lower.as_bytes())).expect("info");
        assert_eq!(info.exists, 6);
        // On NO or BAD it is not the marker: every response counts, and the
        // last EXISTS wins.
        for status in ["NO", "BAD"] {
            let raw = format!("{tail}* {status} [CLOSED] x\r\n* 8 EXISTS\r\n");
            let info = select_info(&untagged_of(raw.as_bytes())).expect("info");
            assert_eq!((info.exists, info.uidvalidity), (8, 7), "{status}");
        }
        let late =
            "* 6 EXISTS\r\n* OK [UIDVALIDITY 7] x\r\n* OK [UIDNEXT 9] x\r\n* OK [CLOSED] x\r\n";
        assert!(matches!(
            select_info(&untagged_of(late.as_bytes())),
            Err(ImapError::Protocol)
        ));
    }

    /// #1624 with #1496: the old folder's readable EXISTS never stands in for
    /// the new folder's unreadable one.
    #[test]
    fn an_old_folders_exists_is_not_the_count_when_the_new_one_is_unreadable() {
        let raw = b"* 3 EXISTS\r\n* OK [CLOSED] x\r\n* 4294967296 EXISTS\r\n\
            * OK [UIDVALIDITY 7] x\r\n* OK [UIDNEXT 9] x\r\n";
        let info = select_info(&untagged_of(raw)).expect("info");
        assert_eq!(info.exists, 0);
        assert!(!info.exists_known);
    }

    #[test]
    fn permanentflags_decides_custom_keywords() {
        let base = || vec![code("UIDVALIDITY", Some("7")), code("UIDNEXT", Some("9"))];
        let with = |flags: &str| {
            let mut u = base();
            u.push(code("PERMANENTFLAGS", Some(flags)));
            select_info(&u).expect("info").custom_keywords
        };
        assert!(with("(\\Seen \\Flagged \\*)"));
        assert!(with("(\\*)"));
        assert!(!with("(\\Seen \\Flagged \\Deleted)"));
        assert!(!with("()"));
        // #1000, #1039: which colour keywords are stored for good.
        let listed = |flags: &str| {
            let mut u = base();
            u.push(code("PERMANENTFLAGS", Some(flags)));
            select_info(&u).expect("info")
        };
        assert_eq!(
            listed("(\\Seen $Label1 $junk)").permanent_labels,
            [true, false, false, false, false]
        );
        assert!(listed("(\\Seen $LABEL2)").permanent_labels[1], "any case");
        assert_eq!(
            listed("(\\Seen \\Flagged \\*)").permanent_labels,
            [false; 5]
        );
        assert!(
            listed("(\\Seen \\Flagged \\*)").keeps_keyword("$label4"),
            "\\* keeps all five"
        );
        assert!(!listed("($label0 $label6 $label10 $labelx)").keeps_keyword("$label1"));
        // #1112 review: another atom with the same number isn't the label.
        assert!(!listed("($label02 $label+1 $label0003)").keeps_keyword("$label2"));
        assert!(!listed("($label02 $label+1)").keeps_keyword("$label1"));
        // #1039: a listed `$label3` after 5,000 other keywords isn't cut off.
        let junk: Vec<String> = (0..5000).map(|i| format!("$kw{i}")).collect();
        let long = format!("({} $label3)", junk.join(" "));
        assert!(listed(&long).keeps_keyword("$label3"));
        // Missing: every flag can be changed permanently (RFC 9051 §7.1).
        assert!(select_info(&base()).expect("info").custom_keywords);
    }

    #[test]
    fn only_complete_asked_for_bodies_are_kept() {
        let fetch = |uid: u32, size: Option<u64>, len: usize| {
            Untagged::Fetch(Box::new(FetchData {
                uid: Some(uid),
                size,
                body: Some(vec![b'x'; len]),
                ..FetchData::default()
            }))
        };
        let got = complete_bodies(
            vec![
                // Fine: at the limit, size matches.
                fetch(1, Some(10), 10),
                // Cut off by the partial fetch: one octet over the limit.
                fetch(2, Some(50), 11),
                // Shorter than its RFC822.SIZE: incomplete.
                fetch(3, Some(9), 5),
                // No RFC822.SIZE sent: judged by the limit only.
                fetch(4, None, 3),
                // Not asked for.
                fetch(9, Some(1), 1),
                // A repeat of uid 1.
                fetch(1, Some(2), 2),
                // No body at all.
                Untagged::Fetch(Box::new(FetchData {
                    uid: Some(5),
                    ..FetchData::default()
                })),
            ],
            &[1, 2, 3, 4, 5],
            10,
        );
        let uids: Vec<(u32, usize)> = got.iter().map(|(u, b)| (*u, b.len())).collect();
        assert_eq!(uids, [(1, 10), (4, 3)]);
    }

    /// #2278: a body from origin 500 whose length matches `RFC822.SIZE`
    /// is a fragment, never stored as the message.
    #[test]
    fn a_body_from_a_non_zero_origin_is_not_kept() {
        let parsed = |line: &[u8]| match crate::parser::parse_response(line) {
            Ok((crate::parser::Response::Untagged(u), _)) => u,
            other => panic!("not untagged: {other:?}"),
        };
        let got = complete_bodies(
            vec![
                parsed(b"* 1 FETCH (UID 7 RFC822.SIZE 3 BODY[]<500> {3}\r\nabc)\r\n"),
                parsed(b"* 2 FETCH (UID 8 RFC822.SIZE 3 BODY[]<0> {3}\r\nabc)\r\n"),
            ],
            &[7, 8],
            10,
        );
        assert_eq!(got, [(8, b"abc".to_vec())]);
    }

    /// #1285: many bodies and repeats are picked out in linear time. The
    /// old scans took about 5×10⁹ comparisons here, minutes in debug.
    #[test]
    fn many_bodies_and_repeats_are_kept_once_quickly() {
        let n: u32 = 99_999;
        let fetch = |uid: u32, len: usize| {
            Untagged::Fetch(Box::new(FetchData {
                uid: Some(uid),
                body: Some(vec![b'x'; len]),
                ..FetchData::default()
            }))
        };
        // Each UID twice, the first copy one byte long, the repeat two; and
        // UIDs not asked for, never kept.
        let mut untagged: Vec<Untagged> = (1..=n).map(|uid| fetch(uid, 1)).collect();
        untagged.extend((1..=n).map(|uid| fetch(uid, 2)));
        untagged.extend((n + 1..=n + 1000).map(|uid| fetch(uid, 1)));
        let uids: Vec<u32> = (1..=n).collect();
        let started = std::time::Instant::now();
        let got = complete_bodies(untagged, &uids, 10);
        assert!(started.elapsed() < std::time::Duration::from_secs(30));
        assert_eq!(got.len(), 99_999);
        assert!(
            got.iter().all(|(_, body)| body.len() == 1),
            "the first copy wins"
        );
        assert!(got.iter().map(|(u, _)| *u).eq(1..=n));
    }

    #[test]
    fn prefetch_items_ask_for_one_octet_over_the_limit() {
        let wanted = format!("BODY.PEEK[]<0.{}>", PREFETCH_MAX_OCTETS + 1);
        assert!(PREFETCH_ITEMS.contains(&wanted));
    }

    #[test]
    fn the_list_fetch_items_are_separated_by_single_spaces() {
        // RFC 9051 §9: list items are separated by one SP; a strict server
        // answers BAD to anything else (#950 review).
        assert_eq!(
            HEADER_ITEMS,
            concat!(
                "(UID FLAGS INTERNALDATE RFC822.SIZE ENVELOPE BODYSTRUCTURE ",
                "BODY.PEEK[HEADER.FIELDS (REFERENCES IN-REPLY-TO LIST-UNSUBSCRIBE ",
                "LIST-UNSUBSCRIBE-POST LIST-ID X-PRIORITY IMPORTANCE PRIORITY)])"
            )
        );
        assert!(!HEADER_ITEMS.contains("  "), "{HEADER_ITEMS}");
    }

    /// #1345: `(ranges added in order, UIDs newly counted by each)`. Each UID
    /// counts once, ranges may repeat, overlap, nest, touch or be reversed,
    /// and the whole UID space is one entry.
    #[test]
    fn counted_ranges_count_each_uid_once() {
        type Case = (&'static [(u32, u32)], &'static [u64]);
        let cases: [Case; 9] = [
            (&[(5, 5), (5, 5), (5, 5), (5, 5)], &[1, 0, 0, 0]),
            (&[(1, 100), (50, 100)], &[100, 0]),
            (&[(100, 50)], &[51]),
            (&[(1, 5), (6, 10)], &[5, 5]),
            (&[(1, 10), (3, 4)], &[10, 0]),
            (&[(3, 4), (1, 10)], &[2, 8]),
            (&[(1, 3), (10, 12), (2, 11)], &[3, 3, 6]),
            (&[(1, u32::MAX), (1, u32::MAX)], &[4_294_967_295, 0]),
            (
                &[(u32::MAX, u32::MAX), (0, 0), (0, u32::MAX)],
                &[1, 1, 4_294_967_294],
            ),
        ];
        for (ranges, expected) in cases {
            let mut set = CountedRanges::default();
            let got: Vec<u64> = ranges.iter().map(|(a, b)| set.add(*a, *b)).collect();
            assert_eq!(got, expected, "{ranges:?}");
        }
    }

    #[test]
    fn counted_ranges_stay_merged() {
        let mut set = CountedRanges::default();
        for uid in (1..=99_999).step_by(2) {
            set.add(uid, uid);
        }
        assert_eq!(set.0.len(), 50_000);
        // One range over all of them merges them into one entry.
        assert_eq!(set.add(1, 100_000), 100_000 - 50_000);
        assert_eq!(set.0.len(), 1);
    }

    #[test]
    fn uid_sets_are_comma_lists() {
        assert_eq!(uid_set(&[5, 3, 9]), "5,3,9");
    }
}
