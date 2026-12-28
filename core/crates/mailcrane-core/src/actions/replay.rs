//! Carrying queued actions out on the server.

use crate::events::{ActionKind, CoreEvent, EventListener, SyncErrorKind};
use crate::sync::{FolderSyncer, SyncConfig, SyncError};
use mailcrane_imap::{ChangeError, CopyUids, ImapError, Session, SystemFlag};
use mailcrane_store::{
    AccountId, DroppedOp, FolderId, HalfDoneMessage, HalfDoneOp, MessageId, OpId, OpKind, OpTarget,
    PendingOp, Store,
};
use std::collections::{HashMap, HashSet};

/// The first retry waits this long.
const FIRST_RETRY_SECS: i64 = 5;
/// Retries never wait longer than this.
const MAX_RETRY_SECS: i64 = 600;

/// Seconds to wait before the next try after `attempts` failed ones: 5 s,
/// doubling each time, at most 10 minutes.
pub fn backoff_secs(attempts: u32) -> i64 {
    let doublings = attempts.saturating_sub(1).min(16);
    FIRST_RETRY_SECS
        .saturating_mul(1_i64 << doublings)
        .min(MAX_RETRY_SECS)
}

/// What one [`replay`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ReplayReport {
    /// Actions now done on the server.
    pub done: usize,
    /// Actions the server refused for good (their local changes were
    /// undone), or dropped because the server renumbered their folder and
    /// not finished (#541).
    pub failed: usize,
    /// Actions still queued (not due yet, or deferred after a failure).
    pub remaining: usize,
    /// The destination folders of the moves done, each once, in the order
    /// first done (#1448): the caller syncs them, so the moved messages show,
    /// count and are found there before the user opens them.
    pub moved_into: Vec<FolderId>,
}

impl ReplayReport {
    /// Notes that `op` is done: a move's destination joins
    /// [`ReplayReport::moved_into`].
    pub fn note_done(&mut self, op: &PendingOp) {
        self.done = self.done.saturating_add(1);
        if let (OpKind::Move, Some(dest)) = (op.kind, op.dest_folder_id) {
            if !self.moved_into.contains(&dest) {
                self.moved_into.push(dest);
            }
        }
    }
}

/// How carrying out one action ended.
enum Outcome {
    /// Done. `expunged` says whether the messages are gone from their
    /// folder on the server, so their hidden local rows can go too.
    Done { expunged: bool },
    /// The server renumbered the folder (RFC 9051 §2.3.1.1): nothing was
    /// applied, and the folder must be reset with these values.
    Renumbered { uidvalidity: u32, uidnext: u32 },
    /// A colour flag the folder can't store for good: kept on this device
    /// only (#262 part A2), and said once per account. That's a folder without
    /// `\*` whose PERMANENTFLAGS doesn't list the keyword, where the server
    /// may keep it for the current session only (RFC 9051 §7.1; #1000).
    KeptLocal,
}

/// Replays the account's queued actions on `session`, oldest first, until
/// one fails for now or isn't due yet (later actions never overtake earlier
/// ones). Leaves no folder selected that the caller relies on: select again
/// afterwards. Errors only for a local database failure.
pub async fn replay(
    store: &Store,
    session: &mut Session,
    listener: &dyn EventListener,
    account: AccountId,
    now: i64,
) -> Result<ReplayReport, SyncError> {
    let ops = store.pending_ops(account)?;
    let mut report = ReplayReport::default();
    // Folders reset during this replay: their queued actions are gone.
    let mut reset: Vec<FolderId> = Vec::new();
    // Ops whose folder's SELECT was refused: the folder may be gone from the
    // server. The folder list is read once, after the loop, and their
    // `ActionFailed` waits for it, so `NotFound` is said only for a folder
    // that list no longer holds (#1447).
    let mut refused: Vec<Refused> = Vec::new();
    // The loop stopped on a dropped or timed-out connection: no list read on
    // it.
    let mut stopped_early = false;
    // The loop runs in a block so that a local database failure, which
    // leaves it through `?`, still sends the `ActionFailed` events held in
    // `refused`: their messages are undone already (#1447 review).
    let looped: Result<(), SyncError> = async {
        for (index, op) in ops.iter().enumerate() {
            if reset.contains(&op.folder_id) {
                continue;
            }
            if op.next_attempt_at > now {
                report.remaining = ops.len().saturating_sub(index);
                break;
            }
            // Claimed before it is sent, so an Undo from now on is too late
            // rather than reverting a change the server is making (#655). Undone
            // since `pending_ops` read it: nothing to send. Its messages as they
            // are now, as an Undo may have taken some out.
            // Also `None` when another replay claimed it first (#875 review),
            // or a sync counted a try on it (#2204 review): still queued, so
            // this replay stops here, as later actions never overtake it
            // (#2204 self-review); the other one or the next replay sends it.
            let Some(messages) = store.claim_op(op.id, op.attempts)? else {
                if store.op_queued(op.id)? {
                    report.remaining = ops.len().saturating_sub(index);
                    break;
                }
                continue;
            };
            let op = &PendingOp {
                messages,
                ..op.clone()
            };
            match run(store, session, op).await {
                Ok(Outcome::Done { expunged }) => {
                    store.complete_op(op.id, expunged)?;
                    report.note_done(op);
                }
                Ok(Outcome::KeptLocal) => {
                    store.complete_op(op.id, false)?;
                    report.done = report.done.saturating_add(1);
                    if store.note_local_colour(account)? {
                        listener.on_event(CoreEvent::ColourFlagsLocalOnly {
                            account_id: account,
                        });
                    }
                }
                Ok(Outcome::Renumbered {
                    uidvalidity,
                    uidnext,
                }) => {
                    // Half-done moves and deletes first, while the folder's
                    // queue is intact (`run` left the folder selected): a
                    // dropped connection leaves them queued and the folder
                    // as it is, for the next replay (#541).
                    match finish_half_done(store, session, op.folder_id).await {
                        Ok(finished) => report.done = report.done.saturating_add(finished),
                        Err(ChangeError::Imap(ImapError::Store(e))) => return Err(e.into()),
                        Err(error) => {
                            let attempts = op.attempts.saturating_add(1);
                            let next = now.saturating_add(backoff_secs(attempts));
                            store.defer_op(op.id, attempts, next, error_code(&error))?;
                            tracing::info!(attempts, "finishing after a renumber deferred");
                            report.remaining = ops.len().saturating_sub(index);
                            stopped_early = true;
                            break;
                        }
                    }
                    // Reset the folder here and go on: waiting for its own sync
                    // would hold up every later action of the account (#517).
                    let dropped = store
                        .reset_folder_reporting(
                            op.folder_id,
                            i64::from(uidvalidity),
                            i64::from(uidnext),
                        )?
                        .unwrap_or_default();
                    reset.push(op.folder_id);
                    let reported = dropped.iter().filter(|op| user_action(op.kind).is_some());
                    report.failed = report.failed.saturating_add(reported.count());
                    report_folder_reset(listener, account, op.folder_id, dropped);
                }
                Err(error) if error.is_transient() => {
                    let attempts = op.attempts.saturating_add(1);
                    let next = now.saturating_add(backoff_secs(attempts));
                    store.defer_op(op.id, attempts, next, error_code(&error))?;
                    tracing::info!(attempts, "message action deferred");
                    report.remaining = ops.len().saturating_sub(index);
                    stopped_early = true;
                    break;
                }
                Err(error) => {
                    let reverted = store.fail_op(op.id)?;
                    // Queued by the store, not the user (#1435): dropped with a
                    // log line only, and the message stays as the server has it (#1565).
                    let Some(action) = user_action(op.kind) else {
                        tracing::warn!(
                            op = op.id.0,
                            code = error_code(&error),
                            "undelete refused by the server; dropped"
                        );
                        continue;
                    };
                    tracing::warn!(kind = ?op.kind, "message action refused by the server; undone");
                    report.failed = report.failed.saturating_add(1);
                    listener.on_event(CoreEvent::MessagesChanged {
                        folder_id: op.folder_id,
                    });
                    let failed = CoreEvent::ActionFailed {
                        account_id: account,
                        action,
                        message_ids: reverted,
                        reason: reason(&error),
                    };
                    if refused_select(&error, session.last_command()) {
                        refused.push(Refused {
                            folder: op.folder_id,
                            event: failed,
                        });
                    } else {
                        listener.on_event(failed);
                    }
                }
            }
        }
        Ok(())
    }
    .await;
    // A database failure: no list read either.
    let listed = report_refused(
        store,
        session,
        listener,
        account,
        refused,
        stopped_early || looped.is_err(),
    )
    .await;
    looped?;
    listed?;
    // Stopped early: what is queued now, not the snapshot's count, which
    // still holds ops undone meanwhile; the app schedules the next try on it
    // (#875 review).
    if report.remaining > 0 {
        report.remaining = usize::try_from(store.count_pending_ops(account)?).unwrap_or(usize::MAX);
    }
    Ok(report)
}

/// Syncs each folder of `account` that a completed move went to and that
/// hasn't synced since ([`Store::moved_into_unsynced`], #1448), with `config`,
/// then tells the apps it changed: the moved messages are stored there, so
/// they count, list and are found by search without the user opening the
/// folder (#1456). A never-synced folder gets its first sync. The list is kept
/// in the store, so a folder whose sync failed, or never ran because the app
/// stopped, is synced on the next replay (#1448 review). `synced` are folders
/// this run already synced after the moves (the snooze sync's): they are only
/// marked done. Stashed bodies left 7 days unadopted are pruned first (#1457).
///
/// Best effort, as the sync after a snooze move: a failure is logged, and the
/// folder stays owed. A failure of that one folder lets the next one sync (a
/// folder gone from the server is no longer owed); any other failure that may
/// pass ends them, as the connection is likely gone. Only a local database
/// failure comes back as the error.
pub async fn sync_moved_into(
    store: &Store,
    session: &mut Session,
    listener: &dyn EventListener,
    account: AccountId,
    config: SyncConfig,
    synced: &[FolderId],
) -> Result<(), SyncError> {
    store.prune_moved_bodies()?;
    for &folder in synced {
        store.moved_into_synced(folder)?;
    }
    for folder in store.moved_into_unsynced(account)? {
        let mut syncer = FolderSyncer::new(store, session, listener, account, config);
        let result = Box::pin(syncer.sync_changes(folder)).await;
        // The move's own op is gone: the folder's count changed either way.
        listener.on_event(CoreEvent::MessagesChanged { folder_id: folder });
        let Err(e) = result else {
            store.moved_into_synced(folder)?;
            continue;
        };
        tracing::warn!(folder = folder.0, kind = ?e.kind(), "sync after a move failed");
        match e.kind() {
            SyncErrorKind::Storage => return Err(e),
            SyncErrorKind::NotFound => store.moved_into_synced(folder)?,
            SyncErrorKind::MessageGone | SyncErrorKind::FolderReset => {}
            _ => break,
        }
    }
    Ok(())
}

/// Finishes the folder's half-done actions (#541) before its cache is reset:
/// a move without `MOVE` that already copied, or a move or expunge that
/// already set `\Deleted` (AGENTS.md §3: no half-applied moves or deletes).
/// `session` has the folder selected, renumbered (RFC 9051 §2.3.1.1), so the
/// stored UIDs are stale: each message is found again by its `Message-ID`
/// (§6.4.4), only among messages flagged `\Deleted` once that step was
/// done, and taken only when it is the one match and has the size the
/// original had. Then it is flagged `\Deleted` and `UID EXPUNGE`d, as the
/// replay would have (never a plain `EXPUNGE`).
///
/// A move without `MOVE` still at step 0 that recorded its destination
/// ([`PendingOp::target`]) may have had its `UID COPY` run with the OK lost
/// (#2204). Its destination is searched first, as the replay would have
/// ([`copies_before_renumber`]): only the messages with a copy there are
/// finished as for step 1 (step 1 is saved when all of them have one); the
/// rest were never copied and stay in the action, which the reset drops
/// and reports as before. A message with a copy that then can't be finished
/// is in both folders, so it leaves the action for one of its own at step 1
/// ([`Store::split_op_messages`], #2238), which the reset reports as
/// half-done. None found: the action is left to the reset untouched.
///
/// An action whose messages are all finished, or gone already, is
/// completed. A message that can't be told apart for sure (no
/// `Message-ID`, several matches, another size, or the server refused)
/// stays in its action, which the reset then drops and reports as
/// unfinished. A transient error returns at once with the action still
/// queued and the folder not reset, so the next replay or sync tries again;
/// a local database error is returned as `ImapError::Store`. Returns how
/// many actions were finished.
///
/// A step-0 move's destination that fails (refused for now, an answer
/// that can't be read, a timeout, a dropped connection) counts one try on
/// every step-0 move of the folder to that destination, by the replay and
/// the sync alike ([`count_destination_try`], #2204 review). Once a move
/// has had [`COPY_SEARCH_TRIES`] attempts, such a failure no longer holds
/// up the folder's reset: the move is taken as never copied and dropped
/// with it, as before #2204. So neither a destination that never answers
/// nor a replay held up by an earlier action in another folder keeps the
/// folder from being reset for good. The actions past their copy are
/// finished first, as they need only this folder, and the folder is
/// selected again before each action that follows a destination step
/// (#2204 self-review).
///
/// What an unfinished message is left as on the server, pinned by tests
/// (#1436); nothing is expunged in any of them:
/// - a move that only copied (step 1): in both folders, unflagged, and
///   listed in both here;
/// - a move or delete that already flagged its source (step 2): flagged
///   `\Deleted` in the old folder, hidden there here; a move's copy is
///   listed in its new folder. Another client's expunge removes the flagged
///   original; for a move the copy remains, for a delete that was the
///   user's intent;
/// - several flagged matches: every one stays flagged, none is expunged.
pub(crate) async fn finish_half_done(
    store: &Store,
    session: &mut Session,
    folder: FolderId,
) -> Result<usize, ChangeError> {
    let store_err = |e| ChangeError::Imap(ImapError::Store(e));
    let Some(source) = store.get_folder(folder).map_err(store_err)? else {
        return Ok(0);
    };
    let source = source.details.remote_name;
    let mut ops = store.half_done_ops(folder).map_err(store_err)?;
    // Those past their copy first, in order: they need only this folder, so
    // a step-0 move's destination step that loses the connection on every
    // pass can't hold them up for good (#2204 self-review).
    ops.sort_by_key(|op| op.step < STEP_COPIED);
    // Destination copies taken by a message, per destination and
    // UIDVALIDITY, for the whole loop (#2995): one found for a message of an
    // op finished or dropped earlier in it is still that message's.
    let mut claims = Claims::default();
    let mut done = 0usize;
    for (at, op) in ops.iter().enumerate() {
        let mut op = op.clone();
        let step_0_move = op.step < STEP_COPIED;
        // A step-0 move's destination step before this one may have left
        // the destination or no folder selected: the searches below would
        // then run in the wrong folder, or in none (#2204 self-review).
        if session.selected_folder() != Some(source.as_str()) {
            if let Err(e) = session.select(&source).await {
                // Past its tries, a move whose destination can't be reached
                // now counts as never copied, as in [`copies_before_renumber`].
                if step_0_move && op.attempts >= COPY_SEARCH_TRIES {
                    continue;
                }
                count_destination_try(store, ops.iter().skip(at))?;
                return Err(ChangeError::Imap(e));
            }
        }
        // Which messages reached the destination: all of them once a step
        // was saved; for a step-0 move, those with a copy found there.
        let copied = if step_0_move {
            let copied = match copies_before_renumber(store, session, &op, &ops, &mut claims).await
            {
                Ok(copied) => copied,
                Err(e) => {
                    if !matches!(e, ChangeError::Imap(ImapError::Store(_))) {
                        let dest = op.dest_folder_id;
                        let same_dest = ops.iter().skip(at).filter(|o| o.dest_folder_id == dest);
                        count_destination_try(store, same_dest)?;
                    }
                    return Err(e);
                }
            };
            if !copied.contains(&true) {
                // Nothing was copied: dropped and reported by the reset as an
                // action that never reached the server. Nothing is asked of
                // the source for it; the next op selects it again if needed.
                continue;
            }
            // The op's folder is selected again after the destination's
            // (a failure to is returned above when a copy was found).
            if session.selected_folder() != Some(source.as_str()) {
                return Err(ChangeError::Refused { transient: true });
            }
            // Saved only when every message has its copy: from step 1 on, a
            // later pass takes every message's original as copied and
            // deletes it, which for one never copied would lose it.
            if !copied.contains(&false) {
                store
                    .set_op_step(op.id, STEP_COPIED)
                    .map_err(|e| ChangeError::Imap(ImapError::Store(e)))?;
                op.step = STEP_COPIED;
            }
            copied
        } else {
            vec![true; op.messages.len()]
        };
        let flagged = op.step >= STEP_FLAGGED_DELETED;
        // Some messages never copied: no step is saved for the op, since a
        // later pass would take a saved step for every message (#2204
        // review); they stay at step 0 and a retry searches every message.
        let unfinished_copy = copied.contains(&false);
        // Finished or gone already, and the ones found again: (id, UID).
        let mut finished: Vec<MessageId> = Vec::new();
        let mut found: Vec<(MessageId, u32)> = Vec::new();
        let mut unfinished = false;
        for (m, was_copied) in op.messages.iter().zip(copied.iter().copied()) {
            // Never copied: stays in the action, its original untouched.
            if !was_copied {
                unfinished = true;
                continue;
            }
            let Some(header) = &m.message_id_header else {
                unfinished = true;
                continue;
            };
            let uids = match session.uid_search_message_id_in(header, flagged).await {
                Ok(mailcrane_imap::SearchAnswer::Hits(uids)) => uids,
                // No answer the server had to send: whether the message is
                // there is unknown, so the op is kept, as for a refused
                // search (#1924).
                Ok(mailcrane_imap::SearchAnswer::Unknown) => {
                    unfinished = true;
                    continue;
                }
                Err(e) if e.is_transient() => return Err(e),
                Err(_) => {
                    unfinished = true;
                    continue;
                }
            };
            match uids.as_slice() {
                [] => finished.push(m.message_id),
                [uid] if same_size(session, *uid, m.size).await? => {
                    found.push((m.message_id, *uid));
                }
                _ => unfinished = true,
            }
        }
        if !found.is_empty() {
            let uids: Vec<u32> = found.iter().map(|(_, uid)| *uid).collect();
            match finish(store, session, &op, &uids, !unfinished_copy).await {
                Ok(()) => finished.extend(found.iter().map(|(id, _)| *id)),
                Err(e)
                    if e.is_transient() || matches!(e, ChangeError::Imap(ImapError::Store(_))) =>
                {
                    return Err(e)
                }
                Err(_) => unfinished = true,
            }
        }
        let saved = if unfinished {
            // Copied but not finished while others never were (#2238): they
            // are in both folders, so they leave the step-0 op for one at
            // the copied step, which the reset reports as half-done and not
            // as never sent. Only then: with every message copied the step
            // was saved above. Before the finished ones are dropped, so a
            // failure in between leaves them in the op to be found again.
            let split = if unfinished_copy {
                let copied_unfinished: Vec<MessageId> = op
                    .messages
                    .iter()
                    .zip(&copied)
                    .filter(|(m, copied)| **copied && !finished.contains(&m.message_id))
                    .map(|(m, _)| m.message_id)
                    .collect();
                store
                    .split_op_messages(op.id, &copied_unfinished, STEP_COPIED)
                    .map(|_| ())
            } else {
                Ok(())
            };
            split.and_then(|()| store.drop_op_messages(op.id, &finished).map(|_| ()))
        } else {
            done = done.saturating_add(1);
            store.complete_op(op.id, false)
        };
        saved.map_err(|e| ChangeError::Imap(ImapError::Store(e)))?;
    }
    Ok(done)
}

/// For each message of `op`, a move without `MOVE` at step 0 in a folder
/// just found renumbered, whether its copy is in the destination (#2204):
/// its `UID COPY` may have run with the OK lost before the renumber. Found
/// by [`copied_since`] with the floor the op recorded ([`PendingOp::target`]),
/// so only a copy that arrived after its first attempt began counts. Selects
/// the destination, and the op's folder again on every exit (#1129).
///
/// No copy known, so all `false` (nothing is deleted from the source; a
/// possible duplicate is better than a lost message): no floor recorded, a
/// destination removed here, one the server won't select, or one renumbered
/// too (another `UIDVALIDITY`, RFC 9051 §2.3.1.1), where the floor names
/// nothing now. Any other failure of the destination step (refused for
/// now, a search with no answer, a timeout, a dropped connection) is
/// returned until the op has had [`COPY_SEARCH_TRIES`] attempts, so the op
/// is kept and tried again; from then on it is taken as no copy too (#2204
/// review), unless a copy was found before the failure (selecting the op's
/// folder again): that is never taken as no copy, which would leave a
/// duplicate (#2204 self-review). A local database error is always
/// returned.
///
/// A copy another message already has is not this one's (#2995): one
/// recorded for a message of any move into the destination, one found
/// earlier in this loop ([`Claims`]), and the copies of the moves of `ops`
/// already past their copy into the same destination, which are looked for
/// first and given to their own messages.
async fn copies_before_renumber(
    store: &Store,
    session: &mut Session,
    op: &HalfDoneOp,
    ops: &[HalfDoneOp],
    claims: &mut Claims,
) -> Result<Vec<bool>, ChangeError> {
    let none = vec![false; op.messages.len()];
    let Some(target) = op.target else {
        return Ok(none);
    };
    let Some(dest_id) = op.dest_folder_id else {
        return Ok(none);
    };
    let dest = store
        .get_folder(dest_id)
        .map_err(|e| ChangeError::Imap(ImapError::Store(e)))?;
    let Some(dest) = dest else {
        return Ok(none);
    };
    let claimed = claims.of(store, dest_id, target.uidvalidity)?;
    // The copies recorded for the loop's moves into this destination, as
    // read when the loop started: an op finished or dropped earlier in it
    // took its records out of the store with its rows, but the copy is still
    // its message's (#2995 review).
    claimed.uids.extend(
        ops.iter()
            .filter(|o| {
                o.kind == OpKind::Move
                    && o.dest_folder_id == Some(dest_id)
                    && o.target
                        .is_some_and(|t| t.uidvalidity == target.uidvalidity)
            })
            .flat_map(|o| o.messages.iter().filter_map(|m| m.copied_uid)),
    );
    // The messages of the moves past their copy into the same destination
    // that share a Message-ID with one of this op's, their copy not yet
    // known: they have one there, so it is theirs, not this op's.
    let headers: HashSet<&str> = op
        .messages
        .iter()
        .filter_map(|m| m.message_id_header.as_deref())
        .collect();
    let mut claimants: Vec<Claimant<'_>> = Vec::new();
    for other in ops.iter().filter(|o| {
        o.id != op.id
            && o.kind == OpKind::Move
            && o.step >= STEP_COPIED
            && o.dest_folder_id == Some(dest_id)
    }) {
        let Some(floor) = other
            .target
            .filter(|t| t.uidvalidity == target.uidvalidity)
            .map(|t| t.uidnext)
        else {
            continue;
        };
        for row in &other.messages {
            let shares = row
                .message_id_header
                .as_deref()
                .is_some_and(|h| headers.contains(h));
            if shares
                && row.copied_uid.is_none()
                && !claimed.settled.contains(&(other.id, row.message_id))
            {
                claimants.push(Claimant {
                    op: other.id,
                    row,
                    floor,
                });
            }
        }
    }
    let siblings = claimants.len();
    claimants.extend(op.messages.iter().map(|row| Claimant {
        op: op.id,
        row,
        floor: target.uidnext,
    }));
    let mut selected = false;
    // A copy was found, whatever fails after (selecting the op's folder
    // again): never taken as no copy, which would leave a duplicate.
    let mut found_copy = false;
    let found = session
        .in_folder_for_now(&dest.details.remote_name, async |session, info| {
            selected = true;
            if info.uidvalidity != target.uidvalidity {
                tracing::info!("destination renumbered too; the move is dropped");
                return Ok(none.clone());
            }
            let copied =
                copied_since(store, session, &claimants, &mut claimed.uids, op.attempts).await?;
            // Looked for: not again for a later op of the loop. One whose
            // search failed is looked for again then.
            claimed.settled.extend(
                claimants
                    .iter()
                    .take(siblings)
                    .map(|c| (c.op, c.row.message_id)),
            );
            let copied = copied.get(siblings..).unwrap_or_default().to_vec();
            found_copy = copied.contains(&true);
            Ok(copied)
        })
        .await;
    match found {
        Err(e @ ChangeError::Imap(_)) if !selected && !e.is_transient() => {
            tracing::info!("destination can't be selected; the move is dropped");
            Ok(none)
        }
        Err(e)
            if op.attempts >= COPY_SEARCH_TRIES
                && !found_copy
                && !matches!(e, ChangeError::Imap(ImapError::Store(_))) =>
        {
            tracing::info!(
                attempts = op.attempts,
                code = error_code(&e),
                "destination failed after its tries; the move is dropped"
            );
            Ok(none)
        }
        found => found,
    }
}

/// Counts one try of the destination step on each move of `ops` still at
/// step 0 (#2204 review), the one that just failed first: those to the
/// destination that failed, or all of them when this folder couldn't be
/// selected again. They all wait on it, so each failing pass brings all of
/// them nearer [`COPY_SEARCH_TRIES`], not one at a time.
///
/// Counted only if the move's attempts are still as read
/// ([`Store::claim_op`]): a replay that claimed it since (the one that hit
/// the renumber, or one running beside a sync) counts it itself. A replay
/// that read the move before this count finds its claim taken with the move
/// still queued, and stops there rather than send later actions before it
/// (#2204 self-review).
fn count_destination_try<'a>(
    store: &Store,
    ops: impl Iterator<Item = &'a mailcrane_store::HalfDoneOp>,
) -> Result<(), ChangeError> {
    for op in ops.filter(|op| op.step < STEP_COPIED) {
        store
            .claim_op(op.id, op.attempts)
            .map_err(|e| ChangeError::Imap(ImapError::Store(e)))?;
    }
    Ok(())
}

/// Whether message `uid` has `size` bytes (`RFC822.SIZE`), the size its
/// original had: a duplicate with the same `Message-ID` (a mailing list
/// copy) differs in its `Received` lines. Unknown counts as different.
async fn same_size(
    session: &mut Session,
    uid: u32,
    size: Option<i64>,
) -> Result<bool, ChangeError> {
    let fetched = match session.uid_fetch_headers(&[uid]).await {
        Ok(fetched) => fetched,
        Err(e) => {
            let e = ChangeError::Imap(e);
            return if e.is_transient() { Err(e) } else { Ok(false) };
        }
    };
    let theirs = fetched
        .messages
        .iter()
        .find(|m| m.uid == Some(uid))
        .and_then(|m| m.size);
    Ok(same_known_size(theirs, size))
}

/// The rest of [`delete_for_good`] for `uids` found again after a renumber:
/// `\Deleted` unless that step was done (and saved, so a retry looks among
/// flagged messages only), then `UID EXPUNGE` when the server has it.
/// Without `save_step` (an op some of whose messages were never copied,
/// #2204) the step isn't saved: a retry searches every message again.
async fn finish(
    store: &Store,
    session: &mut Session,
    op: &mailcrane_store::HalfDoneOp,
    uids: &[u32],
    save_step: bool,
) -> Result<(), ChangeError> {
    if op.step < STEP_FLAGGED_DELETED {
        session
            .uid_store_flag(uids, SystemFlag::Deleted, true)
            .await?;
        if save_step {
            store
                .set_op_step(op.id, STEP_FLAGGED_DELETED)
                .map_err(|e| ChangeError::Imap(ImapError::Store(e)))?;
        }
    }
    if session.supports_uid_expunge() {
        session.uid_expunge(uids).await?;
    }
    Ok(())
}

/// Tells the app that `folder` was emptied because it was refreshed from the
/// server, and that the changes queued for it were dropped: their UIDs or
/// rows name other messages now (#517). A half-done move or delete that
/// couldn't be finished is reported as such (#541).
pub(crate) fn report_folder_reset(
    listener: &dyn EventListener,
    account: AccountId,
    folder: FolderId,
    dropped: Vec<DroppedOp>,
) {
    listener.on_event(CoreEvent::FolderChanged { folder_id: folder });
    for op in dropped {
        // An undelete queued by the store goes with its stale UIDs (#1435);
        // the message may stay flagged deleted on the server (#1565).
        let Some(action) = user_action(op.kind) else {
            tracing::warn!(
                folder = folder.0,
                "undelete dropped: the folder was refreshed from the server"
            );
            continue;
        };
        let reason = if op.half_done() {
            tracing::warn!(
                folder = folder.0,
                kind = ?op.kind,
                "half-done action not finished: the folder was refreshed from the server"
            );
            SyncErrorKind::FolderResetUnfinished
        } else {
            tracing::warn!(
                folder = folder.0,
                kind = ?op.kind,
                "queued action dropped: the folder was refreshed from the server"
            );
            SyncErrorKind::FolderReset
        };
        listener.on_event(CoreEvent::ActionFailed {
            account_id: account,
            action,
            message_ids: op.message_ids,
            reason,
        });
    }
}

/// Tells the app that moves queued into a folder that was removed (deleted
/// here, or gone from the server's folder list) were undone and dropped
/// (#1430): per move, its messages show again in their own folder. Every
/// move is reported as `NotFound`, even one partly done on the server: its
/// copy went with the folder, and a flagged source gets an undelete
/// (#1435), so the message is only where it was. A folder only marked not
/// selectable (#2513) is still on the server, so a move that had copied is
/// not dropped there, and what is reported hadn't copied; it is reported as
/// [`SyncErrorKind::Protocol`], not `NotFound`, as the folder is not gone. Two cases the store can't
/// see stay open: an EXPUNGE whose OK was lost (the original is gone too,
/// and the next sync removes its row), and an undelete a refresh of the
/// source drops before it runs (#1565). Only moves come
/// here; anything else (an [`OpKind::Undelete`] in the removed folder
/// itself cascades away, not through this) isn't reported.
pub fn report_moves_dropped(
    listener: &dyn EventListener,
    account: AccountId,
    dropped: Vec<DroppedOp>,
) {
    for op in dropped {
        let Some(action) = user_action(op.kind) else {
            continue;
        };
        if op.message_ids.is_empty() {
            continue;
        }
        tracing::warn!(
            folder = op.folder_id.0,
            kind = ?op.kind,
            step = op.step,
            "queued move dropped: its destination folder was removed or is no longer selectable"
        );
        listener.on_event(CoreEvent::MessagesChanged {
            folder_id: op.folder_id,
        });
        listener.on_event(CoreEvent::ActionFailed {
            account_id: account,
            action,
            message_ids: op.message_ids,
            // A folder still on the server isn't `NotFound`, whose text says
            // it is gone (#2513): the generic "undone" fits.
            reason: if op.dest_kept {
                SyncErrorKind::Protocol
            } else {
                SyncErrorKind::NotFound
            },
        });
    }
}

/// The user's action an op carries out; `None` for an
/// [`OpKind::Undelete`], which the store queues itself (#1435), and an
/// [`OpKind::MarkMdnSent`] (#264): never reported.
pub(crate) fn user_action(kind: OpKind) -> Option<ActionKind> {
    Some(match kind {
        OpKind::MarkRead => ActionKind::MarkRead,
        OpKind::MarkUnread => ActionKind::MarkUnread,
        OpKind::Flag => ActionKind::Flag,
        OpKind::Unflag => ActionKind::Unflag,
        OpKind::Move => ActionKind::Move,
        OpKind::Expunge => ActionKind::Delete,
        OpKind::AddKeyword(_) | OpKind::RemoveKeyword(_) => ActionKind::ColourFlag,
        // Queued with a read receipt (#264), never by an action of its own.
        OpKind::Undelete | OpKind::MarkMdnSent => return None,
    })
}

/// An op that failed at its folder's `SELECT`, with the `ActionFailed` it
/// sends once the folder list says whether the folder is gone.
struct Refused {
    folder: FolderId,
    event: CoreEvent,
}

/// Whether `error` is the server's `NO` to selecting the op's folder, the
/// command that failed being `command` ([`Session::last_command`]).
fn refused_select(error: &ChangeError, command: Option<&'static str>) -> bool {
    matches!(error, ChangeError::Imap(ImapError::CommandFailed))
        && matches!(command, Some("SELECT" | "EXAMINE"))
}

/// Sends the `ActionFailed` of ops refused at `SELECT`, after reading the
/// folder list once: it removes a folder the server no longer lists (and
/// sends `FolderChanged`), so the folder leaves the apps without waiting for
/// a pull-to-refresh (#1447). The reason is `NotFound` only for a folder that
/// list removed; one the server still lists (a `NO` for another cause), or a
/// failed list read, is `Protocol`. Only a successful LIST removes anything.
/// No list read on a connection the replay stopped on (`stopped_early`).
/// Every event is sent, whatever happens; a local database failure is
/// returned afterwards.
async fn report_refused(
    store: &Store,
    session: &mut Session,
    listener: &dyn EventListener,
    account: AccountId,
    refused: Vec<Refused>,
    stopped_early: bool,
) -> Result<(), SyncError> {
    if refused.is_empty() {
        return Ok(());
    }
    let mut failure = None;
    let listed = if stopped_early {
        false
    } else {
        match crate::account::stored::relist_folders(store, session, account, listener).await {
            Ok(listed) => listed,
            Err(e) => {
                failure = Some(e);
                false
            }
        }
    };
    for Refused { folder, mut event } in refused {
        let gone = listed
            && match store.get_folder(folder) {
                Ok(row) => row.is_none(),
                Err(e) => {
                    failure.get_or_insert(e.into());
                    false
                }
            };
        if let CoreEvent::ActionFailed { reason, .. } = &mut event {
            if gone {
                *reason = SyncErrorKind::NotFound;
            }
        }
        listener.on_event(event);
    }
    failure.map_or(Ok(()), Err)
}

fn reason(error: &ChangeError) -> SyncErrorKind {
    match error {
        // The server's `NO` (over quota, a read-only folder, ...). A refused
        // SELECT whose folder the folder list no longer holds becomes
        // `NotFound` in `report_refused`.
        ChangeError::Imap(ImapError::CommandFailed) | ChangeError::Refused { .. } => {
            SyncErrorKind::Protocol
        }
        ChangeError::Imap(e) => SyncError::Imap(clone_kind(e)).kind(),
    }
}

/// `ImapError` isn't `Clone`; rebuild the variants whose kind matters.
fn clone_kind(e: &ImapError) -> ImapError {
    match e {
        ImapError::CannotConnect => ImapError::CannotConnect,
        ImapError::ConnectionClosed => ImapError::ConnectionClosed,
        ImapError::ServerBye => ImapError::ServerBye,
        ImapError::TlsFailure => ImapError::TlsFailure,
        ImapError::AuthFailed => ImapError::AuthFailed,
        ImapError::Timeout => ImapError::Timeout,
        ImapError::NoBody => ImapError::NoBody,
        _ => ImapError::Protocol,
    }
}

/// A short code for `last_error`; never server text.
fn error_code(error: &ChangeError) -> &'static str {
    match error {
        ChangeError::Refused { .. } => "refused",
        ChangeError::Imap(ImapError::Timeout) => "timeout",
        ChangeError::Imap(
            ImapError::CannotConnect | ImapError::ConnectionClosed | ImapError::ServerBye,
        ) => "network",
        ChangeError::Imap(_) => "protocol",
    }
}

/// Progress steps of a move without `MOVE` and of an expunge.
const STEP_COPIED: u8 = 1;
const STEP_FLAGGED_DELETED: u8 = 2;

async fn run(store: &Store, session: &mut Session, op: &PendingOp) -> Result<Outcome, ChangeError> {
    let folder = store
        .get_folder(op.folder_id)
        .map_err(|e| ChangeError::Imap(ImapError::Store(e)))?
        // The folder was removed locally (and so were its messages).
        .ok_or(ChangeError::Refused { transient: false })?;
    let uids: Vec<u32> = op.messages.iter().map(|m| m.uid).collect();
    let info = session.select(&folder.details.remote_name).await?;
    // The server renumbered the folder (RFC 9051 §2.3.1.1): the stored UIDs
    // name other messages now, so apply nothing (#517).
    if folder
        .details
        .uidvalidity
        .is_some_and(|v| v != i64::from(info.uidvalidity))
    {
        return Ok(Outcome::Renumbered {
            uidvalidity: info.uidvalidity,
            uidnext: info.uidnext,
        });
    }
    match op.kind {
        OpKind::MarkRead | OpKind::MarkUnread | OpKind::Flag | OpKind::Unflag => {
            let (flag, add) = match op.kind {
                OpKind::MarkRead => (SystemFlag::Seen, true),
                OpKind::MarkUnread => (SystemFlag::Seen, false),
                OpKind::Flag => (SystemFlag::Flagged, true),
                _ => (SystemFlag::Flagged, false),
            };
            session.uid_store_flag(&uids, flag, add).await?;
            Ok(Outcome::Done { expunged: false })
        }
        OpKind::Move => {
            let dest = op
                .dest_folder_id
                .and_then(|id| store.get_folder(id).ok().flatten())
                // A destination marked not selectable (#2480, #2513) before
                // this move was queued, or by a build without the check:
                // it fails here as a refused move rather than at every
                // replay. A move that had copied only needs the source.
                .filter(|f| f.details.selectable || op.step >= STEP_COPIED)
                .ok_or(ChangeError::Refused { transient: false })?;
            let to = dest.details.remote_name;
            if session.supports_move() {
                // RFC 6851: atomic, and repeating it after a dropped
                // connection moves nothing twice.
                session.uid_move(&uids, &to).await?;
                return Ok(Outcome::Done { expunged: true });
            }
            // RFC 6851 §3.3 fallback: COPY, STORE \Deleted, UID EXPUNGE. The
            // step is saved after each command's OK. A COPY whose OK never
            // arrived (a dropped connection, or the app stopped before the
            // step was saved) may still have run on the server, so first the
            // destination is searched for copies this op made (#2197). Only
            // a copy found by Message-ID at or above the recorded UIDNEXT
            // counts; without a Message-ID, or with the destination
            // renumbered, a message is copied again, accepting a rare
            // duplicate over a lost message.
            if op.step < STEP_COPIED {
                let missing = not_yet_copied(store, session, op, &to).await?;
                // The op's folder was selected again after `to`: its UIDs
                // still name the op's messages only under the UIDVALIDITY
                // checked above.
                match session.selected_info() {
                    Some(again) if again.uidvalidity == info.uidvalidity => {}
                    Some(again) => {
                        return Ok(Outcome::Renumbered {
                            uidvalidity: again.uidvalidity,
                            uidnext: again.uidnext,
                        });
                    }
                    None => return Err(ChangeError::Refused { transient: true }),
                }
                if !missing.is_empty() {
                    let made = session.uid_copy_mapped(&missing, &to).await?;
                    record_copies_made(store, op, made);
                }
                set_step(store, op, STEP_COPIED)?;
            }
            delete_for_good(store, session, op, &uids).await
        }
        OpKind::Expunge => delete_for_good(store, session, op, &uids).await,
        // A half-done move into a folder since removed (#1435): `UID STORE
        // -FLAGS.SILENT (\Deleted)` (RFC 9051 §6.4.6), so no expunge
        // destroys the only copy left. UIDs gone already are no error.
        OpKind::Undelete => {
            session
                .uid_store_flag(&uids, SystemFlag::Deleted, false)
                .await?;
            Ok(Outcome::Done { expunged: false })
        }
        // `UID STORE +FLAGS ($MDNSent)` (#264; RFC 3503 §2, RFC 9051 §6.4.6):
        // a fixed atom. Where the server won't keep it for good (RFC 9051
        // §7.1) it is kept on this device as well, so the message never asks
        // again; nothing is reported, as the user has nothing to do.
        OpKind::MarkMdnSent => {
            session
                .uid_store_keyword(&uids, mailcrane_store::MDN_SENT, true)
                .await?;
            if !info.keeps_keyword(mailcrane_store::MDN_SENT) {
                store
                    .keep_mdn_sent_local(op.folder_id, &op.messages)
                    .map_err(|e| ChangeError::Imap(ImapError::Store(e)))?;
            }
            Ok(Outcome::Done { expunged: false })
        }
        // `UID STORE +FLAGS ($labelN)` / `-FLAGS` (#262; RFC 9051 §6.4.6 STORE,
        // §2.3.2 keywords): only the five fixed atoms, so no keyword text from
        // outside reaches the command. `+FLAGS` is always sent (#1039): on a
        // folder that can't store the keyword for good (no `\*` and not listed
        // in PERMANENTFLAGS, RFC 9051 §7.1) the colour is also kept on this
        // device (part A2, #1000).
        OpKind::AddKeyword(label) | OpKind::RemoveKeyword(label) => {
            if let OpKind::RemoveKeyword(_) = op.kind {
                // Removing an existing keyword works without `\*` too (RFC
                // 9051 §7.1), so it is always sent (#913 review). The copy
                // kept here goes first: a local error then can't look like
                // a refusal of a change the server already made.
                local_colour(store, op, label, false)?;
                session
                    .uid_store_keyword(&uids, label.keyword(), false)
                    .await?;
                return Ok(Outcome::Done { expunged: false });
            }
            session
                .uid_store_keyword(&uids, label.keyword(), true)
                .await?;
            // Stored for good only with `\*` or when PERMANENTFLAGS lists the
            // keyword. Any other keyword the server may keep "for the
            // remainder of the current session only" (RFC 9051 §7.1), so
            // reading it back proves nothing: the colour is kept on this
            // device too (#1000).
            if info.keeps_keyword(label.keyword()) {
                return Ok(Outcome::Done { expunged: false });
            }
            // Recorded with this connection (#1023): a sync on a later one that
            // still reads the keyword drops the copy.
            let session_id = i64::try_from(session.id()).unwrap_or(i64::MAX);
            store
                .set_local_colour_in_session(op.folder_id, &op.messages, label, true, session_id)
                .map_err(|e| ChangeError::Imap(ImapError::Store(e)))?;
            Ok(Outcome::KeptLocal)
        }
    }
}

fn local_colour(
    store: &Store,
    op: &PendingOp,
    label: crate::flags::ColourLabel,
    on: bool,
) -> Result<(), ChangeError> {
    store
        .set_local_colour(op.folder_id, &op.messages, label, on)
        .map_err(|e| ChangeError::Imap(ImapError::Store(e)))
}

/// `STORE +FLAGS (\Deleted)`, then `UID EXPUNGE` of just these UIDs when the
/// server has it. Without it the messages stay flagged `Deleted` (and
/// hidden locally): a plain `EXPUNGE` would also remove messages other
/// clients marked `Deleted`.
async fn delete_for_good(
    store: &Store,
    session: &mut Session,
    op: &PendingOp,
    uids: &[u32],
) -> Result<Outcome, ChangeError> {
    if op.step < STEP_FLAGGED_DELETED {
        session
            .uid_store_flag(uids, SystemFlag::Deleted, true)
            .await?;
        set_step(store, op, STEP_FLAGGED_DELETED)?;
    }
    if session.supports_uid_expunge() {
        session.uid_expunge(uids).await?;
        Ok(Outcome::Done { expunged: true })
    } else {
        Ok(Outcome::Done { expunged: false })
    }
}

/// Tries an unreadable Message-ID search answer gets before a move without
/// `MOVE` copies anyway (#2197): it is tried again a few times, as an answer
/// read wrong now may read next time (#1924), but a server whose answers
/// never read must not hold up every later action of the account.
pub(super) const COPY_SEARCH_TRIES: u32 = 4;

/// The UIDs of `op`'s messages whose copy isn't in `to` yet, for a move
/// without `MOVE` before its COPY's OK was saved (#2197). Selects `to`, and
/// the op's folder again on every exit, error or not (#1129).
///
/// The first attempt records `to`'s UIDVALIDITY and UIDNEXT with the op
/// (the store keeps the first one per UIDVALIDITY) and copies everything. A
/// later attempt searches `to` for each message's Message-ID
/// (`UID SEARCH HEADER`, RFC 9051 §6.4.4) at or above that UIDNEXT, and
/// takes a hit of the message's own `RFC822.SIZE` as its copy: it arrived
/// after the first attempt began, so it is this op's copy (or the same
/// message put there by another client meanwhile, which is just as good).
/// A message with the same Message-ID that was there before, an older copy
/// or a stranger's forgery, sits below the floor and never counts, nor does
/// one of another size (a list's copy with a footer). Messages sharing one
/// Message-ID each need a hit of their own.
///
/// `to` renumbered since (a new UIDVALIDITY, RFC 9051 §2.3.1.1): the old
/// floor names nothing now, so nothing is found, the new floor is recorded
/// and every message is copied. A `SELECT` without UIDNEXT records nothing
/// and copies everything, as before #2197; so does a `to` the server won't
/// select (copy-only rights, RFC 4314 `i` without `r`), which takes a COPY
/// all the same. One it refuses only for now (`NO [INUSE]`, RFC 5530 §3)
/// defers the op instead, as a COPY may have run on an earlier attempt,
/// until the op has had [`COPY_SEARCH_TRIES`] attempts; then it is copied
/// into. See
/// [`copies_since`] for a search refused or whose answer can't be read.
async fn not_yet_copied(
    store: &Store,
    session: &mut Session,
    op: &PendingOp,
    to: &str,
) -> Result<Vec<u32>, ChangeError> {
    let all: Vec<u32> = op.messages.iter().map(|m| m.uid).collect();
    let rows = store
        .op_message_ids(op.id, op.folder_id, &op.messages)
        .map_err(|e| ChangeError::Imap(ImapError::Store(e)))?;
    let mut selected = false;
    let found = session
        .in_folder_for_now(to, async |session, target| {
            selected = true;
            let Some(floor) = op
                .target
                .filter(|t| t.uidvalidity == target.uidvalidity)
                .map(|t| t.uidnext)
            else {
                if target.uidnext > 0 {
                    store
                        .set_op_target(
                            op.id,
                            OpTarget {
                                uidvalidity: target.uidvalidity,
                                uidnext: target.uidnext,
                            },
                        )
                        .map_err(|e| ChangeError::Imap(ImapError::Store(e)))?;
                }
                return Ok(all.clone());
            };
            // Copies another queued move's message has are not this op's
            // (#2995).
            let mut claimed: HashSet<u32> = match op.dest_folder_id {
                Some(dest) => store
                    .claimed_copies(dest, target.uidvalidity)
                    .map_err(|e| ChangeError::Imap(ImapError::Store(e)))?
                    .into_iter()
                    .collect(),
                None => HashSet::new(),
            };
            let claimants: Vec<Claimant<'_>> = rows
                .iter()
                .map(|row| Claimant {
                    op: op.id,
                    row,
                    floor,
                })
                .collect();
            let copied =
                copied_since(store, session, &claimants, &mut claimed, op.attempts).await?;
            Ok(op
                .messages
                .iter()
                .zip(copied)
                .filter(|(_, copied)| !copied)
                .map(|(m, _)| m.uid)
                .collect())
        })
        .await;
    match found {
        Err(e @ ChangeError::Imap(_)) if !selected && !e.is_transient() => {
            tracing::info!("destination can't be selected; copying");
            Ok(all)
        }
        // Refused for now: wait, as a COPY may have run on an earlier
        // attempt (even one that recorded no floor, refused as now), but not
        // for good, or the account's later actions would wait with it.
        Err(ChangeError::Refused { transient: true })
            if !selected && op.attempts >= COPY_SEARCH_TRIES =>
        {
            tracing::info!(
                attempts = op.attempts,
                "destination refused for now; copying"
            );
            Ok(all)
        }
        found => found,
    }
}

/// The destination copies taken by a message in one [`finish_half_done`]
/// loop, per destination folder and `UIDVALIDITY` (#2995).
#[derive(Default)]
struct Claims(HashMap<(FolderId, u32), Claimed>);

/// The copies taken in one destination at one `UIDVALIDITY`.
#[derive(Default)]
struct Claimed {
    /// Their UIDs: the ones recorded in the store when first asked for, and
    /// every one found since.
    uids: HashSet<u32>,
    /// The messages of other ops already looked for, so each is given a
    /// copy once (see [`copies_before_renumber`]).
    settled: HashSet<(OpId, MessageId)>,
}

impl Claims {
    /// The copies taken in `dest` at `uidvalidity`, read from the store the
    /// first time.
    fn of(
        &mut self,
        store: &Store,
        dest: FolderId,
        uidvalidity: u32,
    ) -> Result<&mut Claimed, ChangeError> {
        let claimed = match self.0.entry((dest, uidvalidity)) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let uids = store
                    .claimed_copies(dest, uidvalidity)
                    .map_err(|e| ChangeError::Imap(ImapError::Store(e)))?;
                entry.insert(Claimed {
                    uids: uids.into_iter().collect(),
                    settled: HashSet::new(),
                })
            }
        };
        Ok(claimed)
    }
}

/// A message whose copy is looked for in the selected destination: one of
/// `op`'s, copied at `floor` or above.
struct Claimant<'a> {
    op: OpId,
    row: &'a HalfDoneMessage,
    floor: u32,
}

/// For each of `claimants`, in order, whether the selected folder holds its
/// copy at its floor or above (#2197): a hit of [`copies_since`] with the
/// message's own `RFC822.SIZE`. Messages sharing one Message-ID each need a
/// hit of their own. A message without a Message-ID has none.
///
/// A copy is given to one message only (#2995): `claimed` holds the UIDs
/// other messages have already (those recorded in the store for any move
/// into this folder, and those found earlier), and every copy found here is
/// added to it. A message whose copy was recorded is checked by that UID,
/// in one `UID FETCH` for all of them, instead of searched for: its copy is
/// still there when that UID is, not flagged `\Deleted`, with the message's
/// size; otherwise it has none and the record is cleared. One the server
/// gave no answer for (the FETCH refused, or its answer unreadable) is
/// unknown, never no copy: that message is searched for, and its recorded
/// UID still counts as its own. The copies found
/// by search are recorded with their messages, in one transaction, before
/// this returns; if the app stops first, the next pass finds them again by
/// search. With nothing recorded, the only commands are the searches, one
/// per Message-ID, as before.
async fn copied_since(
    store: &Store,
    session: &mut Session,
    claimants: &[Claimant<'_>],
    claimed: &mut HashSet<u32>,
    attempts: u32,
) -> Result<Vec<bool>, ChangeError> {
    let mut copied = vec![false; claimants.len()];
    // What to write down: (op, message, its copy, or `None` to clear one).
    let mut records: Vec<(OpId, MessageId, Option<u32>)> = Vec::new();
    let recorded: Vec<u32> = claimants.iter().filter_map(|c| c.row.copied_uid).collect();
    // Whether each recorded copy was found still there or gone: one the
    // server gave no answer for is looked for by search below, as if
    // unrecorded (#2995 self-review).
    let mut checked = vec![false; claimants.len()];
    if !recorded.is_empty() {
        let live = live_sizes(session, &recorded).await?;
        for ((c, copied), checked) in claimants
            .iter()
            .zip(copied.iter_mut())
            .zip(checked.iter_mut())
        {
            let Some(uid) = c.row.copied_uid else {
                continue;
            };
            let Some(live) = live.as_ref().filter(|live| live.answered(uid)) else {
                continue;
            };
            *checked = true;
            let still = uid >= c.floor
                && live
                    .live
                    .iter()
                    .any(|(u, size)| *u == uid && same_known_size(*size, c.row.size));
            if still {
                *copied = true;
                claimed.insert(uid);
            } else {
                // Gone, or flagged `\Deleted`: no copy now.
                records.push((c.op, c.row.message_id, None));
            }
        }
    }
    // Per Message-ID, its live hits in the folder.
    let mut hits_of: Vec<(&str, Vec<u32>)> = Vec::new();
    for ((c, copied), checked) in claimants
        .iter()
        .zip(copied.iter_mut())
        .zip(checked.iter().copied())
    {
        if checked {
            continue;
        }
        let Some(header) = c.row.message_id_header.as_deref() else {
            continue;
        };
        let index = match hits_of.iter().position(|(h, _)| *h == header) {
            Some(index) => index,
            None => {
                let hits = copies_since(session, header, 0, attempts).await?;
                hits_of.push((header, hits));
                hits_of.len() - 1
            }
        };
        let hits = hits_of
            .get(index)
            .map(|(_, hits)| hits.clone())
            .unwrap_or_default();
        for uid in hits {
            // Its own recorded copy, unchecked, is still its own.
            if uid < c.floor || (claimed.contains(&uid) && Some(uid) != c.row.copied_uid) {
                continue;
            }
            // Another message with the same Message-ID (a list's copy
            // with a footer) is not this move's copy.
            if same_size(session, uid, c.row.size).await? {
                claimed.insert(uid);
                *copied = true;
                records.push((c.op, c.row.message_id, Some(uid)));
                break;
            }
        }
    }
    store
        .record_copied_uids(&records)
        .map_err(|e| ChangeError::Imap(ImapError::Store(e)))?;
    Ok(copied)
}

/// What one `UID FETCH` of recorded copies told (#2995).
struct LiveCopies {
    /// The UID and `RFC822.SIZE` of each one still in the selected folder
    /// and not flagged `\Deleted`.
    live: Vec<(u32, Option<u64>)>,
    /// The answers that could not be read (see
    /// [`mailcrane_imap::FetchedHeaders::skipped`]), by UID where known.
    unread: Vec<Option<u32>>,
}

impl LiveCopies {
    /// Whether the answer tells about `uid`: every answer was read, or none
    /// of those not read was `uid`'s.
    fn answered(&self, uid: u32) -> bool {
        self.unread.iter().all(|u| u.is_some_and(|u| u != uid))
    }
}

/// The recorded copies `uids` still in the selected folder (#2995), in one
/// `UID FETCH`; `None` when the server refused it. A transient failure is
/// returned.
async fn live_sizes(
    session: &mut Session,
    uids: &[u32],
) -> Result<Option<LiveCopies>, ChangeError> {
    let fetched = match session.uid_fetch_headers(uids).await {
        Ok(fetched) => fetched,
        Err(e) => {
            let e = ChangeError::Imap(e);
            return if e.is_transient() { Err(e) } else { Ok(None) };
        }
    };
    let live = fetched
        .messages
        .iter()
        .filter(|m| {
            !m.flags
                .as_ref()
                .is_some_and(|flags| flags.iter().any(|f| f.eq_ignore_ascii_case("\\Deleted")))
        })
        .filter_map(|m| m.uid.map(|uid| (uid, m.size)))
        .collect();
    Ok(Some(LiveCopies {
        live,
        unread: fetched.skipped,
    }))
}

/// Whether a size the server sent is `size`; unknown on either side is not.
fn same_known_size(theirs: Option<u64>, size: Option<i64>) -> bool {
    matches!((theirs, size), (Some(a), Some(b)) if i64::try_from(a).ok() == Some(b))
}

/// The UIDs in the selected folder, at `floor` or above, of messages with
/// Message-ID `header` not flagged `\Deleted` (#2197): a copy deleted in
/// another client and not expunged yet is no copy (#2197 review). A search
/// the server refuses finds none (the message is then copied, as before
/// #2197). One refused only for now (RFC 5530 §3), or whose answer can't be
/// read, is a transient refusal, so nothing is copied on a guess (#1924),
/// until the op has had [`COPY_SEARCH_TRIES`] attempts; then it finds none
/// too.
async fn copies_since(
    session: &mut Session,
    header: &str,
    floor: u32,
    attempts: u32,
) -> Result<Vec<u32>, ChangeError> {
    let answer = match session.uid_search_live_message_id(header).await {
        Ok(answer) => answer,
        Err(ChangeError::Refused { transient: false }) => {
            tracing::info!("Message-ID search refused; copying again");
            return Ok(Vec::new());
        }
        Err(ChangeError::Refused { transient: true }) if attempts >= COPY_SEARCH_TRIES => {
            tracing::info!(attempts, "Message-ID search refused for now; copying again");
            return Ok(Vec::new());
        }
        Err(e) => return Err(e),
    };
    let Some(mut hits) = answer.hits() else {
        if attempts < COPY_SEARCH_TRIES {
            return Err(ChangeError::Refused { transient: true });
        }
        tracing::info!(attempts, "Message-ID search unreadable; copying again");
        return Ok(Vec::new());
    };
    hits.retain(|uid| *uid >= floor);
    hits.sort_unstable();
    hits.dedup();
    Ok(hits)
}

/// Records the copies a `UID COPY` of `op` made, each with the message it
/// copied, as the server's `COPYUID` named them (RFC 4315 §3; #3167): a
/// copy recorded is claimed for that message, so no move of a twin takes it
/// for its own, in this pass or a later one, from this folder or another.
/// Without `COPYUID` (no UIDPLUS) nothing is recorded, and a later pass
/// finds the copies by search as before. The store keeps them only under
/// the destination numbering recorded on the op.
fn record_copies_made(store: &Store, op: &PendingOp, made: Option<CopyUids>) {
    let Some(made) = made else {
        return;
    };
    let copies: Vec<(MessageId, u32)> = made
        .pairs
        .iter()
        .filter_map(|(source, copy)| {
            op.messages
                .iter()
                .find(|m| m.uid == *source)
                .map(|m| (m.message_id, *copy))
        })
        .collect();
    // The copies are made: a failed write must not fail the move. Left
    // unrecorded, they are as a copy without `COPYUID`.
    if let Err(e) = store.record_copies_made(op.id, made.uidvalidity, &copies) {
        tracing::warn!(error = %e, "couldn't record the copies a move made");
    }
}

fn set_step(store: &Store, op: &PendingOp, step: u8) -> Result<(), ChangeError> {
    store
        .set_op_step(op.id, step)
        .map_err(|e| ChangeError::Imap(ImapError::Store(e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_from_five_seconds_up_to_ten_minutes() {
        let waits: Vec<i64> = (1..=9).map(backoff_secs).collect();
        assert_eq!(waits, [5, 10, 20, 40, 80, 160, 320, 600, 600]);
        assert_eq!(backoff_secs(0), 5);
        assert_eq!(backoff_secs(u32::MAX), 600);
    }
}
