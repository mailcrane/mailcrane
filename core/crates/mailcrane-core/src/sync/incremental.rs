//! Incremental sync: after the first sync, bring a folder up to date
//! cheaply, deletions included.
//!
//! Strategies, best first, picked by what the server supports:
//!
//! 1. **QRESYNC** (RFC 7162 §3.2): one `SELECT` with the last known
//!    `UIDVALIDITY`, `HIGHESTMODSEQ` and stored UID range returns the
//!    changed flags and the expunged UIDs (§3.2.5).
//! 2. **CONDSTORE** (RFC 7162 §3.1): `UID FETCH <stored range> (FLAGS)
//!    (CHANGEDSINCE <modseq>)` for flag changes (§3.1.4), and `UID SEARCH`
//!    over the stored range to find deletions.
//! 3. **Neither**: `UID FETCH <stored range> (FLAGS)`, comparing UIDs and
//!    flags with the store.
//!
//! Each then fetches headers for UIDs above the highest stored one,
//! oldest first, so a failure leaves no gap. `HIGHESTMODSEQ` is saved only
//! after every change up to it is stored, or owed a re-read (`flags_owed`:
//! a change held back for a queued action, or an unreadable response; #971),
//! RFC 7162 §3.1.2.1: a failure part way means the next sync asks for the
//! same changes again. A
//! `NOMODSEQ` answer (§3.1.2.2) or a `HIGHESTMODSEQ` lower than the stored
//! one (the server lost its mod-sequences) falls back to strategy 3 for
//! that folder.

use super::convert::remote_flags;
use super::initial::{FolderSyncer, SyncError};
use crate::events::{CoreEvent, FolderId};
use mailcrane_imap::{
    uid_run_sets, FetchedFlags, ImapError, QresyncParams, SelectInfo, SEARCH_WINDOW, UID_SET_BYTES,
};
use mailcrane_store::{OwedHeader, RemoteApplied, RemoteFlags, Store};
use std::collections::{BTreeMap, HashMap, HashSet};

/// How a folder was brought up to date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strategy {
    /// Nothing was stored yet, or the server renumbered the folder: the
    /// first-sync path ran instead.
    Initial,
    /// `SELECT ... (QRESYNC ...)` (RFC 7162 §3.2.5).
    Qresync,
    /// `CHANGEDSINCE` and `UID SEARCH` (RFC 7162 §3.1.4).
    Condstore,
    /// A full comparison of UIDs and flags.
    Compare,
    /// The folder can't be opened (`\Noselect`, e.g. Gmail's `[Gmail]`
    /// parent): nothing was sent to the server.
    NotSelectable,
}

/// What [`FolderSyncer::sync_changes`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncReport {
    /// The strategy used.
    pub strategy: Strategy,
    /// New messages stored.
    pub new: usize,
    /// Stored messages that were deleted or had their flags changed.
    pub changed: usize,
}

/// The stored UID range and what we know about the folder's state.
struct Cached {
    remote_name: String,
    uidvalidity: i64,
    modseq: Option<u64>,
    low: u32,
    high: u32,
    /// The `UIDNEXT` stored at the last sync: every UID below it was scanned.
    uidnext: Option<u32>,
}

/// Stored UIDs that fall in any of the inclusive `ranges`, in stored order.
///
/// The server decides how many ranges there are (#1328: VANISHED lines are
/// not capped), so they are sorted and merged once and each stored UID is
/// binary-searched: (stored + ranges) × log ranges, not stored × ranges.
fn in_ranges(stored: &[u32], ranges: &[(u32, u32)]) -> Vec<u32> {
    let mut sorted: Vec<(u32, u32)> = ranges.iter().map(|&(a, b)| (a.min(b), a.max(b))).collect();
    sorted.sort_unstable();
    let mut merged: Vec<(u32, u32)> = Vec::with_capacity(sorted.len());
    for (low, high) in sorted {
        match merged.last_mut() {
            // Overlapping or touching: `saturating_add` keeps `u32::MAX` safe.
            Some(last) if low <= last.1.saturating_add(1) => last.1 = last.1.max(high),
            _ => merged.push((low, high)),
        }
    }
    stored
        .iter()
        .copied()
        .filter(|&uid| {
            // The last merged range starting at or below `uid`, if any.
            let after = merged.partition_point(|&(low, _)| low <= uid);
            after
                .checked_sub(1)
                .and_then(|i| merged.get(i))
                .is_some_and(|&(_, high)| high >= uid)
        })
        .collect()
}

/// `fetched` with only the replies about `stored` UIDs (#2683): a second
/// guard after the session's own filter, so a server that answers about a
/// UID it wasn't asked for never creates a row, a store UPDATE or a debt. A
/// skip without a UID is kept: it could be any message.
fn only_stored(mut fetched: FetchedFlags, stored: &[u32]) -> FetchedFlags {
    let stored: HashSet<u32> = stored.iter().copied().collect();
    fetched.updates.retain(|u| stored.contains(&u.uid));
    fetched
        .skipped
        .retain(|uid| uid.is_none_or(|uid| stored.contains(&uid)));
    fetched
}

fn to_rows(fetched: &FetchedFlags, high: u32) -> Vec<RemoteFlags> {
    fetched
        .updates
        .iter()
        // Above `high` are new messages, stored with their headers.
        .filter(|u| u.uid <= high)
        .map(|u| remote_flags(u.uid, &u.flags))
        .collect()
}

/// What a `SELECT` says that a sync must catch up with: new mail (`EXISTS`,
/// `UIDNEXT`), other changes (`HIGHESTMODSEQ`) or renumbering (`UIDVALIDITY`).
fn state(info: mailcrane_imap::SelectInfo) -> (u32, u32, u32, Option<u64>) {
    (
        info.uidvalidity,
        info.uidnext,
        info.exists,
        info.highestmodseq,
    )
}

/// Whether a `SELECT`'s answer shows changes after the stored sync state
/// (#1154 review): another `UIDVALIDITY` or `UIDNEXT`, or a higher
/// `HIGHESTMODSEQ` when both are known.
pub(super) fn moved_on(
    info: &mailcrane_imap::SelectInfo,
    stored: &mailcrane_store::NewFolder,
) -> bool {
    let uidvalidity = stored.uidvalidity.and_then(|v| u32::try_from(v).ok());
    let uidnext = stored.uidnext.and_then(|v| u32::try_from(v).ok());
    let modseq = stored.highestmodseq.and_then(|v| u64::try_from(v).ok());
    uidvalidity != Some(info.uidvalidity)
        || uidnext != Some(info.uidnext)
        || matches!((info.highestmodseq, modseq), (Some(now), Some(then)) if now > then)
}

pub(super) fn log_skipped(fetched: &FetchedFlags) {
    for uid in &fetched.skipped {
        // Only the UID is logged, never what the server sent.
        tracing::warn!(uid = ?uid, "skipped an unreadable flags response");
    }
}

impl FolderSyncer<'_> {
    /// Brings a folder that was synced before up to date: new messages,
    /// flag changes made elsewhere and expunged messages, using the best
    /// strategy the server supports. A folder with nothing stored yet, or
    /// whose `UIDVALIDITY` changed, gets a first sync instead. On failure
    /// everything already stored is kept, and a `SyncError` event is sent.
    pub async fn sync_changes(&mut self, folder: FolderId) -> Result<SyncReport, SyncError> {
        let result = self.sync_changes_inner(folder).await;
        self.report(result)
    }

    /// [`Self::sync_strategy`], then the flags owed for held-back changes
    /// (#708, #961), while the folder is still selected.
    /// Every path that syncs a folder's changes comes through here: IDLE's
    /// inbox, a refresh and background sync (#841 review).
    pub(super) async fn sync_changes_inner(
        &mut self,
        folder: FolderId,
    ) -> Result<SyncReport, SyncError> {
        // After an update to the header parser, placeholders are owed again
        // (#3222). Best effort: a failure leaves the step due next sync.
        if let Err(e) = self
            .store
            .reowe_placeholders_once(self.config.header_parser_revision, unix_now())
        {
            tracing::warn!(error = %e, "placeholders not owed a re-read yet");
        }
        // Owed before this sync: one this sync's own read just owed isn't
        // read again in the same sync (#3214).
        let owed_before = self.store.headers_owed_due(
            folder,
            unix_now(),
            self.header_retry_gap_secs(),
            HEADERS_OWED_PER_SYNC,
        )?;
        let mut report = self.sync_strategy(folder).await?;
        // Not selected (not selectable): nothing to read the owed flags from.
        if report.strategy != Strategy::NotSelectable {
            // Best effort: what isn't read now stays owed for the next sync.
            match self.pay_owed_flags(folder).await {
                Ok(n) => report.changed = report.changed.saturating_add(n),
                Err(e) => tracing::warn!(folder = folder.0, error = %e, "owed flags not read yet"),
            }
            // Also after an Initial sync: a folder whose only messages were
            // unreadable stores nothing, so it syncs as Initial every time and
            // `fill_newest` leaves its owed UIDs to this (#3214 self-review).
            // A renumbering cleared the table, so nothing stale is paid.
            // Best effort too: a failed read leaves them owed, with no
            // attempt counted.
            match self.pay_owed_headers(folder, &owed_before).await {
                Ok(n) => report.new = report.new.saturating_add(n),
                Err(e) => {
                    tracing::warn!(folder = folder.0, error = %e, "owed headers not read yet")
                }
            }
            let before = self.session.selected_info();
            self.reconcile_kept_colours(folder).await;
            // #1154 review: a shared copy's other folder is read through `in_folder`,
            // which selects this one again. That SELECT can report mail that came after
            // the changes above were read, so the folder is synced once more then.
            let after = self.session.selected_info();
            // An error here is the sync's own (what the first pass stored stands), so the
            // caller sees a broken connection at once.
            if after.is_some() && after.map(state) != before.map(state) {
                let again = self.sync_strategy(folder).await?;
                report.new = report.new.saturating_add(again.new);
                report.changed = report.changed.saturating_add(again.changed);
            }
        }
        Ok(report)
    }

    /// Drops the colours kept on this device that the server proved it keeps
    /// for good (#1023, #1112). Best effort: a copy left now is looked at again
    /// on the next sync.
    pub(super) async fn reconcile_kept_colours(&mut self, folder: FolderId) {
        if let Err(e) = self.reconcile_kept_colours_inner(folder).await {
            tracing::warn!(folder = folder.0, error = %e, "kept colours not reconciled yet");
        }
    }

    /// The proof (#1112, spec on #1023), for each copy a sync of `folder` may prove:
    /// - P2: the connection that kept it has ended (an unknown one, from before 0038, counts as
    ///   ended, but is never proof by itself);
    /// - P3: nothing is queued or owed for it (left out by the store);
    /// - P1 and P4: this connection's own `UID FETCH (FLAGS)` of every row of the copy, here and
    ///   in the other folders a shared copy is in, lists the label. The mirror is never proof: an
    ///   add writes it before the server answers.
    async fn reconcile_kept_colours_inner(&mut self, folder: FolderId) -> Result<(), SyncError> {
        let me = self.session.id();
        // P2, as #1129 corrects it: the server has surely ended the session that kept the copy
        // (a clean LOGOUT, or 30 minutes after a drop: RFC 9051 §5.4), never this one.
        let now = std::time::Instant::now() + self.config.session_clock_ahead;
        // #1129 nit 5: a copy not proven is tried again only once another session has ended
        // since its last try, so a server without `\*` isn't asked on every sync and IDLE wake.
        let epoch = self.session.sessions_ended(now);
        let candidates: Vec<_> = self
            .store
            .kept_colour_candidates(folder)?
            .into_iter()
            .filter(|c| unproven_at(self.store, c) != Some(epoch))
            .filter(|c| match c.kept_session {
                // Kept before 0038: by an earlier run of the app.
                None => mailcrane_imap::earlier_run_ended(now),
                Some(k) => {
                    let k = u64::try_from(k).unwrap_or(u64::MAX);
                    k != me && mailcrane_imap::session_ended(k, now)
                }
            })
            .collect();
        if candidates.is_empty() {
            return Ok(());
        }
        let mut wanted: BTreeMap<FolderId, Vec<u32>> = BTreeMap::new();
        for c in &candidates {
            for row in &c.rows {
                wanted.entry(row.folder).or_default().push(row.uid);
            }
        }
        // The flags this connection reads now, by (folder, UID). This folder first, while it's
        // selected; another folder is selected only for a shared copy's other rows, through
        // `in_folder`, which selects this one again on every exit, error or not (#1129), so the
        // sync that called this never goes on in another folder.
        let mut read: HashMap<(FolderId, u32), Vec<String>> = HashMap::new();
        // Folders renumbered since they were stored (#1154 review 6): nothing was read there, and
        // their next sync makes the rows readable, so a copy with a row there isn't backed off.
        // A folder that's gone or refuses SELECT is backed off like any unproven copy, until
        // another session ends, rather than selected on every sync (round 3).
        let mut unread: HashSet<FolderId> = HashSet::new();
        let order: Vec<FolderId> = std::iter::once(folder)
            .chain(wanted.keys().copied().filter(|f| *f != folder))
            .collect();
        for f in order {
            let Some(uids) = wanted.get(&f) else { continue };
            let mut uids = uids.clone();
            uids.sort_unstable();
            uids.dedup();
            if f == folder {
                for (uid, flags) in read_flags(self.session, &uids).await? {
                    read.insert((f, uid), flags);
                }
                continue;
            }
            let Some(row) = self.store.get_folder(f)? else {
                continue;
            };
            let stored = row.details.uidvalidity.and_then(|v| u32::try_from(v).ok());
            let fetched = self
                .session
                .in_folder(&row.details.remote_name, async |s, info| {
                    // Renumbered since: its UIDs mean other messages, so nothing there proves
                    // anything.
                    if Some(info.uidvalidity) != stored {
                        return Ok::<_, SyncError>(None);
                    }
                    read_flags(s, &uids).await.map(Some)
                })
                .await;
            let fetched = match fetched {
                Ok(fetched) => fetched,
                // Back in this folder (in_folder came back): that folder's rows stay unread, so
                // no copy with a row there is proven now, and the others go on.
                Err(e) if self.check_selected(folder).is_ok() => {
                    tracing::warn!(folder = f.0, error = %e, "kept colours not read there now");
                    continue;
                }
                // Not back: nothing more runs on this session.
                Err(e) => return Err(e),
            };
            let Some(fetched) = fetched else {
                unread.insert(f);
                continue;
            };
            for (uid, flags) in fetched {
                read.insert((f, uid), flags);
            }
        }
        for c in &candidates {
            let proven = c.rows.iter().all(|row| {
                read.get(&(row.folder, row.uid)).is_some_and(|flags| {
                    flags
                        .iter()
                        .any(|k| k.eq_ignore_ascii_case(c.label.keyword()))
                })
            });
            if proven {
                // Skipped if anything changed since it was read (#1129 item 4).
                self.store.drop_kept_colour(c)?;
            } else if !c.rows.iter().any(|row| unread.contains(&row.folder)) {
                note_unproven(self.store, c, epoch);
            }
        }
        Ok(())
    }

    /// When a header read that gave no row may be tried again (unix
    /// seconds): `SyncConfig::header_retry_gap` from now.
    pub(super) fn header_retry_at(&self) -> i64 {
        unix_now().saturating_add(self.header_retry_gap_secs())
    }

    /// `SyncConfig::header_retry_gap` in seconds.
    fn header_retry_gap_secs(&self) -> i64 {
        i64::try_from(self.config.header_retry_gap.as_secs()).unwrap_or(i64::MAX)
    }

    /// Reads again the headers owed in `snapshot` (taken before this sync,
    /// due by then) that are still owed (#3214). A row read at last is
    /// stored and paid; a UID the server no longer has (missing from a
    /// complete answer) isn't owed any more; one still unreadable has one
    /// more attempt counted and waits `SyncConfig::header_retry_gap`
    /// before the next, and at [`MAX_HEADER_ATTEMPTS`] a placeholder row
    /// takes its place, so the message is listed rather than lost. A UID
    /// the read never asked for (its cap on answers over the limit) counts
    /// nothing. When an answer came without its UID, the UIDs it may belong
    /// to are asked for one at a time, so each answer is known to be its
    /// own (#3219 review); one the server refuses (`NO`/`BAD`) counts an
    /// attempt. Any other `Err` (the connection failing) counts no attempt
    /// for that UID or those after it, but what was already learned is kept
    /// before it is returned. Returns how many rows were stored.
    async fn pay_owed_headers(
        &mut self,
        folder: FolderId,
        snapshot: &[OwedHeader],
    ) -> Result<usize, SyncError> {
        if snapshot.is_empty() {
            return Ok(0);
        }
        // What the session answers is stored as this folder's: a reconnect
        // or another SELECT since the sync's own reads must not (#1129).
        self.check_selected(folder)?;
        // Still owed: this sync may have read some, or cleared them all.
        let now_owed: HashMap<u32, OwedHeader> = self
            .store
            .headers_owed(folder, usize::MAX)?
            .into_iter()
            .map(|o| (o.uid, o))
            .collect();
        let owed: Vec<OwedHeader> = snapshot
            .iter()
            .filter_map(|o| now_owed.get(&o.uid).copied())
            .collect();
        let mut stored = 0usize;
        for by_search in [false, true] {
            let mut uids: Vec<u32> = owed
                .iter()
                .filter(|o| o.by_search == by_search)
                .map(|o| o.uid)
                .collect();
            if uids.is_empty() {
                continue;
            }
            uids.sort_unstable();
            let read = self.fetch_header_batch(folder, &uids, by_search).await?;
            stored = stored.saturating_add(read.stored.len());
            let read_now: HashSet<u32> = read.stored.iter().copied().collect();
            let mut gone = Vec::new();
            let mut unreadable = Vec::new();
            let mut unsettled = Vec::new();
            for uid in uids.into_iter().filter(|uid| !read_now.contains(uid)) {
                if read.unasked.contains(&uid) {
                    // Never asked for: still owed, nothing counted.
                } else if read.answered.contains(&uid) {
                    unreadable.push(uid);
                } else if read.complete {
                    // An OK UID FETCH that didn't list it: expunged.
                    gone.push(uid);
                } else {
                    // An answer without its UID may be this one.
                    unsettled.push(uid);
                }
            }
            // Asked for alone, a UID's answer is its own whether it carries
            // the UID or not; otherwise a server that always leaves the UID
            // out would keep these owed for good (#3219 review).
            let mut failed = None;
            for uid in unsettled {
                let one = match self.fetch_header_batch(folder, &[uid], by_search).await {
                    Ok(one) => one,
                    // Refused for this UID alone: an attempt like any other,
                    // or a server that always refuses it keeps it owed for
                    // good (#3219 review).
                    Err(SyncError::Imap(ImapError::CommandFailed)) => {
                        unreadable.push(uid);
                        continue;
                    }
                    Err(e) => {
                        failed = Some(e);
                        break;
                    }
                };
                if one.stored.contains(&uid) {
                    stored = stored.saturating_add(1);
                } else if one.unasked.contains(&uid) {
                    // Not asked after all: nothing known.
                } else if one.answered.contains(&uid) || !one.complete {
                    unreadable.push(uid);
                } else {
                    gone.push(uid);
                }
            }
            self.store.drop_headers_owed(folder, &gone)?;
            let counted =
                self.store
                    .headers_still_unreadable(folder, &unreadable, self.header_retry_at())?;
            let mut last: Vec<u32> = Vec::new();
            for (uid, attempts) in counted {
                // By UID only, never what the server sent (AGENTS.md §4.4).
                tracing::warn!(
                    folder = folder.0,
                    uid,
                    attempts,
                    "owed headers still unreadable"
                );
                if attempts >= MAX_HEADER_ATTEMPTS {
                    last.push(uid);
                }
            }
            if !last.is_empty() {
                let placed = self
                    .store
                    .store_unreadable_placeholders(folder, &last, unix_now())?;
                if !placed.is_empty() {
                    stored = stored.saturating_add(placed.len());
                    // Its flags are read like a search row's: unread only if
                    // the server says so. A failed read owes them, so the
                    // next sync reads them whatever its strategy.
                    if let Err(e) = self.refresh_flags_of(folder, &placed).await {
                        tracing::warn!(folder = folder.0, error = %e, "placeholder flags not read yet");
                        let ids: Vec<_> = self
                            .store
                            .message_ids_for_uids(folder, &placed)?
                            .into_iter()
                            .map(|(_, id)| id)
                            .collect();
                        self.store.owe_flags(&ids)?;
                    }
                    self.listener
                        .on_event(CoreEvent::MessagesChanged { folder_id: folder });
                }
            }
            if let Some(e) = failed {
                return Err(e);
            }
        }
        Ok(stored)
    }

    /// Re-reads the flags of `folder`'s owed messages that nothing is queued
    /// on any more, stores the server's, and forgets the debt (#708, #961).
    async fn pay_owed_flags(&mut self, folder: FolderId) -> Result<usize, SyncError> {
        let ready = self.store.flags_owed_ready(folder)?;
        if ready.is_empty() {
            return Ok(0);
        }
        let uids: Vec<u32> = ready.iter().map(|(_, uid)| *uid).collect();
        // Only the owed UIDs, never one range over everything between two
        // far-apart UIDs (#612, #841 review), and as UID sets of up to
        // OWED_PER_FETCH, not one command per run: since #961 every held change
        // is owed, so after a long offline replay hundreds of scattered UIDs
        // can be owed at once (#965 review).
        let fetched = self.fetch_flags_of(&uids).await?;
        let wanted: HashSet<u32> = uids.iter().copied().collect();
        let rows: Vec<RemoteFlags> = to_rows(&fetched, u32::MAX)
            .into_iter()
            .filter(|row| wanted.contains(&row.uid))
            .collect();
        let read: HashSet<u32> = rows.iter().map(|row| row.uid).collect();
        let applied = self.apply(folder, &[], &rows)?;
        // Paid only when its flags were read and stored: a UID skipped or not
        // returned stays owed (#841 review), and so does one a new action holds.
        let paid: Vec<_> = ready
            .iter()
            .filter(|(id, uid)| read.contains(uid) && !applied.held_ids.contains(id))
            .map(|(id, _)| *id)
            .collect();
        self.store.flags_paid(&paid)?;
        // A message whose response can never be read stays owed and is asked
        // for again each sync (#1052 review): say so, by UID only (AGENTS.md §4.4).
        for (_, uid) in ready
            .iter()
            .filter(|(id, uid)| !read.contains(uid) && !applied.held_ids.contains(id))
        {
            tracing::warn!(
                folder = folder.0,
                uid,
                "owed flags still unreadable; asked for again next sync"
            );
        }
        Ok(applied.changed)
    }

    /// The flags of `uids` in the selected folder, as UID sets of up to [`OWED_PER_FETCH`], never
    /// one range across far-apart UIDs (#612, #965 review). Shared by the owed re-reads and the
    /// pre-search refresh (#1117 review).
    async fn fetch_flags_of(&mut self, uids: &[u32]) -> Result<FetchedFlags, SyncError> {
        let mut sorted = uids.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let mut fetched = FetchedFlags::default();
        for chunk in sorted.chunks(OWED_PER_FETCH) {
            let part = self.session.uid_fetch_flags_of(chunk).await?;
            fetched.updates.extend(part.updates);
            fetched.skipped.extend(part.skipped);
        }
        Ok(fetched)
    }

    /// Reads the flags of `folder`'s stored messages `uids` again and stores the server's, through
    /// the normal flag path (#1059): a change held back for a queued action stays as it is here
    /// and is owed (#632, #961). In UID sets of up to [`OWED_PER_FETCH`], never one range across
    /// far-apart UIDs (#612). Returns how many messages changed.
    pub(super) async fn refresh_flags_of(
        &mut self,
        folder: FolderId,
        uids: &[u32],
    ) -> Result<usize, SyncError> {
        if uids.is_empty() {
            return Ok(0);
        }
        let fetched = self.fetch_flags_of(uids).await?;
        log_skipped(&fetched);
        let wanted: HashSet<u32> = uids.iter().copied().collect();
        let rows: Vec<RemoteFlags> = to_rows(&fetched, u32::MAX)
            .into_iter()
            .filter(|row| wanted.contains(&row.uid))
            .collect();
        let applied = self.apply(folder, &[], &rows)?;
        if !applied.held_ids.is_empty() {
            self.store.owe_flags(&applied.held_ids)?;
        }
        Ok(applied.changed)
    }

    /// Owes a re-read (`flags_owed`) to every message whose change this sync couldn't take
    /// (#961, #971): one held back for a queued action, or a stored one whose FETCH response
    /// couldn't be read (`skipped` with a UID up to `high`). The debt is paid once nothing is
    /// queued on the message, in this sync or a later one, so the cursor never has to wait for
    /// these and a mod-sequence reset can't hide them (RFC 7162 §3.1.2.1). A skipped UID above
    /// `high` is new this sync and `fetch_new` reads it with its flags. Returns whether a skipped
    /// response had no UID: it could be any message, so nothing can be owed, and the caller
    /// stores no modseq, so the next sync compares everything.
    fn owe_untaken(
        &self,
        folder: FolderId,
        applied: &RemoteApplied,
        skipped: &[Option<u32>],
        high: u32,
    ) -> Result<bool, SyncError> {
        let mut owed = applied.held_ids.clone();
        for uid in skipped.iter().flatten().filter(|uid| **uid <= high) {
            if let Some(id) = self.store.message_at(folder, *uid)? {
                owed.push(id);
            }
        }
        if !owed.is_empty() {
            self.store.owe_flags(&owed)?;
        }
        Ok(skipped.contains(&None))
    }

    /// [`Self::strategy`], then records the sync as of its start, which ages out orphan
    /// colour hides (#1261): what the folder read can be older than the sync's end.
    async fn sync_strategy(&mut self, folder: FolderId) -> Result<SyncReport, SyncError> {
        let started = unix_now();
        // Boxed: the strategies' future is large, and nesting it here would grow every
        // caller's stack frame.
        let report = Box::pin(self.strategy(folder)).await?;
        // Best effort: the folder's changes are stored, and the next sync ages them again.
        if report.strategy != Strategy::NotSelectable {
            if let Err(e) = self.store.folder_synced_at(folder, started) {
                tracing::warn!(folder = folder.0, error = %e, "orphan colour hides not aged yet");
            }
        }
        Ok(report)
    }

    async fn strategy(&mut self, folder: FolderId) -> Result<SyncReport, SyncError> {
        if !self.selectable(folder)? {
            return Ok(SyncReport {
                strategy: Strategy::NotSelectable,
                new: 0,
                changed: 0,
            });
        }
        let Some(cached) = self.cached(folder)? else {
            let (_, info, _) = self.select(folder).await?;
            return self.initial(folder, &info).await;
        };

        if let Some(modseq) = cached.modseq {
            // RFC 7162 §3.2.5: QRESYNC needs the folder's UIDVALIDITY, an
            // `nz-number` (RFC 9051 §9). A server that sent 0 gets a plain
            // SELECT, so the folder keeps syncing without QRESYNC (#1993).
            let uidvalidity = u32::try_from(cached.uidvalidity).ok().filter(|v| *v != 0);
            if let Some(uidvalidity) = uidvalidity.filter(|_| self.session.supports_qresync()) {
                if self.session.enable_qresync().await? {
                    return self.qresync(folder, &cached, uidvalidity, modseq).await;
                }
            }
        }

        let info = self.session.select(&cached.remote_name).await?;
        if self
            .reset_if_renumbered(folder, Some(cached.uidvalidity), &info)
            .await?
        {
            return self.initial(folder, &info).await;
        }
        match (cached.modseq, info.highestmodseq) {
            (Some(modseq), Some(highest))
                if self.session.supports_condstore() && highest >= modseq =>
            {
                self.condstore(folder, &cached, &info, modseq, highest)
                    .await
            }
            _ => self.compare(folder, &cached, &info).await,
        }
    }

    /// The folder's stored state, or `None` if it has never been synced or
    /// has no messages stored.
    fn cached(&self, folder: FolderId) -> Result<Option<Cached>, SyncError> {
        let row = self
            .store
            .get_folder(folder)?
            .ok_or(SyncError::UnknownFolder)?;
        let (Some(uidvalidity), Some(low), Some(high)) = (
            row.details.uidvalidity,
            self.store.oldest_uid(folder)?,
            self.store.newest_uid(folder)?,
        ) else {
            return Ok(None);
        };
        Ok(Some(Cached {
            remote_name: row.details.remote_name,
            uidvalidity,
            modseq: row
                .details
                .highestmodseq
                .and_then(|m| u64::try_from(m).ok())
                .filter(|m| *m > 0),
            low,
            high,
            uidnext: row.details.uidnext.and_then(|v| u32::try_from(v).ok()),
        }))
    }

    async fn initial(
        &mut self,
        folder: FolderId,
        info: &SelectInfo,
    ) -> Result<SyncReport, SyncError> {
        let new = self.fill_newest(folder, info).await?;
        // Record where the folder stands: an emptied store has no other
        // cursor, and a stale lowered `UIDNEXT` would show `moved_on` on
        // every re-select (#1506 review).
        // Not `HIGHESTMODSEQ`: the flags of what was stored are as of this
        // FETCH, and the first incremental sync reads them again.
        self.save_state(folder, info, None, None, None)?;
        Ok(SyncReport {
            strategy: Strategy::Initial,
            new,
            changed: 0,
        })
    }

    /// Strategy 1 (RFC 7162 §3.2.5).
    async fn qresync(
        &mut self,
        folder: FolderId,
        cached: &Cached,
        uidvalidity: u32,
        modseq: u64,
    ) -> Result<SyncReport, SyncError> {
        let params = QresyncParams {
            uidvalidity,
            modseq,
            known_uids: Some((cached.low, cached.high)),
        };
        let answer = match self
            .session
            .select_qresync(&cached.remote_name, params)
            .await
        {
            Ok(answer) => answer,
            // RFC 7162 §3.2.5: every change since `modseq` comes in this one answer,
            // which can't be asked for in windows. Over the per-command caps
            // (a bulk flag change over a big folder), the same SELECT would
            // fail on every sync, so the stored mod-sequence is forgotten: the
            // next sync compares in windows (`fetch_flags_windowed`), stores a
            // fresh one, and the one after that uses QRESYNC again. Another
            // bulk change later means the same cycle: one failed sync, then a
            // compare (#1510). A timeout counts too: on a slow link, reading
            // such an answer (or past it) outlasts `command_timeout` every
            // time. A timeout for another reason costs one compare, which
            // the pool's retry on a new connection runs at once. One line over
            // the line cap counts too: RFC 7162 §3.2.10 sets no length for
            // `VANISHED (EARLIER)`, so a folder with many non-adjacent expunges
            // sends the same too-long line on every sync (#1752). Only this
            // answer: a later step over a cap keeps the mod-sequence, since
            // its changes are already applied or owed and its own commands
            // are windowed.
            Err(
                e @ (ImapError::ResponseTooLarge | ImapError::LineTooLong | ImapError::Timeout),
            ) => {
                // A store write, so it holds even if the connection is gone.
                if let Err(forget) = self.store.forget_folder_modseq(folder) {
                    tracing::warn!(folder = folder.0, error = %forget, "mod-sequence not forgotten");
                }
                return Err(SyncError::Imap(e));
            }
            Err(e) => return Err(e.into()),
        };
        // §3.2.5.2: with another UIDVALIDITY the server sent no changes.
        if self
            .reset_if_renumbered(folder, Some(cached.uidvalidity), &answer.info)
            .await?
        {
            return self.initial(folder, &answer.info).await;
        }
        // A VANISHED line that couldn't be read (#3193): some UIDs went, but
        // not which, so even the readable lines are not the whole list.
        // Applying them alone would keep expunged mail; compare everything.
        if answer.vanished_unreadable {
            return self.compare(folder, cached, &answer.info).await;
        }
        let highest = match answer.info.highestmodseq {
            Some(highest) if highest >= modseq => highest,
            // §3.1.2.2 NOMODSEQ, or the server's mod-sequences went back:
            // the answer cannot be trusted, so compare everything.
            _ => return self.compare(folder, cached, &answer.info).await,
        };
        log_skipped(&answer.changed);
        let stored = self.store.list_uids(folder)?;
        let expunged = in_ranges(&stored, &answer.vanished);
        let rows = to_rows(&answer.changed, cached.high);
        let applied = self.apply(folder, &expunged, &rows)?;
        let changed = applied.changed;
        // What this sync couldn't take is owed at once (#971), before anything
        // else can fail (#1052 review), so the cursor moves on. A response
        // without a UID leaves nothing to owe: the old modseq is kept, so the
        // same changes are asked for again, and VANISHED still applies.
        let unknown = self.owe_untaken(folder, &applied, &answer.changed.skipped, cached.high)?;
        let (new, resume) = self.fetch_new(folder, cached, &answer.info).await?;
        self.save_state(
            folder,
            &answer.info,
            Some(if unknown { modseq } else { highest }),
            resume,
            cached.uidnext,
        )?;
        Ok(SyncReport {
            strategy: Strategy::Qresync,
            new,
            changed,
        })
    }

    /// Strategy 2 (RFC 7162 §3.1.4).
    async fn condstore(
        &mut self,
        folder: FolderId,
        cached: &Cached,
        info: &SelectInfo,
        modseq: u64,
        highest: u64,
    ) -> Result<SyncReport, SyncError> {
        // A count of 0 (or none the server sent, or none we could read) over
        // stored mail isn't evidence about any one UID: the scan below would
        // find nothing and delete every stored message (#1496). `compare`
        // deletes only UIDs that a complete `UID FETCH` answer leaves out,
        // so a folder really emptied still empties.
        if info.exists == 0 {
            return self.compare(folder, cached, info).await;
        }
        let stored = self.store.list_uids(folder)?;
        // An unchanged HIGHESTMODSEQ means no flag changed (§3.1.2.1). Read in windows, as the
        // compare does: one answer for a bulk change over a big folder could pass the per-command
        // item cap, fail every run and never save the new HIGHESTMODSEQ (#1497).
        let fetched = if highest == modseq {
            FetchedFlags::default()
        } else {
            self.fetch_flags_windowed(&stored, Some(modseq)).await?
        };
        log_skipped(&fetched);
        // The cap on windows grows with the UIDs the stored mail spans, so a
        // real folder of any size is checked to its end; a hostile `EXISTS`
        // costs at most what the stored UIDs allow (#2681, #2694 review).
        let scan = self
            .session
            .uid_search_newest_scan_held(
                info.exists,
                cached.low,
                cached.high,
                &[],
                usize::MAX,
                super::initial::uid_span(&[cached.low, cached.high]),
            )
            .await?;
        // A window with no answer (neither `* SEARCH` nor this command's
        // `* ESEARCH`), an empty answer where mail must be, or a scan
        // stopped at a cap (#2681) says nothing about what is
        // left: delete nothing rather than every stored message in it
        // (#1753).
        let expunged: Vec<u32> = if scan.unanswered {
            tracing::warn!("a UID SEARCH got no answer; no message is taken as expunged");
            Vec::new()
        } else {
            let present: HashSet<u32> = scan.uids.into_iter().collect();
            stored
                .into_iter()
                .filter(|uid| !present.contains(uid))
                .collect()
        };
        let rows = to_rows(&fetched, cached.high);
        let applied = self.apply(folder, &expunged, &rows)?;
        let changed = applied.changed;
        // As qresync: owed first, and the old modseq kept on a UID-less skip.
        let unknown = self.owe_untaken(folder, &applied, &fetched.skipped, cached.high)?;
        let (new, resume) = self.fetch_new(folder, cached, info).await?;
        self.save_state(
            folder,
            info,
            Some(if unknown { modseq } else { highest }),
            resume,
            cached.uidnext,
        )?;
        Ok(SyncReport {
            strategy: Strategy::Condstore,
            new,
            changed,
        })
    }

    /// Strategy 3: compare every stored UID and its flags.
    async fn compare(
        &mut self,
        folder: FolderId,
        cached: &Cached,
        info: &SelectInfo,
    ) -> Result<SyncReport, SyncError> {
        let stored = self.store.list_uids(folder)?;
        let fetched = self.fetch_flags_windowed(&stored, None).await?;
        log_skipped(&fetched);
        // A response without a UID could be any message: delete nothing
        // rather than delete one that still exists.
        let complete = !fetched.skipped.contains(&None);
        let expunged: Vec<u32> = if complete {
            let present: HashSet<u32> = fetched
                .updates
                .iter()
                .map(|u| u.uid)
                .chain(fetched.skipped.iter().flatten().copied())
                .collect();
            stored
                .into_iter()
                .filter(|uid| !present.contains(uid))
                .collect()
        } else {
            Vec::new()
        };
        let rows = to_rows(&fetched, cached.high);
        let applied = self.apply(folder, &expunged, &rows)?;
        let changed = applied.changed;
        // The flags were read after SELECT reported this HIGHESTMODSEQ, so
        // every change up to it is stored, or owed (#971): a held-back change
        // or an unreadable response for a stored UID, owed before anything
        // else can fail (#1052 review). A response without a UID leaves nothing
        // to owe: store none, and compare again next time.
        let unknown = self.owe_untaken(folder, &applied, &fetched.skipped, cached.high)?;
        let (new, resume) = self.fetch_new(folder, cached, info).await?;
        let highest = if unknown { None } else { info.highestmodseq };
        self.save_state(folder, info, highest, resume, cached.uidnext)?;
        Ok(SyncReport {
            strategy: Strategy::Compare,
            new,
            changed,
        })
    }

    /// The flags of every stored message, read at most [`SEARCH_WINDOW`]
    /// stored UIDs per `UID FETCH`, so a big folder never needs one over-long
    /// answer inside a single command timeout (as #282 did for `UID SEARCH`;
    /// #612 review). Each command names only stored UIDs, as runs in sets of at
    /// most [`UID_SET_BYTES`] bytes (`5,3000000:3001000`), never the range from one
    /// stored UID to another: the gap between two stored UIDs can hold
    /// millions of messages we don't store, and their replies would pass the
    /// per-command caps and stop the folder syncing (#2683). Every stored UID
    /// is asked about exactly once, and any command failing fails the whole
    /// read, so nothing is applied from a partial answer.
    async fn fetch_flags_windowed(
        &mut self,
        stored: &[u32],
        changed_since: Option<u64>,
    ) -> Result<FetchedFlags, SyncError> {
        let mut fetched = FetchedFlags::default();
        let window = usize::try_from(SEARCH_WINDOW).unwrap_or(usize::MAX);
        for set in uid_run_sets(stored, window, UID_SET_BYTES) {
            let part = self.session.uid_fetch_flags_in(&set, changed_since).await?;
            fetched.updates.extend(part.updates);
            fetched.skipped.extend(part.skipped);
        }
        Ok(only_stored(fetched, stored))
    }

    /// Writes deletions and flag changes in one store transaction.
    fn apply(
        &self,
        folder: FolderId,
        expunged: &[u32],
        rows: &[RemoteFlags],
    ) -> Result<RemoteApplied, SyncError> {
        if expunged.is_empty() && rows.is_empty() {
            return Ok(RemoteApplied::default());
        }
        self.check_selected(folder)?;
        let applied = self.store.apply_remote_changes(folder, expunged, rows)?;
        let changed = applied.changed;
        if applied.held_back > 0 {
            tracing::debug!(
                folder = folder.0,
                held_back = applied.held_back,
                "flag changes held back for queued actions"
            );
        }
        if changed > 0 {
            tracing::debug!(
                folder = folder.0,
                expunged = expunged.len(),
                changed,
                "applied server changes"
            );
            self.listener
                .on_event(CoreEvent::MessagesChanged { folder_id: folder });
        }
        Ok(applied)
    }

    /// Fetches headers for the messages from the stored `UIDNEXT` up that are
    /// not stored yet, oldest first. Also
    /// returns where the next sync resumes (as the `UIDNEXT` to store, see
    /// `save_state`) when the scan for a folder with no message count was cut
    /// short (#1506): the UIDs below that were all read, so nothing is
    /// skipped for good.
    async fn fetch_new(
        &mut self,
        folder: FolderId,
        cached: &Cached,
        info: &SelectInfo,
    ) -> Result<(usize, Option<u32>), SyncError> {
        let top = info.uidnext.saturating_sub(1);
        // Everything below the stored `UIDNEXT` was scanned before. A UID
        // stored above it (a refresh's newest after a cut-short scan, a
        // server search's match: #2516, #2624) says nothing of the UIDs
        // between, so the scan starts at the stored `UIDNEXT`, not above the
        // newest stored UID, and skips what is stored. A folder row from
        // before #1506 has no `UIDNEXT`: the newest stored UID is all there is.
        // Nor does one at or below the oldest stored UID (stored as a server
        // sent it before `save_state` stopped storing a lowered one, #2516
        // review): starting there would download every older message the
        // user never loaded. Nor one above the server's `UIDNEXT`, which a
        // real one never goes below: a server sent it too high once, and
        // starting there would skip the mail under it.
        let start = match cached.uidnext {
            Some(next) if next > cached.low && next <= info.uidnext => next,
            _ => cached.high.saturating_add(1),
        };
        if top < start || info.is_empty() {
            return Ok((0, None));
        }
        if info.exists_known {
            let scan = self
                .session
                // What it may pass grows with the UIDs it asks about, so a
                // big import above the stored mail is read in full (#2694
                // self-review).
                .uid_search_newest_scan_held(
                    info.exists,
                    start,
                    top,
                    &[],
                    usize::MAX,
                    super::initial::uid_span(&[start, top]),
                )
                .await?;
            // A window with no answer: what it holds is unknown, and the UIDs
            // found are above it; storing them alone would move the next
            // sync's start past it for good (#1923). The range is read with
            // `UID FETCH` instead (#1932), whose reply is reliable; if that
            // fails too, the sync fails and the stored `UIDNEXT` stays.
            let found = if scan.unanswered {
                self.fetched_uids(folder, start, top).await?
            } else {
                scan.uids
            };
            let mut uids = self.unstored(folder, found)?;
            // Oldest first, so an interrupted fetch leaves the rest above
            // what was stored.
            uids.reverse();
            return Ok((self.fetch_batches(folder, &uids).await?, None));
        }
        // No count: scan upward from the first unread UID, so a scan cut at
        // the window cap leaves the unscanned part above what is stored.
        // One stopped at a window with no answer resumes at that window's
        // bottom the same way (windows below it answered empty are
        // progress too); stopped at the first window, no progress was made,
        // so the range is read with `UID FETCH` instead (#1932; one that
        // fails too fails the sync, which is tried again, #1923).
        let scan = self.session.uid_scan_up(start, top).await?;
        if scan.unanswered && scan.next.is_none_or(|next| next <= start) {
            let found = self.fetched_uids(folder, start, top).await?;
            let uids = self.unstored(folder, found)?;
            return Ok((self.fetch_batches(folder, &uids).await?, None));
        }
        let uids = self.unstored(folder, scan.uids)?;
        Ok((self.fetch_batches(folder, &uids).await?, scan.next))
    }

    /// The UIDs in `start..=top`, newest first, read with `UID FETCH`
    /// (RFC 9051 §6.4.5) after a search of them got no answer (#1932). An OK
    /// `UID FETCH` reply is authoritative (RFC 9051 §6.4.9): a UID it does not
    /// list is not on the server, where a search with no answer says
    /// nothing. So the stored `UIDNEXT` then moves to the server's, as after
    /// an answered search. A response that could not be read (#2709) still
    /// names a message: one with its UID is fetched like the others, and one
    /// without a UID fails the sync, as a FETCH that fails does, so the
    /// stored `UIDNEXT` stays and the sync is tried again.
    async fn fetched_uids(
        &mut self,
        folder: FolderId,
        start: u32,
        top: u32,
    ) -> Result<Vec<u32>, SyncError> {
        tracing::warn!(
            folder = folder.0,
            "new-mail search got no answer; reading the UIDs with FETCH"
        );
        let fetched = self.session.uid_fetch_flags(start, top, None).await?;
        log_skipped(&fetched);
        if fetched.skipped.contains(&None) {
            return Err(SyncError::SearchUnanswered);
        }
        let mut uids: Vec<u32> = fetched
            .updates
            .iter()
            .map(|u| u.uid)
            .chain(fetched.skipped.iter().flatten().copied())
            .filter(|uid| (start..=top).contains(uid))
            .collect();
        uids.sort_unstable_by(|a, b| b.cmp(a));
        uids.dedup();
        Ok(uids)
    }

    /// `uids` without those already stored in the folder, in the same order:
    /// a scan from the stored `UIDNEXT` can pass over UIDs stored above it
    /// (#2516, #2624), and only the gap needs fetching.
    fn unstored(&self, folder: FolderId, uids: Vec<u32>) -> Result<Vec<u32>, SyncError> {
        if uids.is_empty() {
            return Ok(uids);
        }
        let stored: HashSet<u32> = self.store.list_uids(folder)?.into_iter().collect();
        Ok(uids
            .into_iter()
            .filter(|uid| !stored.contains(uid))
            .collect())
    }

    /// Records `UIDNEXT` and `HIGHESTMODSEQ`, after the changes are stored.
    /// With `resume` (the first UID the new-mail scan didn't reach), that is
    /// stored as `UIDNEXT` instead of the server's: the next sync goes on
    /// from there, and the re-select still shows `moved_on` (#1506).
    ///
    /// Without `resume`, a server `UIDNEXT` at or below the newest stored UID
    /// is not stored as sent (#2516 review): a real one is above every UID in
    /// the folder, so it is a server that lowered it, and once a server
    /// search has stored an old match the next scan could start far below the
    /// loaded mail and download everything between. `stored` (the `UIDNEXT`
    /// stored at the last sync, under the same `UIDVALIDITY`; `None` for a
    /// first sync) is kept then, or one above the newest stored UID when
    /// there is none. A `UIDNEXT` above the newest stored UID is stored as
    /// sent, even if lower than before, so one sent too high doesn't stick.
    fn save_state(
        &self,
        folder: FolderId,
        info: &SelectInfo,
        highestmodseq: Option<u64>,
        resume: Option<u32>,
        stored: Option<u32>,
    ) -> Result<(), SyncError> {
        let highestmodseq = highestmodseq.and_then(|m| i64::try_from(m).ok());
        let uidnext = match resume {
            Some(resume) => resume,
            None => match self.store.newest_uid(folder)? {
                Some(newest) if info.uidnext <= newest => info
                    .uidnext
                    .max(stored.unwrap_or_else(|| newest.saturating_add(1))),
                _ => info.uidnext,
            },
        };
        if !self
            .store
            .set_folder_sync_state(folder, i64::from(uidnext), highestmodseq)?
        {
            return Err(SyncError::UnknownFolder);
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "incremental_tests.rs"]
mod tests;

/// The most owed UIDs read in one `UID FETCH` (#965 review): a UID set of
/// this many stays well under the usual 8 KiB command-line limits.
pub(super) const OWED_PER_FETCH: usize = 500;

/// Completed reads of a message's headers that gave no row before a
/// placeholder row takes its place (#3214): a parser gap or a server that
/// sends a broken envelope gets two more syncs' tries, then the message is
/// at least listed.
pub(super) const MAX_HEADER_ATTEMPTS: u32 = 3;

/// Owed header reads tried per folder sync, newest first (#3214), so a
/// folder with many unreadable messages can't make every sync long.
pub(super) const HEADERS_OWED_PER_SYNC: usize = 50;

/// Syncs in a row that may keep JMAP's Email state behind a held-back change
/// before it moves on (#708). IMAP's cursor no longer waits: a held change is
/// owed a re-read instead (#971).
pub(super) const HOLD_SYNCS: u32 = 10;

/// How long a held-back change may keep the cursor behind, in seconds (#708).
pub(super) const HOLD_SECS: i64 = 86_400;

pub(super) fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Reads the flags of exactly `uids` in the folder selected now, OWED_PER_FETCH at a time.
async fn read_flags(
    session: &mut mailcrane_imap::Session,
    uids: &[u32],
) -> Result<Vec<(u32, Vec<String>)>, SyncError> {
    let mut out = Vec::new();
    for chunk in uids.chunks(OWED_PER_FETCH) {
        let fetched = session.uid_fetch_flags_of(chunk).await?;
        out.extend(fetched.updates.into_iter().map(|u| (u.uid, u.flags)));
    }
    Ok(out)
}

/// A kept copy, as the back-off knows it: the database (by [`Store::cache_scope`], so two
/// stores never mix: #1154 review 5; an in-memory store's scope is its own, a file's is its
/// path), account, Message-ID or row, label (#1129 nit 5).
type CopyKey = (String, i64, String, &'static str);

/// The copies a reconcile couldn't prove, with [`mailcrane_imap::Session::sessions_ended`] at the time.
/// In memory only: after a restart every copy is tried once more.
static UNPROVEN: std::sync::Mutex<Vec<(CopyKey, usize)>> = std::sync::Mutex::new(Vec::new());

/// At most this many copies are remembered; the oldest go first.
const UNPROVEN_MAX: usize = 4096;

fn copy_key(store: &Store, c: &mailcrane_store::KeptCandidate) -> CopyKey {
    let id = match &c.header {
        Some(h) => format!("h:{h}"),
        None => format!("m:{}", c.rows.first().map_or(0, |r| r.message_id.0)),
    };
    (
        store.cache_scope().to_owned(),
        c.account.0,
        id,
        c.label.keyword(),
    )
}

fn unproven_at(store: &Store, c: &mailcrane_store::KeptCandidate) -> Option<usize> {
    let key = copy_key(store, c);
    UNPROVEN
        .lock()
        .ok()?
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, e)| *e)
}

fn note_unproven(store: &Store, c: &mailcrane_store::KeptCandidate, epoch: usize) {
    let key = copy_key(store, c);
    if let Ok(mut all) = UNPROVEN.lock() {
        all.retain(|(k, _)| *k != key);
        if all.len() >= UNPROVEN_MAX {
            all.remove(0);
        }
        all.push((key, epoch));
    }
}
