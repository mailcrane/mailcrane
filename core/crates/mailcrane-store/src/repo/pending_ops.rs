//! The queue of message actions waiting to be replayed on the server (M1-14).
//!
//! Every function that changes messages does it in one transaction together
//! with the queue, so the mailbox is never half-changed.

use super::narrow;
use crate::{colour_bit, AccountId, FolderId, MessageId, Store, StoreError};
use rusqlite::{params, OptionalExtension, Transaction};

/// Row id of a queued action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OpId(pub i64);

/// What a queued action does on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpKind {
    /// Set `\Seen`.
    MarkRead,
    /// Clear `\Seen`.
    MarkUnread,
    /// Set `\Flagged`.
    Flag,
    /// Clear `\Flagged`.
    Unflag,
    /// Move to the op's destination folder.
    Move,
    /// Set `\Deleted` and expunge (delete for good).
    Expunge,
    /// Set a colour flag's keyword (#262).
    AddKeyword(ColourLabel),
    /// Clear a colour flag's keyword (#262).
    RemoveKeyword(ColourLabel),
    /// Set `$MDNSent` (RFC 3503 §2; RFC 8098 §5): a read receipt was sent
    /// or declined for the message, so it isn't asked for again (#264). The
    /// same `keyword_add` op as a colour, with this keyword. Queued with the
    /// receipt, never by a user action: no Undo, never cleared, and kept on
    /// this device when the server won't store it.
    MarkMdnSent,
    /// Clear `\Deleted` on messages a half-done move had flagged, when the
    /// move's destination folder was removed (#1435). Queued by the store
    /// only, never by the user: no Undo, no report.
    Undelete,
}

/// A colour flag (#262): Thunderbird's tag keywords `$label1` to `$label5`
/// (Important, Work, Personal, To do, Later), so a flag set here shows in
/// Thunderbird and the other way round. The only keywords an action ever
/// writes: no keyword text from outside reaches a server command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ColourLabel {
    Important,
    Work,
    Personal,
    ToDo,
    Later,
}

/// The IMAP keyword that marks a message whose read receipt was sent or
/// declined (RFC 3503 §2). JMAP sends it lower case, as `$mdnsent`
/// (RFC 8621 §4.1.1: keywords are case-insensitive).
pub const MDN_SENT: &str = "$MDNSent";

impl ColourLabel {
    /// Every label, in Thunderbird's order.
    pub const ALL: [ColourLabel; 5] = [
        ColourLabel::Important,
        ColourLabel::Work,
        ColourLabel::Personal,
        ColourLabel::ToDo,
        ColourLabel::Later,
    ];

    /// The IMAP keyword (RFC 9051 §2.3.2), which is also the JMAP one (RFC
    /// 8621 §4.1.1: keywords are case-insensitive, and lower case is what is
    /// sent).
    pub fn keyword(self) -> &'static str {
        match self {
            ColourLabel::Important => "$label1",
            ColourLabel::Work => "$label2",
            ColourLabel::Personal => "$label3",
            ColourLabel::ToDo => "$label4",
            ColourLabel::Later => "$label5",
        }
    }

    /// The label for `keyword`, ignoring case, if it is one.
    pub fn from_keyword(keyword: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|l| l.keyword().eq_ignore_ascii_case(keyword))
    }
}

impl OpKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::MarkRead => "mark_read",
            Self::MarkUnread => "mark_unread",
            Self::Flag => "flag",
            Self::Unflag => "unflag",
            Self::Move => "move",
            Self::Expunge => "expunge",
            Self::AddKeyword(_) => "keyword_add",
            Self::RemoveKeyword(_) => "keyword_remove",
            Self::MarkMdnSent => "keyword_add",
            Self::Undelete => "undelete",
        }
    }

    /// The `keyword` column for this kind.
    fn keyword(self) -> Option<&'static str> {
        match self {
            Self::AddKeyword(l) | Self::RemoveKeyword(l) => Some(l.keyword()),
            Self::MarkMdnSent => Some(MDN_SENT),
            _ => None,
        }
    }

    /// Reads [`KIND`]: `kind`, with `:keyword` for the keyword kinds.
    fn parse(text: &str) -> Result<Self, StoreError> {
        let corrupt = || StoreError::Corrupt { column: "kind" };
        let label = |keyword: &str| ColourLabel::from_keyword(keyword).ok_or_else(corrupt);
        Ok(match text.split_once(':') {
            Some(("keyword_add", k)) if k.eq_ignore_ascii_case(MDN_SENT) => Self::MarkMdnSent,
            Some(("keyword_add", k)) => Self::AddKeyword(label(k)?),
            Some(("keyword_remove", k)) => Self::RemoveKeyword(label(k)?),
            Some(_) => return Err(corrupt()),
            None => match text {
                "mark_read" => Self::MarkRead,
                "mark_unread" => Self::MarkUnread,
                "flag" => Self::Flag,
                "unflag" => Self::Unflag,
                "move" => Self::Move,
                "expunge" => Self::Expunge,
                "undelete" => Self::Undelete,
                _ => return Err(corrupt()),
            },
        })
    }

    /// The flag action that undoes this one, if it is a flag action.
    pub fn opposite(self) -> Option<Self> {
        match self {
            Self::MarkRead => Some(Self::MarkUnread),
            Self::MarkUnread => Some(Self::MarkRead),
            Self::Flag => Some(Self::Unflag),
            Self::Unflag => Some(Self::Flag),
            Self::AddKeyword(l) => Some(Self::RemoveKeyword(l)),
            Self::RemoveKeyword(l) => Some(Self::AddKeyword(l)),
            Self::Move | Self::Expunge | Self::Undelete | Self::MarkMdnSent => None,
        }
    }
}

/// One message an action applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpMessage {
    /// The local row (which may since have been deleted by a sync).
    pub message_id: MessageId,
    /// Its UID in the op's folder.
    pub uid: u32,
}

/// A queued action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingOp {
    pub id: OpId,
    pub account_id: AccountId,
    pub kind: OpKind,
    /// The folder the messages are in.
    pub folder_id: FolderId,
    /// Where they go, for [`OpKind::Move`].
    pub dest_folder_id: Option<FolderId>,
    /// Progress through a multi-command action; 0 at the start.
    pub step: u8,
    /// Attempts so far: each send counts one when it starts (#655), so
    /// this includes one that may still be in progress or was cut short.
    pub attempts: u32,
    /// Unix seconds before which it isn't tried again.
    pub next_attempt_at: i64,
    /// For a move without `MOVE`: the destination's `UIDVALIDITY` and
    /// `UIDNEXT` (RFC 9051 §2.3.1.1) recorded before its first `UID COPY`
    /// (#2197), so a replay can tell a copy that COPY made from older
    /// messages. `None` until recorded ([`Store::set_op_target`]).
    pub target: Option<OpTarget>,
    pub messages: Vec<OpMessage>,
}

/// A destination's `UIDVALIDITY` and its `UIDNEXT` at one moment (see
/// [`PendingOp::target`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpTarget {
    pub uidvalidity: u32,
    pub uidnext: u32,
}

/// Both columns of [`PendingOp::target`], or `None` unless both are there
/// and fit a `u32`.
fn op_target(uidvalidity: Option<i64>, uidnext: Option<i64>) -> Option<OpTarget> {
    Some(OpTarget {
        uidvalidity: u32::try_from(uidvalidity?).ok()?,
        uidnext: u32::try_from(uidnext?).ok()?,
    })
}

/// One action for [`Store::queue_ops`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewOp {
    pub account: AccountId,
    pub kind: OpKind,
    /// The folder the messages are in.
    pub folder: FolderId,
    /// Where they go, for [`OpKind::Move`].
    pub dest: Option<FolderId>,
    pub messages: Vec<OpMessage>,
}

/// What [`Store::cancel_queued_many`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CancelReport {
    /// Messages whose action was taken back.
    pub undone: u32,
    /// Messages whose action had already been tried (or had none).
    pub too_late: u32,
    /// The folders of the undone messages, each once.
    pub folders: Vec<FolderId>,
}

/// What [`Store::queue_ops`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueuedOps {
    /// Each op in order, `None` where every message cancelled out or was
    /// skipped.
    pub ids: Vec<Option<OpId>>,
    /// Messages left out because a wake is moving them (#544).
    pub skipped_waking: Vec<MessageId>,
}

/// Whether `message` is a copy that a wake of `account` is moving back right
/// now (past its first step): the one in Snoozed, or the one in the wake's
/// destination, chosen as the wake chooses it (`wake_destination_sql!`, #610):
/// its original folder while that exists, else the Inbox by role, else the
/// folder named INBOX. A copy in the Inbox isn't locked when the wake goes back
/// to another folder. Move and expunge of such
/// a copy are refused until the wake lands ([`StoreError::Waking`]). Other
/// copies of the same Message-ID, such as Gmail's All Mail or a Sent copy,
/// can still be moved. The apps ask the same question to disable those
/// actions (#504). Snoozed is matched by `snoozed_folder_sql!`, mailcrane-core's rule (#653).
///
/// Before the move back starts (step 0) the copy in Snoozed, which the
/// wake's destination lists until then (`woken_rows`, #1840), is not
/// locked: a move or delete of it is queued, the wake waits for it and then
/// finds Snoozed empty (#459), so the user's action replaces the wake.
/// On an account with no snooze replay (#1918), a copy in Snoozed that a
/// queued move is taking out of it, with no snooze left (the move a wake or
/// unsnooze queued, not one the user queued while it was snoozed), is
/// locked: the destination lists it, and a second move of it would cross
/// the first.
fn waking_copy(
    conn: &rusqlite::Connection,
    message: MessageId,
    account: AccountId,
) -> Result<bool, StoreError> {
    Ok(conn.query_row(
        concat!(
            "SELECT EXISTS (SELECT 1 FROM snoozes s JOIN messages msg \
             ON msg.message_id_header = s.message_id_header \
             JOIN folders f ON f.id = msg.folder_id \
             WHERE msg.id = ?1 AND s.account_id = ?2 AND f.account_id = ?2 \
             AND s.state = 'to_wake' AND s.step > 0 AND (f.id = ",
            wake_destination_sql!(),
            " OR ",
            snoozed_folder_sql!(),
            ")) OR EXISTS (SELECT 1 FROM messages msg \
             JOIN folders f ON f.id = msg.folder_id \
             JOIN accounts a ON a.id = f.account_id \
             JOIN pending_op_messages pm ON pm.message_id = msg.id AND pm.uid = msg.uid \
             JOIN pending_ops o ON o.id = pm.op_id AND o.folder_id = msg.folder_id \
             WHERE msg.id = ?1 AND f.account_id = ?2 AND o.kind = 'move' \
             AND NOT EXISTS (SELECT 1 FROM snoozes z WHERE z.account_id = f.account_id \
               AND z.message_id_header = msg.message_id_header) AND NOT ",
            snooze_replay_sql!("a"),
            " AND ",
            snoozed_folder_sql!(),
            ")"
        ),
        params![message.0, account.0],
        |r| r.get(0),
    )?)
}

/// [`Store::queue_op`]'s work inside an open transaction, the op due at
/// `due` (#640).
#[allow(clippy::too_many_arguments)]
pub(crate) fn queue_in_tx(
    tx: &Transaction<'_>,
    account: AccountId,
    kind: OpKind,
    folder: FolderId,
    dest: Option<FolderId>,
    messages: &[OpMessage],
    now: i64,
    due: i64,
) -> Result<Option<OpId>, StoreError> {
    // Read in this transaction, before anything changes, so no wake can
    // start in between (lead's decision on G6).
    if matches!(kind, OpKind::Move | OpKind::Expunge) {
        for m in messages {
            if waking_copy(tx, m.message_id, account)? {
                return Err(StoreError::Waking);
            }
        }
    }
    apply_and_queue_in_tx(tx, account, kind, folder, dest, messages, now, due)
}

/// [`queue_in_tx`] after its waking check: applies the action locally and
/// queues it, due at `due` (#640). [`Store::queue_ops`] calls it directly for messages it has
/// already checked in the same transaction (#544 review).
#[allow(clippy::too_many_arguments)]
fn apply_and_queue_in_tx(
    tx: &Transaction<'_>,
    account: AccountId,
    kind: OpKind,
    folder: FolderId,
    dest: Option<FolderId>,
    messages: &[OpMessage],
    now: i64,
    due: i64,
) -> Result<Option<OpId>, StoreError> {
    // A clear records, per message, whether its row showed the colour kept on
    // this device and its Message-ID, so a cancel, an Undo or a refusal can put
    // it back on that row (#999, #1156). Worked out for every message before
    // any row changes (#1027 review). Where the keyword was, too (#1053): an
    // Undo or a refusal of the clear puts it back in the server mirror only if
    // it was there. A set records whether its folder hid the kept copy, which
    // it shows again: an Undo of the set hides it again (#1156).
    let mut records: Vec<(bool, Option<String>, bool)> = Vec::with_capacity(messages.len());
    for m in messages {
        records.push(match kind {
            OpKind::RemoveKeyword(label) => (
                kept_on_device(tx, folder, *m, label)?,
                row_header(tx, folder, *m)?,
                in_mirror(tx, folder, *m, label)?,
            ),
            OpKind::AddKeyword(label) => {
                let header = row_header(tx, folder, *m)?;
                let hidden = match &header {
                    Some(h) => show_hidden_copy(tx, account.0, h, folder, label)?,
                    None => false,
                };
                (hidden, header, true)
            }
            _ => (false, None, true),
        });
    }
    let mut kept: Vec<(OpMessage, bool, Option<String>, bool)> = Vec::new();
    let deleting = match (kind, dest) {
        (OpKind::Expunge, _) => true,
        (OpKind::Move, Some(to)) => tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM folders WHERE id = ?1 AND role IN ('trash', 'junk'))",
            params![to.0],
            |r| r.get(0),
        )?,
        _ => false,
    };
    for (m, (kept_here, kept_header, mirrored)) in messages.iter().zip(records) {
        if deleting {
            forget_snooze_snapshot(tx, account, *m)?;
        }
        apply_local(tx, kind, folder, *m)?;
        if kind == OpKind::MarkRead {
            // Read after a wake was due: the read wins over the wake's
            // "mark unread" (#459).
            tx.execute(
                "UPDATE snoozes SET mark_unread = 0 WHERE account_id = ?2 \
                 AND state = 'to_wake' AND message_id_header = \
                 (SELECT message_id_header FROM messages WHERE id = ?1)",
                params![m.message_id.0, account.0],
            )?;
        }
        // An opposite action (read and unread, star and unstar, a colour set and clear) queued
        // behind an untried one doesn't cancel it: both are sent, in order, so the user's last
        // action wins on the server too. Cancelling assumed the server didn't change in between,
        // and only the server knows (#1112, the lead's decision; it replaces #999/#1027's cancel).
        kept.push((*m, kept_here, kept_header, mirrored));
    }
    Ok(if kept.is_empty() {
        None
    } else {
        tx.execute(
            "INSERT INTO pending_ops (account_id, kind, folder_id, dest_folder_id, \
                 next_attempt_at, created_at, keyword) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                account.0,
                kind.as_str(),
                folder.0,
                dest.map(|d| d.0),
                due.max(now),
                now,
                kind.keyword()
            ],
        )?;
        let op = tx.last_insert_rowid();
        let mut insert = tx.prepare(
            "INSERT OR IGNORE INTO pending_op_messages \
                 (op_id, message_id, uid, kept_here, kept_header, in_mirror) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for (m, kept_here, kept_header, mirrored) in &kept {
            insert.execute(params![
                op,
                m.message_id.0,
                m.uid,
                kept_here,
                kept_header,
                mirrored
            ])?;
        }
        // #1476: a draft whose copy this deletes or moves away goes with it.
        if matches!(kind, OpKind::Move | OpKind::Expunge) {
            super::drafts::mark_retired_in_tx(tx, op)?;
        }
        Some(OpId(op))
    })
}

/// [`Store::cancel_queued`]'s work inside an open transaction.
fn cancel_in_tx(tx: &Transaction<'_>, message: MessageId) -> Result<Option<FolderId>, StoreError> {
    // Only an action queued for the message the row holds now: row ids are
    // reused, so an older action may name an id that is another message
    // now (#503). Never an undelete: the store queued it, not the user
    // (#1435), and undoing it would leave `\Deleted` on the server.
    // Nor `$MDNSent` (#264): the receipt it goes with can't be taken back.
    cancel_matching(
        tx,
        message,
        "o.kind <> 'undelete' AND NOT (o.kind = 'keyword_add' \
         AND lower(coalesce(o.keyword, '')) = '$mdnsent')",
        params![message.0],
    )
}

/// Cancels the move back a device wake queued on `message`, its row in
/// Snoozed (#1918), with the "mark unread" queued just before it, in `tx`
/// (#1931 review): found by kind and folder, so an action the user queued
/// on the woken row after it (reading it, starring it) doesn't hide it, and
/// stays queued; the row's read state is then the newest queued read or
/// unread, if any. `false`, with nothing changed, when there is no such
/// move, another move or delete is queued on the row too, or the replay has
/// tried the move or its "mark unread".
pub(crate) fn cancel_wake_move_in_tx(
    tx: &Transaction<'_>,
    message: MessageId,
) -> Result<bool, StoreError> {
    const ON_ROW: &str = "FROM pending_ops o \
         JOIN pending_op_messages pm ON pm.op_id = o.id \
         JOIN messages m ON m.id = pm.message_id \
           AND m.folder_id = o.folder_id AND m.uid = pm.uid \
         WHERE pm.message_id = ?1";
    let moves: Vec<(i64, i64, bool)> = tx
        .prepare(&format!(
            "SELECT o.id, o.created_at, o.attempts = 0 AND o.step = 0 {ON_ROW} \
             AND o.kind IN ('move', 'expunge')"
        ))?
        .query_map(params![message.0], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<Result<_, _>>()?;
    let [(moved, created, true)] = moves[..] else {
        return Ok(false);
    };
    let is_move: bool = tx.query_row(
        "SELECT kind = 'move' FROM pending_ops WHERE id = ?1",
        params![moved],
        |r| r.get(0),
    )?;
    if !is_move {
        return Ok(false);
    }
    // `move_back_on_device` queues its "mark unread" right before the move,
    // in the same transaction: the id just below, created at the same time.
    let unread: Option<(i64, bool)> = match moved.checked_sub(1) {
        Some(below) => tx
            .query_row(
                &format!(
                    "SELECT o.id, o.attempts = 0 AND o.step = 0 {ON_ROW} \
                     AND o.id = ?2 AND o.kind = 'mark_unread' AND o.created_at = ?3"
                ),
                params![message.0, below, created],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?,
        None => None,
    };
    if matches!(unread, Some((_, false))) {
        return Ok(false);
    }
    if cancel_matching(tx, message, "o.id = ?2", params![message.0, moved])?.is_none() {
        return Ok(false);
    }
    if let Some((op, _)) = unread {
        cancel_matching(tx, message, "o.id = ?2", params![message.0, op])?;
        // A read or unread the user queued since stays queued, and the row
        // shows it, not the state from before the wake.
        tx.execute(
            &format!(
                "UPDATE messages SET seen = (SELECT o.kind = 'mark_read' {ON_ROW} \
                   AND o.kind IN ('mark_read', 'mark_unread') ORDER BY o.id DESC LIMIT 1) \
                 WHERE id = ?1 AND EXISTS (SELECT 1 {ON_ROW} \
                   AND o.kind IN ('mark_read', 'mark_unread'))"
            ),
            params![message.0],
        )?;
    }
    Ok(true)
}

/// Cancels the newest action queued on `message` (its row as it is now)
/// that matches `filter`, an SQL condition on `pending_ops o` with
/// `message`'s id as `?1`, if the replay hasn't tried it: its local change
/// is undone and it is taken off the queue. The cancelled action's folder,
/// or `None` when there is none or it was tried.
fn cancel_matching(
    tx: &Transaction<'_>,
    message: MessageId,
    filter: &str,
    params: &[&dyn rusqlite::ToSql],
) -> Result<Option<FolderId>, StoreError> {
    let latest: Option<(i64, String, i64, u32)> = tx
        .query_row(
            &format!(
                "SELECT o.id, {O_KIND}, o.folder_id, pm.uid FROM pending_ops o \
                 JOIN pending_op_messages pm ON pm.op_id = o.id \
                 JOIN messages m ON m.id = pm.message_id \
                   AND m.folder_id = o.folder_id AND m.uid = pm.uid \
                 WHERE pm.message_id = ?1 AND {filter} \
                 ORDER BY o.id DESC LIMIT 1"
            ),
            params,
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((op, kind, folder, uid)) = latest else {
        return Ok(None);
    };
    let untried: bool = tx.query_row(
        "SELECT attempts = 0 AND step = 0 FROM pending_ops WHERE id = ?1",
        params![op],
        |r| r.get(0),
    )?;
    if !untried {
        return Ok(None);
    }
    let target = OpMessage {
        message_id: message,
        uid,
    };
    revert_local(tx, op, OpKind::parse(&kind)?, FolderId(folder), target)?;
    tx.execute(
        "DELETE FROM pending_op_messages WHERE op_id = ?1 AND message_id = ?2",
        params![op, message.0],
    )?;
    tx.execute(
        "DELETE FROM pending_ops WHERE id = ?1 AND NOT EXISTS \
             (SELECT 1 FROM pending_op_messages WHERE op_id = ?1)",
        params![op],
    )?;
    Ok(Some(FolderId(folder)))
}

/// An op's kind as [`OpKind::parse`] reads it: `kind`, with `:keyword` for
/// the keyword kinds (#262). [`O_KIND`] is the same for the alias `o`.
const KIND: &str = "(kind || coalesce(':' || keyword, ''))";
const O_KIND: &str = "(o.kind || coalesce(':' || o.keyword, ''))";

/// Whether account `a` (an alias of `accounts`) has server work its replay
/// can carry out now (#1828): `server_work!` while `signed_in!`. Shared by
/// [`Store::accounts_with_server_work`] and [`Store::has_server_work`], so
/// the two never drift.
const HAS_SERVER_WORK: &str = concat!("(", signed_in!(), ") AND (", server_work!(), ")");

/// `server_work!` that waits only for the user to sign in again (#1828).
const WAITS_FOR_SIGN_IN: &str = concat!("NOT (", signed_in!(), ") AND (", server_work!(), ")");

/// Work for account `a`'s replay, by account kind (#1828):
/// - a queued action, for every account: a local-only account's replay
///   completes its due actions on the device, with no session;
/// - a folder a move went to that still owes its sync (#1448), for an
///   account with a server (IMAP or JMAP);
/// - a snooze not carried out yet, a Sent copy still to save, or a changed
///   draft, for an IMAP account only: a JMAP replay does actions and the
///   synced moves alone (M3-04). Not a draft parked until an edit
///   (`DRAFT_PARKED`, #2574): no try can upload it before then.
macro_rules! server_work {
    () => {
        concat!(
            "EXISTS (SELECT 1 FROM pending_ops p WHERE p.account_id = a.id) \
             OR (a.local_only = 0 AND EXISTS (SELECT 1 FROM moved_into_unsynced u \
                 JOIN folders f ON f.id = u.folder_id WHERE f.account_id = a.id)) \
             OR (",
            snooze_replay_sql!("a"),
            " AND ( \
                 EXISTS (SELECT 1 FROM snoozes s \
                     WHERE s.account_id = a.id AND s.state <> 'snoozed') \
                 OR EXISTS (SELECT 1 FROM outbox o WHERE o.account_id = a.id \
                     AND o.state = 'sent' AND o.sent_copy = 'pending') \
                 OR EXISTS (SELECT 1 FROM drafts d \
                     WHERE d.account_id = a.id AND d.dirty <> 0 \
                     AND d.next_attempt_at <> 9223372036854775807)))"
        )
    };
}
use server_work;

/// Whether account `a` may use the login its replay needs (#1828). One with a
/// server that is signed out of it isn't tried until the user signs in
/// (#766): `receiving` for IMAP (the session is IMAP; Sent copies go up over
/// it too), and either JMAP password scope (`JMAP_PASSWORD_SCOPES` in
/// mailcrane-ffi's `sync/jmap.rs`, #1814). A local-only account never signs
/// in, so a stray row changes nothing for it.
macro_rules! signed_in {
    () => {
        "a.local_only = 1 OR NOT EXISTS (SELECT 1 FROM sign_in_needed n \
         WHERE n.account_id = a.id AND (n.scope = 'receiving' \
             OR (a.protocol = 'jmap' AND n.scope = 'sending')))"
    };
}
use signed_in;

/// The rows a queued action may change: `m`'s row only while it is still
/// that UID of the action's folder. Row ids are reused once a row is
/// deleted, so an undo or a revert that runs later could otherwise change
/// another message that took the id (#503).
const SAME_MESSAGE: &str = "WHERE id = ?1 AND folder_id = ?2 AND uid = ?3";

/// `keywords_json` with keyword `?4` added (`add`) or removed, compared
/// without case; every other keyword is kept as it is (#262). Unreadable
/// JSON counts as no keywords, never an error. `colour` is the label when `?4` is a colour
/// keyword, `None` for any other (see [`json_list_with`]).
fn keywords_with(add: bool, colour: Option<ColourLabel>) -> String {
    json_list_with("keywords_json", add, colour)
}

/// [`keywords_with`] for any JSON keyword column.
///
/// A colour keyword (`colour` is its label, #1124) is added only if
/// [`colour_mask`](crate::colour_mask), the scanner every reader of colours uses (the row
/// dots, `label:`), doesn't already see it, and goes at the front of the list: `json_each`
/// decodes JSON escapes the scanner skips and has no 256-element cap, so a list the SQL
/// calls "has it" could still read as "no colour" and the set would do nothing. A remove drops
/// every element equal to it without case, as it always did. Any other keyword keeps the
/// plain case-insensitive check and is appended.
fn json_list_with(column: &str, add: bool, colour: Option<ColourLabel>) -> String {
    // Anything but a JSON array (invalid text, an object, a scalar, null) reads as the empty list.
    let list = format!(
        "CASE WHEN json_valid({column}) THEN \
         CASE WHEN json_type({column}) = 'array' THEN {column} ELSE '[]' END ELSE '[]' END"
    );
    if let (true, Some(label)) = (add, colour) {
        let bit = colour_bit(label);
        return format!(
            "CASE WHEN colour_mask({column}) & {bit} <> 0 THEN {column} ELSE \
             '[' || json_quote(?4) || CASE WHEN json_array_length({list}) > 0 THEN ',' ELSE '' END \
             || substr(json({list}), 2) END"
        );
    }
    if add {
        format!(
            "CASE WHEN EXISTS (SELECT 1 FROM json_each({list}) WHERE lower(value) = lower(?4)) \
             THEN {column} ELSE json_insert({list}, '$[#]', ?4) END"
        )
    } else {
        format!(
            "coalesce((SELECT json_group_array(value) FROM json_each({list}) \
             WHERE lower(value) <> lower(?4)), '[]')"
        )
    }
}

/// Keeps (`on`) or drops `label` on this device only for `m` (#262 part A2),
/// inside `tx`: in `local_colours` by its Message-ID, so it survives what
/// replaces the row, and on every row of the message in the account. A row
/// without a Message-ID keeps it on itself only. Nothing if the row no
/// longer holds `m` (`SAME_MESSAGE`).
fn local_colour_in(
    tx: &Transaction<'_>,
    folder: FolderId,
    m: OpMessage,
    label: ColourLabel,
    on: bool,
) -> Result<(), StoreError> {
    local_colour_in_session(tx, folder, m, label, on, None)
}

/// Keeps `$MDNSent` on this device for `m` (#264), as a colour the server
/// can't store is kept (#262 part A2): in `local_colours` by its Message-ID,
/// so it survives a resync, a move or a folder reset, and on every row of the
/// message in the account; a row without a Message-ID keeps it on itself.
/// Never dropped again. Returns whether the row still holds `m`.
fn keep_mdn_sent_in(
    tx: &Transaction<'_>,
    folder: FolderId,
    m: OpMessage,
) -> Result<bool, StoreError> {
    let row: Option<(Option<String>, i64)> = tx
        .query_row(
            &format!(
                "SELECT message_id_header, (SELECT account_id FROM folders WHERE id = ?2) \
                 FROM messages {SAME_MESSAGE}"
            ),
            params![m.message_id.0, folder.0, m.uid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((header, account)) = row else {
        return Ok(false);
    };
    match header.filter(|h| !h.is_empty()) {
        Some(header) => {
            tx.execute(
                "INSERT OR IGNORE INTO local_colours (account_id, message_id_header) \
                 VALUES (?1, ?2)",
                params![account, header],
            )?;
            tx.execute(
                &format!(
                    "UPDATE local_colours SET keywords_json = {} \
                     WHERE account_id = ?1 AND message_id_header = ?2",
                    json_list_with("keywords_json", true, None).replace("?4", "?3")
                ),
                params![account, header, MDN_SENT],
            )?;
            materialize(tx, account, &header)?;
        }
        None => {
            tx.execute(
                &format!(
                    "UPDATE messages SET local_keywords_json = {} {SAME_MESSAGE}",
                    json_list_with("local_keywords_json", true, None)
                ),
                params![m.message_id.0, folder.0, m.uid, MDN_SENT],
            )?;
        }
    }
    Ok(true)
}

/// Whether `m`'s row has `$MDNSent`, from the server or kept on this device
/// (#264). `None` when the row no longer holds `m`.
pub(crate) fn has_mdn_sent(
    tx: &Transaction<'_>,
    folder: FolderId,
    m: OpMessage,
) -> Result<Option<bool>, StoreError> {
    let has = |column: &str| {
        format!(
            "EXISTS (SELECT 1 FROM json_each(CASE WHEN json_valid({column}) THEN {column} \
             ELSE '[]' END) WHERE lower(value) = lower(?4))"
        )
    };
    Ok(tx
        .query_row(
            &format!(
                "SELECT {} OR {} FROM messages {SAME_MESSAGE}",
                has("keywords_json"),
                has("local_keywords_json")
            ),
            params![m.message_id.0, folder.0, m.uid, MDN_SENT],
            |r| r.get(0),
        )
        .optional()?)
}

/// [`local_colour_in`], recording `session` as the connection that kept the
/// copy when it's given (#1023). Without one, the recorded connection is left
/// as it was: an Undo that puts a copy back proves nothing either way.
fn local_colour_in_session(
    tx: &Transaction<'_>,
    folder: FolderId,
    m: OpMessage,
    label: ColourLabel,
    on: bool,
    session: Option<i64>,
) -> Result<(), StoreError> {
    let row: Option<(Option<String>, i64)> = tx
        .query_row(
            &format!(
                "SELECT message_id_header, (SELECT account_id FROM folders WHERE id = ?2)                  FROM messages {SAME_MESSAGE}"
            ),
            params![m.message_id.0, folder.0, m.uid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((header, account)) = row else {
        return Ok(());
    };
    match header.filter(|h| !h.is_empty()) {
        Some(header) => {
            local_colour_by_header(tx, account, &header, folder, label, on, false)?;
            if let (true, Some(session)) = (on, session) {
                tx.execute(
                    &format!(
                        "UPDATE local_colours SET kept_sessions_json = {} \
                         WHERE account_id = ?1 AND message_id_header = ?2",
                        session_set("kept_sessions_json")
                    ),
                    params![account, header, label.keyword(), session],
                )?;
            }
        }
        None => {
            tx.execute(
                &format!(
                    "UPDATE messages SET local_keywords_json = {} {SAME_MESSAGE}",
                    json_list_with("local_keywords_json", on, Some(label))
                ),
                params![m.message_id.0, folder.0, m.uid, label.keyword()],
            )?;
            if let (true, Some(session)) = (on, session) {
                tx.execute(
                    &format!(
                        "UPDATE messages SET local_kept_sessions_json = {} {SAME_MESSAGE}",
                        session_set_at("local_kept_sessions_json", 4, 5)
                    ),
                    params![m.message_id.0, folder.0, m.uid, label.keyword(), session],
                )?;
            }
        }
    }
    Ok(())
}

/// SQL for `column` (a JSON object, keyword to session) with key `?3` set to `?4` (#1129).
fn session_set(column: &str) -> String {
    session_set_at(column, 3, 4)
}

/// [`session_set`] with the keyword and the session at parameters `key` and `value`. The key is
/// lowercase, as every keyword this app writes; a malformed column starts again empty.
fn session_set_at(column: &str, key: usize, value: usize) -> String {
    format!(
        "json_set(CASE WHEN json_valid({column}) AND json_type({column}) = 'object' \
         THEN {column} ELSE '{{}}' END, '$.\"' || lower(?{key}) || '\"', ?{value})"
    )
}

/// SQL reading `label`'s keeping session from `column` (a JSON object), NULL when none is
/// recorded or the column is malformed (#1129).
fn session_of(column: &str, label: ColourLabel) -> String {
    format!(
        "CASE WHEN json_valid({column}) AND json_type({column}) = 'object' \
         THEN json_extract({column}, '$.\"{}\"') END",
        label.keyword().to_ascii_lowercase()
    )
}

/// Shows (`on`) or hides `label` from the copy kept on this device for the message with
/// Message-ID `header` in `account`, on its rows in `folder` only (#1156): the copy is shared by
/// Message-ID (#999), and each folder's rows show what the user last chose there.
///
/// Shown: the shared copy gets the label if it lacked it, and this folder's hide goes. A set
/// (`restore` false) shows it on the other copies too, as before #1156; an Undo or a refused
/// clear (`restore`) puts it back only where it was, so every other folder, where none showed
/// it, hides it. Hidden: while a row in another folder still shows the shared copy, this folder
/// hides it; on the last folder showing it, the label leaves the shared copy and every hide of
/// it goes ([`drop_shared`]).
///
/// A restore whose folder has no row of the message left (its row was moved or deleted before
/// the refusal) does nothing when the shared copy lacks the label: there's no row to show it on,
/// and putting it back would only hide it on every other row (#1156 review).
///
/// The override is per folder, not per row: two rows of one message in the same folder (a
/// cross-posted list mail) still share one setting there.
fn local_colour_by_header(
    tx: &Transaction<'_>,
    account: i64,
    header: &str,
    folder: FolderId,
    label: ColourLabel,
    on: bool,
    restore: bool,
) -> Result<(), StoreError> {
    let keyword = label.keyword().to_ascii_lowercase();
    let shared = shared_has(tx, account, header, label)?;
    if on {
        if !shared && restore && !folder_has(tx, folder, header)? {
            return Ok(());
        }
        if !shared {
            set_shared(tx, account, header, label, true)?;
        }
        if !shared && restore {
            tx.execute(
                "INSERT OR IGNORE INTO local_colour_hidden \
                 (account_id, folder_id, message_id_header, label) \
                 SELECT DISTINCT ?1, m.folder_id, ?2, ?4 FROM messages m \
                 JOIN folders f ON f.id = m.folder_id \
                 WHERE f.account_id = ?1 AND m.message_id_header = ?2 AND m.folder_id <> ?3",
                params![account, header, folder.0, keyword],
            )?;
        }
        tx.execute(
            "DELETE FROM local_colour_hidden WHERE account_id = ?1 AND folder_id = ?3 \
             AND message_id_header = ?2 AND label = ?4",
            params![account, header, folder.0, keyword],
        )?;
        return materialize(tx, account, header);
    }
    let elsewhere: bool = shared
        && tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM messages m JOIN folders f ON f.id = m.folder_id \
             WHERE f.account_id = ?1 AND m.message_id_header = ?2 AND m.folder_id <> ?3 \
             AND NOT EXISTS (SELECT 1 FROM local_colour_hidden x WHERE x.account_id = ?1 \
               AND x.folder_id = m.folder_id AND x.message_id_header = ?2 AND x.label = ?4))",
            params![account, header, folder.0, keyword],
            |r| r.get(0),
        )?;
    if !elsewhere {
        return drop_shared(tx, account, header, label);
    }
    tx.execute(
        "INSERT OR IGNORE INTO local_colour_hidden \
         (account_id, folder_id, message_id_header, label) VALUES (?1, ?3, ?2, ?4)",
        params![account, header, folder.0, keyword],
    )?;
    materialize(tx, account, header)
}

/// Whether `folder` holds a row of the message with Message-ID `header`.
fn folder_has(tx: &Transaction<'_>, folder: FolderId, header: &str) -> Result<bool, StoreError> {
    Ok(tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM messages WHERE folder_id = ?1 AND message_id_header = ?2)",
        params![folder.0, header],
        |r| r.get(0),
    )?)
}

/// Drops `label` from the copy kept on this device for `header` in `account`, and every hide of
/// it (#1156): nothing is left to hide.
fn drop_shared(
    tx: &Transaction<'_>,
    account: i64,
    header: &str,
    label: ColourLabel,
) -> Result<(), StoreError> {
    set_shared(tx, account, header, label, false)?;
    tx.execute(
        "DELETE FROM local_colour_hidden WHERE account_id = ?1 AND message_id_header = ?2 \
         AND label = ?3",
        params![account, header, label.keyword().to_ascii_lowercase()],
    )?;
    materialize(tx, account, header)
}

/// Whether the copy kept on this device for `header` in `account` holds `label`.
fn shared_has(
    tx: &Transaction<'_>,
    account: i64,
    header: &str,
    label: ColourLabel,
) -> Result<bool, StoreError> {
    Ok(tx
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM json_each(CASE WHEN json_valid(keywords_json) \
             THEN keywords_json ELSE '[]' END) WHERE lower(value) = lower(?3)) \
             FROM local_colours WHERE account_id = ?1 AND message_id_header = ?2",
            params![account, header, label.keyword()],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(false))
}

/// Adds (`on`) or removes `label` in the copy kept on this device for `header` in `account`.
fn set_shared(
    tx: &Transaction<'_>,
    account: i64,
    header: &str,
    label: ColourLabel,
    on: bool,
) -> Result<(), StoreError> {
    tx.execute(
        "INSERT OR IGNORE INTO local_colours (account_id, message_id_header) VALUES (?1, ?2)",
        params![account, header],
    )?;
    tx.execute(
        &format!(
            "UPDATE local_colours SET keywords_json = {} \
             WHERE account_id = ?1 AND message_id_header = ?2",
            json_list_with("keywords_json", on, Some(label)).replace("?4", "?3")
        ),
        params![account, header, label.keyword()],
    )?;
    Ok(())
}

/// What every row of `header` in `account` shows from the copy kept on this device, written to
/// its `local_keywords_json` (#1156): the shared copy, less what is hidden in the row's folder.
/// The one place it's worked out (with 0041's trigger, for a row that arrives): the list and
/// thread rows, the open message, `label:` search and the FFI rows all read that column.
fn materialize(tx: &Transaction<'_>, account: i64, header: &str) -> Result<(), StoreError> {
    tx.execute(
        "UPDATE messages SET local_keywords_json = coalesce((SELECT json_group_array(j.value) \
         FROM local_colours lc JOIN json_each(CASE WHEN json_valid(lc.keywords_json) \
           THEN lc.keywords_json ELSE '[]' END) j \
         WHERE lc.account_id = ?1 AND lc.message_id_header = ?2 \
           AND NOT EXISTS (SELECT 1 FROM local_colour_hidden x WHERE x.account_id = ?1 \
             AND x.folder_id = messages.folder_id AND x.message_id_header = ?2 \
             AND x.label = lower(j.value))), '[]') \
         WHERE message_id_header = ?2 AND folder_id IN (SELECT id FROM folders WHERE account_id = ?1)",
        params![account, header],
    )?;
    Ok(())
}

/// The Message-IDs of `folder`'s rows that `filter` (an SQL condition on `m`, with `?1` the
/// folder) picks, read before they are deleted, for [`forget_expunged`] and [`carry_hidden`].
fn headers_of(
    tx: &Transaction<'_>,
    folder: FolderId,
    filter: &str,
    extra: Option<i64>,
) -> Result<Vec<String>, StoreError> {
    let mut stmt = tx.prepare(&format!(
        "SELECT DISTINCT m.message_id_header FROM messages m WHERE m.folder_id = ?1 \
         AND m.message_id_header IS NOT NULL AND m.message_id_header <> '' AND ({filter})"
    ))?;
    let mut args = vec![folder.0];
    args.extend(extra);
    let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// A delete of `m`'s row in its account's Snoozed folder (an expunge, or a
/// move to Trash or Junk) is being queued (#1417 review): the snooze forgets
/// the subject and sender it kept for its "back from snooze" notice (#1386),
/// so a message the user deleted never shows its text in one. A move to any
/// other folder keeps them. An Undo or a refusal leaves the row in Snoozed,
/// which fills a notice as before the snapshot existed. Not a snooze still
/// hiding a row elsewhere (`local_message_id`): that one is being made from
/// another copy, which the user still has.
fn forget_snooze_snapshot(
    tx: &Transaction<'_>,
    account: AccountId,
    m: OpMessage,
) -> Result<(), StoreError> {
    tx.execute(
        concat!(
            "UPDATE snoozes SET subject = '', sender = '' WHERE account_id = ?2 \
             AND local_message_id IS NULL AND message_id_header = \
             (SELECT msg.message_id_header FROM messages msg JOIN folders f \
             ON f.id = msg.folder_id WHERE msg.id = ?1 AND f.account_id = ?2 AND ",
            snoozed_folder_sql!(),
            ")"
        ),
        params![m.message_id.0, account.0],
    )?;
    Ok(())
}

/// After this device's own expunge deleted rows of `headers` from `folder` (#1156): what was
/// hidden there for a message with no row left in the folder goes, and a label of the shared
/// copy that every remaining row hides is dropped, so it can't come back on a new copy.
///
/// Only here: a server expunge or a JMAP mailbox change may be another client's move, so those
/// keep the hides, and 0041's trigger hands a hide left in a folder with no row of the message
/// to the next folder the message arrives in (#1156 review).
fn forget_expunged(
    tx: &Transaction<'_>,
    account: i64,
    folder: FolderId,
    headers: &[String],
) -> Result<(), StoreError> {
    for header in headers {
        tx.execute(
            "DELETE FROM local_colour_hidden WHERE folder_id = ?1 AND message_id_header = ?2              AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.folder_id = ?1                AND m.message_id_header = ?2)",
            params![folder.0, header],
        )?;
        drop_unshown(tx, account, header)?;
    }
    Ok(())
}

/// Drops from the copy kept on this device for `header` every label that no row shows (#1156
/// review): the message still has rows, and each one's folder hides it. With no row left (a
/// move whose destination hasn't synced yet), nothing is dropped.
fn drop_unshown(tx: &Transaction<'_>, account: i64, header: &str) -> Result<(), StoreError> {
    let labels: Vec<String> = {
        let mut stmt = tx.prepare(
            "SELECT j.value FROM local_colours lc JOIN json_each(CASE WHEN \
             json_valid(lc.keywords_json) THEN lc.keywords_json ELSE '[]' END) j \
             WHERE lc.account_id = ?1 AND lc.message_id_header = ?2",
        )?;
        let rows = stmt.query_map(params![account, header], |r| r.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    for keyword in labels {
        let Some(label) = ColourLabel::from_keyword(&keyword) else {
            continue;
        };
        let unshown: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM messages m JOIN folders f ON f.id = m.folder_id \
               WHERE f.account_id = ?1 AND m.message_id_header = ?2) \
             AND NOT EXISTS (SELECT 1 FROM messages m JOIN folders f ON f.id = m.folder_id \
               WHERE f.account_id = ?1 AND m.message_id_header = ?2 \
               AND NOT EXISTS (SELECT 1 FROM local_colour_hidden x WHERE x.account_id = ?1 \
                 AND x.folder_id = m.folder_id AND x.message_id_header = ?2 AND x.label = ?3))",
            params![account, header, label.keyword().to_ascii_lowercase()],
            |r| r.get(0),
        )?;
        if unshown {
            drop_shared(tx, account, header, label)?;
        }
    }
    Ok(())
}

/// This device's move carries what its rows hid in `from` to `to` (#1156 review), unless `to`
/// already hides something for the message: a copy already there keeps what the user chose for
/// it (the override is per folder). What `from` hid goes once it has no row of the message.
/// A hide carried to a folder with no row of it yet waits there as orphaned (#1261).
fn carry_hidden(
    tx: &Transaction<'_>,
    account: i64,
    from: FolderId,
    to: FolderId,
    headers: &[String],
) -> Result<(), StoreError> {
    for header in headers {
        tx.execute(
            "INSERT OR IGNORE INTO local_colour_hidden \
             (account_id, folder_id, message_id_header, label, orphaned_at) \
             SELECT account_id, ?2, message_id_header, label, \
             CASE WHEN EXISTS (SELECT 1 FROM messages m WHERE m.folder_id = ?2 \
               AND m.message_id_header = ?3) THEN NULL \
             ELSE CAST(strftime('%s', 'now') AS INTEGER) END \
             FROM local_colour_hidden \
             WHERE folder_id = ?1 AND message_id_header = ?3 \
             AND NOT EXISTS (SELECT 1 FROM local_colour_hidden y WHERE y.folder_id = ?2 \
               AND y.message_id_header = ?3)",
            params![from.0, to.0, header],
        )?;
        tx.execute(
            "DELETE FROM local_colour_hidden WHERE folder_id = ?1 AND message_id_header = ?2              AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.folder_id = ?1                AND m.message_id_header = ?2)",
            params![from.0, header],
        )?;
        materialize(tx, account, header)?;
    }
    Ok(())
}

/// How long a moved message's stashed body waits for its destination's row (#1457), in seconds.
const MOVED_BODY_SECS: i64 = 7 * 24 * 60 * 60;

/// Stashes the downloaded bodies of move `op`'s rows in `from` for their rows in `to` (#1457),
/// inside `tx`: see `migrations/0052_moved_bodies.sql`. Only rows with a fetched body and a
/// Message-ID, of an account with a server (a local-only account's move keeps its row, see
/// [`Store::complete_local_move`]). One `INSERT ... SELECT`: no body passes through memory. A
/// stash row of the same message left from an earlier move goes first, so a body is adopted
/// once, and stash rows older than 7 days are pruned.
fn stash_moved_bodies(
    tx: &Transaction<'_>,
    op: OpId,
    from: FolderId,
    to: FolderId,
) -> Result<(), StoreError> {
    let now = unix_now();
    tx.execute(
        "DELETE FROM moved_bodies WHERE stashed_at < ?1",
        params![now.saturating_sub(MOVED_BODY_SECS)],
    )?;
    let rows = "FROM pending_op_messages pm \
         JOIN messages m ON m.id = pm.message_id AND m.uid = pm.uid AND m.folder_id = ?2 \
         JOIN folders f ON f.id = m.folder_id \
         JOIN accounts a ON a.id = f.account_id AND a.local_only = 0 \
         JOIN message_bodies b ON b.message_id = m.id \
         WHERE pm.op_id = ?1 AND m.body_state = 'fetched' \
           AND m.message_id_header IS NOT NULL AND m.message_id_header <> ''";
    tx.execute(
        &format!(
            "DELETE FROM moved_bodies WHERE EXISTS (SELECT 1 {rows} \
             AND f.account_id = moved_bodies.account_id \
             AND m.message_id_header = moved_bodies.message_id_header \
             AND m.size = moved_bodies.size AND m.internal_date = moved_bodies.internal_date)"
        ),
        params![op.0, from.0],
    )?;
    tx.execute(
        &format!(
            "INSERT INTO moved_bodies (account_id, dest_folder_id, message_id_header, size, \
             internal_date, raw, fetched_at, snippet, has_attachments, body_text, \
             attachments_json, stashed_at) \
             SELECT f.account_id, ?3, m.message_id_header, m.size, m.internal_date, b.raw, \
             b.fetched_at, m.snippet, m.has_attachments, \
             coalesce((SELECT t.body_text FROM messages_fts t WHERE t.rowid = m.id), ''), \
             (SELECT json_group_array(json_object('part_id', x.part_id, \
               'filename', x.filename, 'mime_type', x.mime_type, 'size', x.size, \
               'content_id', x.content_id, 'is_inline', x.is_inline)) \
              FROM (SELECT * FROM attachments WHERE message_id = m.id ORDER BY id) x), \
             ?4 {rows}"
        ),
        params![op.0, from.0, to.0, now],
    )?;
    Ok(())
}

/// A row with a kept colour, as the candidates query reads it: its id, Message-ID, the shared
/// copy's keeping session, the row's own keeping session, and its account.
type CandidateRow = (i64, Option<String>, Option<i64>, Option<i64>, i64);

/// One row of a [`KeptCandidate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeptRow {
    pub message_id: MessageId,
    pub folder: FolderId,
    pub uid: u32,
}

/// A colour kept on this device that a sync may prove the server stores for
/// good (#1112): see [`Store::kept_colour_candidates`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptCandidate {
    pub label: ColourLabel,
    pub account: AccountId,
    /// The shared copy's Message-ID; `None` for a row without one.
    pub header: Option<String>,
    /// The connection that kept this label; `None` for a copy from before 0038.
    pub kept_session: Option<i64>,
    /// Every row the copy shows on: all must read the label (P4).
    pub rows: Vec<KeptRow>,
}

impl Store {
    /// Keeps `$MDNSent` on this device only for `messages` (#264): where the
    /// server can't store it for good (no `\*` in PERMANENTFLAGS, RFC 9051
    /// §7.1). It stays: nothing drops it again.
    pub fn keep_mdn_sent_local(
        &self,
        folder: FolderId,
        messages: &[OpMessage],
    ) -> Result<(), StoreError> {
        let tx = self.write_tx()?;
        for m in messages {
            keep_mdn_sent_in(&tx, folder, *m)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Keeps (`on`) or drops colour flag `label` on this device only for
    /// `messages` (#262 part A2): where the server can't store it.
    pub fn set_local_colour(
        &self,
        folder: FolderId,
        messages: &[OpMessage],
        label: ColourLabel,
        on: bool,
    ) -> Result<(), StoreError> {
        let tx = self.write_tx()?;
        for m in messages {
            local_colour_in(&tx, folder, *m, label, on)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// [`Store::set_local_colour`] from replay, recording the connection that
    /// kept the copy (`session`, #1023): a sync on a later connection that
    /// still reads the keyword from the server drops the copy
    /// (the core's reconcile, once the session that kept it has ended: #1129).
    pub fn set_local_colour_in_session(
        &self,
        folder: FolderId,
        messages: &[OpMessage],
        label: ColourLabel,
        on: bool,
        session: i64,
    ) -> Result<(), StoreError> {
        let tx = self.write_tx()?;
        for m in messages {
            local_colour_in_session(&tx, folder, *m, label, on, Some(session))?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The colours kept on this device that a sync of `folder` may prove the
    /// server stores for good (#1023, #1112). One per copy and label: a copy
    /// shared by Message-ID lists every row with that Message-ID in the account
    /// (all of them must be read, P4), a row without one lists itself. Left
    /// out, as not provable now (P3): a copy with an op queued for that label
    /// on any of its rows, or a row owed a flags re-read. The connection that
    /// kept it (`None` for a copy from before 0038) is for the caller to check
    /// has ended (P2).
    pub fn kept_colour_candidates(
        &self,
        folder: FolderId,
    ) -> Result<Vec<KeptCandidate>, StoreError> {
        // The shared copy for a row with a Message-ID, even where its folder hides it (#1156):
        // the rows that show it must read it (P4). A label every row left hides isn't proven
        // here: no row can read it. It stays until a copy that shows it arrives (another
        // client's move, whose destination hasn't synced), or until this device's own expunge,
        // or an Undo of a set settles it (`drop_unshown`); a server expunge can't be told from a
        // move, so it doesn't settle (#1156 review).
        const VALID: &str = "CASE WHEN lc.message_id_header IS NOT NULL              THEN (CASE WHEN json_valid(lc.keywords_json) THEN lc.keywords_json ELSE '[]' END)              WHEN json_valid(m.local_keywords_json) THEN m.local_keywords_json ELSE '[]' END";
        // #1154 review 7: the keyword lists are read once, not once per label. Each row comes
        // back once per colour it keeps, with that colour's keeping sessions; they're grouped by
        // label below, in the same order as before.
        let labels: Vec<String> = ColourLabel::ALL
            .iter()
            .map(|l| format!("'{}'", l.keyword().to_ascii_lowercase()))
            .collect();
        let session = |column: &str| {
            format!(
                "CASE WHEN json_valid({column}) AND json_type({column}) = 'object' \
                 THEN json_extract({column}, '$.\"' || lower(j.value) || '\"') END"
            )
        };
        let found: Vec<(String, CandidateRow)> = {
            let mut stmt = self.conn.prepare(&format!(
                "SELECT lower(j.value), m.id, nullif(m.message_id_header, ''), {}, {}, \
                 f.account_id FROM messages m JOIN folders f ON f.id = m.folder_id \
                 LEFT JOIN local_colours lc ON lc.account_id = f.account_id \
                   AND lc.message_id_header = m.message_id_header \
                 JOIN json_each({VALID}) j \
                 WHERE m.folder_id = ?1 AND lower(j.value) IN ({})",
                session("lc.kept_sessions_json"),
                session("m.local_kept_sessions_json"),
                labels.join(", "),
            ))?;
            let found = stmt.query_map(params![folder.0], |r| {
                Ok((
                    r.get(0)?,
                    (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?),
                ))
            })?;
            found.collect::<Result<_, _>>()?
        };
        let mut out: Vec<KeptCandidate> = Vec::new();
        for label in ColourLabel::ALL {
            let keyword = label.keyword().to_ascii_lowercase();
            let rows = found
                .iter()
                .filter(|(k, _)| *k == keyword)
                .map(|(_, row)| row.clone());
            for (id, header, shared_session, row_session, account) in rows {
                if out.iter().any(|c| {
                    c.label == label
                        && match (&c.header, &header) {
                            (Some(a), Some(b)) => a == b,
                            _ => c.rows.iter().any(|r| r.message_id.0 == id),
                        }
                }) {
                    continue;
                }
                let members =
                    members_of(&self.conn, account, header.as_deref(), id, folder, label)?;
                if members.is_empty() || any_busy(&self.conn, &members, label)? {
                    continue;
                }
                out.push(KeptCandidate {
                    label,
                    account: AccountId(account),
                    kept_session: if header.is_some() {
                        shared_session
                    } else {
                        row_session
                    },
                    header,
                    rows: members,
                });
            }
        }
        Ok(out)
    }

    /// Drops `candidate`'s copy kept on this device, once its caller proved
    /// every row of it (#1023, #1112): from the shared `local_colours` row and
    /// every row with its Message-ID, or from the one row. Returns whether it
    /// did: in the same transaction it first checks nothing changed since the
    /// candidate was read (#1129 item 4), a compare-and-swap: the label's
    /// keeping session is the same (a replay on another open connection may
    /// have kept it again), no op is queued and no flags owed for it, and the
    /// copy still holds the label. Otherwise it skips, and a later sync looks
    /// again.
    pub fn drop_kept_colour(&self, candidate: &KeptCandidate) -> Result<bool, StoreError> {
        let tx = self.write_tx()?;
        if !still_candidate(&tx, candidate)? {
            return Ok(false);
        }
        match &candidate.header {
            Some(header) => drop_shared(&tx, candidate.account.0, header, candidate.label)?,
            None => {
                for row in &candidate.rows {
                    let m = OpMessage {
                        message_id: row.message_id,
                        uid: row.uid,
                    };
                    local_colour_in(&tx, row.folder, m, candidate.label, false)?;
                }
            }
        }
        tx.commit()?;
        Ok(true)
    }

    /// Records that `account` is to be told its server keeps colour flags on
    /// this device only. True the first time, so the caller announces it;
    /// it stays pending until the app says it was shown (#913 review).
    pub fn note_local_colour(&self, account: AccountId) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "INSERT OR IGNORE INTO local_colour_notice (account_id, state) VALUES (?1, 'pending')",
            params![account.0],
        )?;
        Ok(n > 0)
    }

    /// Accounts whose "kept on this device" notice the app hasn't shown yet,
    /// for example because the replay ran in the background.
    pub fn pending_colour_notices(&self) -> Result<Vec<AccountId>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT account_id FROM local_colour_notice WHERE state = 'pending' ORDER BY account_id")?;
        let ids = stmt
            .query_map([], |r| r.get::<_, i64>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ids.into_iter().map(AccountId).collect())
    }

    /// The app showed `account`'s notice: it isn't shown again.
    pub fn colour_notice_shown(&self, account: AccountId) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE local_colour_notice SET state = 'shown' WHERE account_id = ?1",
            params![account.0],
        )?;
        Ok(())
    }
}

/// Applies `kind` to `m`'s row. Returns whether the row still holds `m`.
fn apply_local(
    tx: &Transaction<'_>,
    kind: OpKind,
    folder: FolderId,
    m: OpMessage,
) -> Result<bool, StoreError> {
    let set = match kind {
        OpKind::MarkRead => "seen = 1",
        OpKind::MarkUnread => "seen = 0",
        OpKind::Flag => "flagged = 1",
        OpKind::Unflag => "flagged = 0",
        OpKind::Move | OpKind::Expunge => "hidden = 1",
        // The server's `\Deleted` goes too once replayed; until then a queued
        // op holds back the server's flags (#632).
        OpKind::Undelete => "deleted = 0",
        OpKind::MarkMdnSent => {
            let n = tx.execute(
                &format!(
                    "UPDATE messages SET keywords_json = {} {SAME_MESSAGE}",
                    keywords_with(true, None)
                ),
                params![m.message_id.0, folder.0, m.uid, MDN_SENT],
            )?;
            return Ok(n > 0);
        }
        OpKind::AddKeyword(label) | OpKind::RemoveKeyword(label) => {
            let add = matches!(kind, OpKind::AddKeyword(_));
            let n = tx.execute(
                &format!(
                    "UPDATE messages SET keywords_json = {} {SAME_MESSAGE}",
                    keywords_with(add, Some(label))
                ),
                params![m.message_id.0, folder.0, m.uid, label.keyword()],
            )?;
            // Cleared: a copy kept on this device goes too, at once (#913 review).
            if !add && n > 0 {
                local_colour_in(tx, folder, m, label, false)?;
            }
            return Ok(n > 0);
        }
    };
    let n = tx.execute(
        &format!("UPDATE messages SET {set} {SAME_MESSAGE}"),
        params![m.message_id.0, folder.0, m.uid],
    )?;
    Ok(n > 0)
}

/// Whether `m`'s row has `label` in the copy kept on this device (#999).
fn kept_on_device(
    tx: &Transaction<'_>,
    folder: FolderId,
    m: OpMessage,
    label: ColourLabel,
) -> Result<bool, StoreError> {
    Ok(tx
        .query_row(
            &format!(
                "SELECT colour_mask(local_keywords_json) & {} <> 0 \
                 FROM messages {SAME_MESSAGE}",
                colour_bit(label)
            ),
            params![m.message_id.0, folder.0, m.uid],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(false))
}

/// What queued op `op` recorded for `message` (#999): whether its colour was
/// kept on this device, its Message-ID, and whether the keyword was in the
/// server mirror (#1053; true for a record from before 0038, today's behaviour).
fn op_record(
    tx: &Transaction<'_>,
    op: i64,
    message: MessageId,
) -> Result<(bool, Option<String>, bool), StoreError> {
    Ok(tx
        .query_row(
            "SELECT kept_here, kept_header, in_mirror FROM pending_op_messages \
             WHERE op_id = ?1 AND message_id = ?2",
            params![op, message.0],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .unwrap_or((false, None, true)))
}

/// Whether `m`'s server mirror (`keywords_json`) holds `label` (#1053).
fn in_mirror(
    tx: &Transaction<'_>,
    folder: FolderId,
    m: OpMessage,
    label: ColourLabel,
) -> Result<bool, StoreError> {
    let found: Option<bool> = tx
        .query_row(
            &format!(
                "SELECT colour_mask(keywords_json) & {} <> 0 \
                 FROM messages {SAME_MESSAGE}",
                colour_bit(label)
            ),
            params![m.message_id.0, folder.0, m.uid],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.unwrap_or(false))
}

/// `m`'s Message-ID, when it has one.
fn row_header(
    tx: &Transaction<'_>,
    folder: FolderId,
    m: OpMessage,
) -> Result<Option<String>, StoreError> {
    let header: Option<Option<String>> = tx
        .query_row(
            &format!("SELECT message_id_header FROM messages {SAME_MESSAGE}"),
            params![m.message_id.0, folder.0, m.uid],
            |r| r.get(0),
        )
        .optional()?;
    Ok(header.flatten().filter(|h| !h.is_empty()))
}

/// A set on a row in `folder` shows the copy kept on this device again there (#1156): drops the
/// folder's hide of `label` for `header`. Returns whether there was one, for an Undo of the set.
fn show_hidden_copy(
    tx: &Transaction<'_>,
    account: i64,
    header: &str,
    folder: FolderId,
    label: ColourLabel,
) -> Result<bool, StoreError> {
    let n = tx.execute(
        "DELETE FROM local_colour_hidden WHERE account_id = ?1 AND folder_id = ?3 \
         AND message_id_header = ?2 AND label = ?4",
        params![
            account,
            header,
            folder.0,
            label.keyword().to_ascii_lowercase()
        ],
    )?;
    if n > 0 {
        materialize(tx, account, header)?;
    }
    Ok(n > 0)
}

/// The account a queued op belongs to.
fn op_account(tx: &Transaction<'_>, op: i64) -> Result<i64, StoreError> {
    Ok(tx.query_row(
        "SELECT account_id FROM pending_ops WHERE id = ?1",
        params![op],
        |r| r.get(0),
    )?)
}

/// Undoes queued op `op` (of `kind`) on `m`'s row. Returns whether the row
/// still holds `m`.
fn revert_local(
    tx: &Transaction<'_>,
    op: i64,
    kind: OpKind,
    folder: FolderId,
    m: OpMessage,
) -> Result<bool, StoreError> {
    // Undoing a colour that was set: only the server's keywords go back. A copy kept on the phone
    // from before stays (#944 review); clearing it is for a real removal, not an undo.
    // A folder that hid the kept copy before the set hides it again (#1156).
    // `$MDNSent` is never taken back (#264): the receipt was sent or declined.
    // Refused by the server, or dropped, it is kept on this device instead,
    // so the message doesn't ask again.
    if kind == OpKind::MarkMdnSent {
        return keep_mdn_sent_in(tx, folder, m);
    }
    if let OpKind::AddKeyword(label) = kind {
        let n = tx.execute(
            &format!(
                "UPDATE messages SET keywords_json = {} {SAME_MESSAGE}",
                keywords_with(false, Some(label))
            ),
            params![m.message_id.0, folder.0, m.uid, label.keyword()],
        )?;
        let (was_hidden, header, _) = op_record(tx, op, m.message_id)?;
        if let (true, Some(header)) = (was_hidden, header) {
            let account = op_account(tx, op)?;
            // Only while the kept copy still holds it: a hide of a label it no longer has would
            // hide a later set from another copy (#1261, from #1156's review).
            if !shared_has(tx, account, &header, label)? {
                return Ok(n > 0);
            }
            tx.execute(
                "INSERT OR IGNORE INTO local_colour_hidden \
                 (account_id, folder_id, message_id_header, label, orphaned_at) \
                 VALUES (?1, ?3, ?2, ?4, CASE WHEN EXISTS (SELECT 1 FROM messages m \
                   WHERE m.folder_id = ?3 AND m.message_id_header = ?2) THEN NULL \
                 ELSE CAST(strftime('%s', 'now') AS INTEGER) END)",
                params![
                    account,
                    header,
                    folder.0,
                    label.keyword().to_ascii_lowercase()
                ],
            )?;
            materialize(tx, account, &header)?;
            // Hidden on every row again: the shared copy goes (#1156 review).
            drop_unshown(tx, account, &header)?;
        }
        return Ok(n > 0);
    }
    // Undoing a clear (Undo, or the server refused it): the server's keyword
    // goes back, and so does the copy kept on this device if the clear
    // recorded one (#999). Every caller reverts before it deletes the op's
    // message row, so the record is still there.
    if let OpKind::RemoveKeyword(label) = kind {
        // This op's record, not the newest clear's (#999 self-review), with its
        // Message-ID, so the other copies get it back even when this row is
        // gone (#1027 review), and where the keyword was (#1053): the server
        // mirror gets it back only if it had it.
        let (kept_here, kept_header, was_mirrored) = op_record(tx, op, m.message_id)?;
        let back = if was_mirrored {
            apply_local(tx, OpKind::AddKeyword(label), folder, m)?
        } else {
            tx.query_row(
                &format!("SELECT EXISTS (SELECT 1 FROM messages {SAME_MESSAGE})"),
                params![m.message_id.0, folder.0, m.uid],
                |r| r.get(0),
            )?
        };
        if kept_here {
            match kept_header {
                // On this row's folder only (#1156): a sibling that hides it, or whose clear
                // dropped the shared copy, keeps it hidden.
                Some(header) => {
                    let account = op_account(tx, op)?;
                    local_colour_by_header(tx, account, &header, folder, label, true, true)?;
                }
                None if back => local_colour_in(tx, folder, m, label, true)?,
                None => {}
            }
        }
        return Ok(back);
    }
    match kind.opposite() {
        Some(opposite) => apply_local(tx, opposite, folder, m),
        // Nothing to undo here: the row keeps `deleted = 0`, and the server's
        // flags come back with the next sync once the op is gone (#1435).
        None if kind == OpKind::Undelete => Ok(tx.query_row(
            &format!("SELECT EXISTS (SELECT 1 FROM messages {SAME_MESSAGE})"),
            params![m.message_id.0, folder.0, m.uid],
            |r| r.get(0),
        )?),
        None => {
            let n = tx.execute(
                &format!("UPDATE messages SET hidden = 0 {SAME_MESSAGE}"),
                params![m.message_id.0, folder.0, m.uid],
            )?;
            Ok(n > 0)
        }
    }
}

/// The folder an action's messages are in, if the action is still queued.
fn op_folder(tx: &Transaction<'_>, op: OpId) -> Result<Option<(OpKind, FolderId)>, StoreError> {
    let row: Option<(String, i64)> = tx
        .query_row(
            &format!("SELECT {KIND}, folder_id FROM pending_ops WHERE id = ?1"),
            params![op.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    row.map(|(kind, folder)| Ok((OpKind::parse(&kind)?, FolderId(folder))))
        .transpose()
}

/// A queued action dropped without being carried out, so the user can be
/// told:
/// - its folder was refreshed from the server (#517, #541): its
///   `UIDVALIDITY` changed, or a JMAP server couldn't say what changed. Its
///   UIDs or rows may name other messages now, so it can't be applied as it
///   is;
/// - or it moved mail into a folder that was removed (#1430): deleted here,
///   or gone from the server's folder list. Its messages show again in
///   their own folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DroppedOp {
    /// What the action was.
    pub kind: OpKind,
    /// The folder its messages are in (the source of a move).
    pub folder_id: FolderId,
    /// The local rows it was applied to: for a folder refresh, gone with the
    /// reset; for a removed destination, the rows shown again (not a row
    /// that holds another message now, #503).
    pub message_ids: Vec<MessageId>,
    /// How far a multi-command action had got on the server (see
    /// [`PendingOp::step`]); 0 if it hadn't started.
    pub step: u8,
    /// For a move into a folder: the destination is still there, only not
    /// selectable (#2513), so the move failed rather than its folder
    /// being removed (#1430).
    pub dest_kept: bool,
}

/// A queued move or expunge partly carried out on the server (#541), with
/// what it takes to find its messages again after their folder was
/// renumbered. Also a move without `MOVE` still at step 0 that recorded its
/// destination (#2204): its `UID COPY` may have run with the OK lost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HalfDoneOp {
    /// The action.
    pub id: OpId,
    /// Move or expunge.
    pub kind: OpKind,
    /// How far it got (see [`PendingOp::step`]); 0 only for a move with a
    /// [`Self::target`].
    pub step: u8,
    /// Where a move's messages go (see [`PendingOp::dest_folder_id`]).
    pub dest_folder_id: Option<FolderId>,
    /// A move's destination as recorded before its first `UID COPY` (see
    /// [`PendingOp::target`]).
    pub target: Option<OpTarget>,
    /// Attempts so far (see [`PendingOp::attempts`]).
    pub attempts: u32,
    /// Its messages.
    pub messages: Vec<HalfDoneMessage>,
}

/// One message of a [`HalfDoneOp`], from its local row while the row is
/// still that message (#503).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HalfDoneMessage {
    /// The local row.
    pub message_id: MessageId,
    /// Its `Message-ID`, without angle brackets; `None` if it has none or
    /// the row holds another message now.
    pub message_id_header: Option<String>,
    /// Its `RFC822.SIZE`, likewise.
    pub size: Option<i64>,
    /// The UID of its copy in the action's destination, at the recorded
    /// [`OpTarget::uidvalidity`], once a replay found it there (#2995; see
    /// [`Store::record_copied_uids`]); `None` until then.
    pub copied_uid: Option<u32>,
}

impl DroppedOp {
    /// Whether the action was partly carried out on the server (#541): a
    /// move without `MOVE` that already copied, or a move or expunge that
    /// already set `\Deleted`. Dropping it would leave a copy in both
    /// folders, or a message marked deleted.
    pub fn half_done(&self) -> bool {
        self.step > 0 && matches!(self.kind, OpKind::Move | OpKind::Expunge)
    }
}

/// Removes every queued action on messages of `folder`, inside `tx`, and
/// returns them (#517). Actions moving mail *into* the folder are kept:
/// they're keyed by their own folder's UIDs.
pub(crate) fn take_folder_ops(
    tx: &Transaction<'_>,
    folder: FolderId,
) -> Result<Vec<DroppedOp>, StoreError> {
    let ops: Vec<(i64, String, i64)> = {
        let mut stmt = tx.prepare(&format!(
            "SELECT id, {KIND}, step FROM pending_ops WHERE folder_id = ?1 ORDER BY id"
        ))?;
        let rows = stmt.query_map(params![folder.0], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    let mut dropped = Vec::with_capacity(ops.len());
    for (id, kind, step) in ops {
        let kind = OpKind::parse(&kind)?;
        let message_ids = load_messages(tx, OpId(id))?
            .into_iter()
            .map(|m| m.message_id)
            .collect();
        release_claims(tx, OpId(id))?;
        delete_op(tx, OpId(id))?;
        dropped.push(DroppedOp {
            kind,
            folder_id: folder,
            message_ids,
            step: narrow(step, "step")?,
            dest_kept: false,
        });
    }
    Ok(dropped)
}

/// The step of a move without `MOVE` once its copy is made (the replay's
/// `STEP_COPIED`): from here on, `\Deleted` may be set on the source, even
/// if the replay never saw the server's OK for it and so never saved step 2.
const STEP_COPIED: u8 = 1;

/// Removes every queued move *into* `folder`, inside `tx`, before the folder
/// itself goes (#1430): each is undone as [`Store::fail_op`] undoes a
/// refused one (its messages show again in their own folder), dropped, and
/// returned, oldest first, so the user can be told. Without this the
/// `dest_folder_id` cascade would drop it with its messages left hidden.
///
/// A move that had already copied its messages (no `MOVE`, step 1 or 2)
/// also queues an [`OpKind::Undelete`] of the messages shown again, in
/// their folder, so no later expunge destroys the only copy left: the copy
/// went with the destination (#1435). From step 1, not 2: the `\Deleted`
/// STORE may have reached the server with its OK lost, which leaves the op
/// at step 1, and `-FLAGS (\Deleted)` on a message without the flag does no
/// harm. Accepted cost: at step 1 it also clears a `\Deleted` another
/// client set and didn't expunge; bringing that message back beats losing
/// the only copy. A move that hadn't copied yet needs nothing.
///
/// With `kept` the folder stays on the server, only marked not selectable
/// (#2513): a move that had already copied is left queued, since its copy
/// is in the folder still and undoing it would leave the message in both
/// places; the replay finishes it, as it needs only the source from there
/// on. Only the moves that hadn't copied are undone and dropped.
pub(crate) fn take_ops_into(
    tx: &Transaction<'_>,
    folder: FolderId,
    kept: bool,
) -> Result<Vec<DroppedOp>, StoreError> {
    let now = unix_now();
    let ops: Vec<(i64, i64, String, i64, i64)> = {
        let mut stmt = tx.prepare(&format!(
            "SELECT id, account_id, {KIND}, folder_id, step FROM pending_ops \
             WHERE dest_folder_id = ?1 ORDER BY id"
        ))?;
        let rows = stmt.query_map(params![folder.0], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
        rows.collect::<Result<_, _>>()?
    };
    let mut dropped = Vec::with_capacity(ops.len());
    for (id, account, kind, source, step) in ops {
        let kind = OpKind::parse(&kind)?;
        let source = FolderId(source);
        let step: u8 = narrow(step, "step")?;
        if kept && kind == OpKind::Move && step >= STEP_COPIED {
            continue;
        }
        let mut shown = Vec::new();
        for m in load_messages(tx, OpId(id))? {
            if revert_local(tx, id, kind, source, m)? {
                shown.push(m);
            }
        }
        release_claims(tx, OpId(id))?;
        delete_op(tx, OpId(id))?;
        if kind == OpKind::Move && step >= STEP_COPIED && !shown.is_empty() {
            apply_and_queue_in_tx(
                tx,
                AccountId(account),
                OpKind::Undelete,
                source,
                None,
                &shown,
                now,
                now,
            )?;
        }
        dropped.push(DroppedOp {
            kind,
            folder_id: source,
            message_ids: shown.iter().map(|m| m.message_id).collect(),
            step,
            dest_kept: kept,
        });
    }
    Ok(dropped)
}

fn load_messages(tx: &rusqlite::Connection, op: OpId) -> Result<Vec<OpMessage>, StoreError> {
    let mut stmt = tx
        .prepare("SELECT message_id, uid FROM pending_op_messages WHERE op_id = ?1 ORDER BY uid")?;
    let mut rows = stmt.query(params![op.0])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push(OpMessage {
            message_id: MessageId(r.get(0)?),
            uid: narrow(r.get(1)?, "uid")?,
        });
    }
    Ok(out)
}

/// [`HalfDoneMessage`]s of `messages` of `op`: the `Message-ID` and size
/// from each local row only while it is still that message in `folder`
/// (#503), and the destination copy recorded with it (#2995).
fn half_done_messages(
    conn: &rusqlite::Connection,
    op: OpId,
    folder: FolderId,
    messages: &[OpMessage],
) -> Result<Vec<HalfDoneMessage>, StoreError> {
    let mut out = Vec::with_capacity(messages.len());
    for m in messages {
        let row: Option<(Option<String>, i64)> = conn
            .query_row(
                &format!("SELECT message_id_header, size FROM messages {SAME_MESSAGE}"),
                params![m.message_id.0, folder.0, m.uid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let copied: Option<i64> = conn
            .query_row(
                "SELECT copied_uid FROM pending_op_messages WHERE op_id = ?1 AND message_id = ?2",
                params![op.0, m.message_id.0],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        out.push(HalfDoneMessage {
            message_id: m.message_id,
            message_id_header: row
                .as_ref()
                .and_then(|(h, _)| h.clone())
                .filter(|h| !h.is_empty()),
            size: row.map(|(_, size)| size),
            copied_uid: copied.map(|uid| narrow(uid, "copied_uid")).transpose()?,
        });
    }
    Ok(out)
}

/// Sets the destination copy recorded on `message` of `op` (#2995) and
/// moves its claim with it (#3167): the old UID's claim goes, and the new
/// one is claimed for the destination at the op's recorded `UIDVALIDITY`
/// (none while the op has none). A message no longer in `op` is skipped.
fn set_copied_uid(
    tx: &Transaction<'_>,
    op: OpId,
    message: MessageId,
    uid: Option<u32>,
) -> Result<(), StoreError> {
    tx.execute(
        "DELETE FROM copy_claims WHERE EXISTS (SELECT 1 FROM pending_op_messages pm \
         JOIN pending_ops o ON o.id = pm.op_id \
         WHERE pm.op_id = ?1 AND pm.message_id = ?2 AND pm.copied_uid IS NOT ?3 \
         AND copy_claims.dest_folder_id = o.dest_folder_id \
         AND copy_claims.uidvalidity = o.target_uidvalidity \
         AND copy_claims.uid = pm.copied_uid)",
        params![op.0, message.0, uid],
    )?;
    let changed = tx.execute(
        "UPDATE pending_op_messages SET copied_uid = ?3 WHERE op_id = ?1 AND message_id = ?2",
        params![op.0, message.0, uid],
    )?;
    if let (Some(uid), true) = (uid, changed > 0) {
        tx.execute(
            "INSERT OR IGNORE INTO copy_claims (dest_folder_id, uidvalidity, uid) \
             SELECT dest_folder_id, target_uidvalidity, ?2 FROM pending_ops \
             WHERE id = ?1 AND dest_folder_id IS NOT NULL AND target_uidvalidity IS NOT NULL",
            params![op.0, uid],
        )?;
    }
    Ok(())
}

/// Gives up the claims of `op`'s recorded copies (#3167), for a move
/// dropped or refused and so reported to the user: its copies are no
/// longer kept from another move. A move that finishes keeps them (see
/// migration 0090).
fn release_claims(tx: &Transaction<'_>, op: OpId) -> Result<(), StoreError> {
    tx.execute(
        "DELETE FROM copy_claims WHERE EXISTS (SELECT 1 FROM pending_op_messages pm \
         JOIN pending_ops o ON o.id = pm.op_id \
         WHERE pm.op_id = ?1 AND copy_claims.dest_folder_id = o.dest_folder_id \
         AND copy_claims.uidvalidity = o.target_uidvalidity \
         AND copy_claims.uid = pm.copied_uid)",
        params![op.0],
    )?;
    Ok(())
}

fn delete_op(tx: &Transaction<'_>, op: OpId) -> Result<(), StoreError> {
    tx.execute("DELETE FROM pending_ops WHERE id = ?1", params![op.0])?;
    Ok(())
}

impl Store {
    /// Whether this copy of a message is locked by a wake in progress, so
    /// move, archive and delete of it would be refused (#504). See
    /// [`waking_copy`].
    pub fn is_waking_copy(
        &self,
        message: MessageId,
        account: AccountId,
    ) -> Result<bool, StoreError> {
        waking_copy(&self.conn, message, account)
    }

    /// Applies `kind` locally to `messages` (all in `folder`) and queues it,
    /// in one transaction. Flag actions set the flag; move and expunge hide
    /// the messages. A flag action on a message whose opposite is still
    /// queued and untried cancels that one instead of queueing anything for
    /// the message. Returns the new op, or `None` if every message cancelled
    /// out. On error nothing is changed.
    pub fn queue_op(
        &self,
        account: AccountId,
        kind: OpKind,
        folder: FolderId,
        dest: Option<FolderId>,
        messages: &[OpMessage],
        now: i64,
    ) -> Result<Option<OpId>, StoreError> {
        self.queue_op_due(account, kind, folder, dest, messages, now, now)
    }

    /// [`Store::queue_op`] for an action the user can still undo (#640): the
    /// op isn't due before `due`, so no replay sends it during the Undo
    /// window, whichever path replays (the live session, a refresh, a
    /// send). Set in the same transaction as the queueing, so no replay can
    /// slip in between. A `due` before `now` counts as `now`.
    #[allow(clippy::too_many_arguments)]
    pub fn queue_op_due(
        &self,
        account: AccountId,
        kind: OpKind,
        folder: FolderId,
        dest: Option<FolderId>,
        messages: &[OpMessage],
        now: i64,
        due: i64,
    ) -> Result<Option<OpId>, StoreError> {
        let tx = self.write_tx()?;
        let id = queue_in_tx(&tx, account, kind, folder, dest, messages, now, due)?;
        tx.commit()?;
        Ok(id)
    }

    /// Several [`Store::queue_op`]s (e.g. one per folder for a multi-select
    /// action, M4-14) in one transaction: all are applied and queued, or on
    /// error none is. A move or delete leaves out the messages a wake is
    /// moving and reports them in [`QueuedOps::skipped_waking`], so one
    /// waking message doesn't refuse the whole selection (#544); only when
    /// every message is waking does it fail, with [`StoreError::Waking`],
    /// and change nothing.
    pub fn queue_ops(&self, ops: &[NewOp], now: i64) -> Result<QueuedOps, StoreError> {
        self.queue_ops_due(ops, now, &[])
    }

    /// [`Store::queue_ops`], each op not due before its entry in `dues` (see
    /// [`Store::queue_op_due`]); a missing entry means `now`.
    pub fn queue_ops_due(
        &self,
        ops: &[NewOp],
        now: i64,
        dues: &[i64],
    ) -> Result<QueuedOps, StoreError> {
        let tx = self.write_tx()?;
        let mut out = QueuedOps {
            ids: Vec::with_capacity(ops.len()),
            skipped_waking: Vec::new(),
        };
        let mut total = 0usize;
        for (i, op) in ops.iter().enumerate() {
            let due = dues.get(i).copied().unwrap_or(now);
            total = total.saturating_add(op.messages.len());
            let mut messages = Vec::with_capacity(op.messages.len());
            for m in &op.messages {
                if matches!(op.kind, OpKind::Move | OpKind::Expunge)
                    && waking_copy(&tx, m.message_id, op.account)?
                {
                    out.skipped_waking.push(m.message_id);
                } else {
                    messages.push(*m);
                }
            }
            out.ids.push(if messages.is_empty() {
                None
            } else {
                apply_and_queue_in_tx(
                    &tx, op.account, op.kind, op.folder, op.dest, &messages, now, due,
                )?
            });
        }
        if total > 0 && out.skipped_waking.len() == total {
            // Dropped without commit: nothing changed.
            return Err(StoreError::Waking);
        }
        tx.commit()?;
        Ok(out)
    }

    /// The account's queued actions in the order they were made, including
    /// ones not due yet (the caller replays in order and stops at the first
    /// that isn't due, so later actions never overtake earlier ones).
    pub fn pending_ops(&self, account: AccountId) -> Result<Vec<PendingOp>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT id, {KIND}, folder_id, dest_folder_id, step, attempts, next_attempt_at, \
             target_uidvalidity, target_uidnext \
             FROM pending_ops WHERE account_id = ?1 ORDER BY id"
        ))?;
        let mut rows = stmt.query(params![account.0])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let id = OpId(r.get(0)?);
            let dest: Option<i64> = r.get(3)?;
            out.push(PendingOp {
                id,
                account_id: account,
                kind: OpKind::parse(&r.get::<_, String>(1)?)?,
                folder_id: FolderId(r.get(2)?),
                dest_folder_id: dest.map(FolderId),
                step: narrow(r.get(4)?, "step")?,
                attempts: narrow(r.get(5)?, "attempts")?,
                next_attempt_at: r.get(6)?,
                target: op_target(r.get(7)?, r.get(8)?),
                messages: Vec::new(),
            });
        }
        drop(rows);
        drop(stmt);
        for op in &mut out {
            op.messages = load_messages(&self.conn, op.id)?;
        }
        Ok(out)
    }

    /// Accounts with work left for the server that their replay can carry
    /// out now, in id order (#1470, #1828): see `HAS_SERVER_WORK`. A
    /// background retry replays these, not only the accounts its own wake
    /// returned.
    pub fn accounts_with_server_work(&self) -> Result<Vec<AccountId>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT a.id FROM accounts a WHERE {HAS_SERVER_WORK} ORDER BY a.id"
        ))?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(AccountId(r.get(0)?));
        }
        Ok(out)
    }

    /// Whether [`Self::accounts_with_server_work`] lists `account` (#1828):
    /// `replay_actions` checks it before it opens a session.
    pub fn has_server_work(&self, account: AccountId) -> Result<bool, StoreError> {
        self.account_matches(account, HAS_SERVER_WORK)
    }

    /// Whether `account` has work for its replay that waits only for the
    /// user to sign in again (#1828): `replay_actions` reports that as a
    /// sign-in failure, as the login it no longer tries would have, so a
    /// caller's retry carries the work out once the user signs in.
    pub fn server_work_waits_for_sign_in(&self, account: AccountId) -> Result<bool, StoreError> {
        self.account_matches(account, WAITS_FOR_SIGN_IN)
    }

    fn account_matches(&self, account: AccountId, condition: &str) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            &format!("SELECT EXISTS (SELECT 1 FROM accounts a WHERE a.id = ?1 AND ({condition}))"),
            params![account.0],
            |r| r.get(0),
        )?)
    }

    /// The action succeeded on the server: drops it, and with
    /// `remove_messages` also deletes the hidden local rows (a move or
    /// expunge that is now done; the destination's next sync brings moved
    /// messages back with their new UIDs).
    pub fn complete_op(&self, op: OpId, remove_messages: bool) -> Result<(), StoreError> {
        let tx = self.write_tx()?;
        // #1476: the drafts whose copy the user deleted or moved away go with
        // it, so no upload puts it back. Before the op's rows go: a copy
        // without a known UID is matched by its row's Message-ID.
        super::drafts::retire_in_tx(&tx, op.0)?;
        // #1156: the Message-IDs of the op's rows, read before they go, for their hides.
        let gone = match op_folder(&tx, op)? {
            Some((kind @ (OpKind::Expunge | OpKind::Move), folder)) => {
                let dest: Option<i64> = tx.query_row(
                    "SELECT dest_folder_id FROM pending_ops WHERE id = ?1",
                    params![op.0],
                    |r| r.get(0),
                )?;
                let headers = headers_of(
                    &tx,
                    folder,
                    "EXISTS (SELECT 1 FROM pending_op_messages pm WHERE pm.op_id = ?2 \
                     AND pm.message_id = m.id AND pm.uid = m.uid)",
                    Some(op.0),
                )?;
                Some((kind, folder, dest.map(FolderId), headers))
            }
            _ => None,
        };
        // #1457: a move's downloaded bodies wait for the destination's own rows, whether the
        // source rows go now or with the source's next sync.
        // #1448 review: and the destination is owed a sync, kept until it runs.
        if let Some((OpKind::Move, folder, Some(dest), _)) = &gone {
            stash_moved_bodies(&tx, op, *folder, *dest)?;
            tx.execute(
                "INSERT OR IGNORE INTO moved_into_unsynced (folder_id) \
                 SELECT f.id FROM folders f JOIN accounts a ON a.id = f.account_id \
                 WHERE f.id = ?1 AND a.local_only = 0",
                params![dest.0],
            )?;
        }
        if remove_messages {
            // Only rows that are still those messages (#503).
            tx.execute(
                "DELETE FROM messages WHERE hidden = 1 AND EXISTS \
                 (SELECT 1 FROM pending_op_messages pm JOIN pending_ops o ON o.id = pm.op_id \
                  WHERE pm.op_id = ?1 AND pm.message_id = messages.id \
                    AND pm.uid = messages.uid AND o.folder_id = messages.folder_id)",
                params![op.0],
            )?;
        }
        // #1156: a move carries what its rows hid to the destination; an expunge forgets what
        // the source hid for its last row there and settles the shared copy.
        if let Some((kind, folder, dest, headers)) = gone {
            let account: Option<i64> = tx
                .query_row(
                    "SELECT account_id FROM folders WHERE id = ?1",
                    params![folder.0],
                    |r| r.get(0),
                )
                .optional()?;
            match (kind, dest, account) {
                (OpKind::Move, Some(dest), Some(account)) => {
                    carry_hidden(&tx, account, folder, dest, &headers)?;
                }
                (OpKind::Expunge, _, Some(account)) if remove_messages => {
                    forget_expunged(&tx, account, folder, &headers)?;
                }
                _ => {}
            }
        }
        delete_op(&tx, op)?;
        tx.commit()?;
        Ok(())
    }

    /// Confirms move `op` of a local-only account (#289, #1456): there is no server whose sync
    /// would bring the destination's row, so each of the op's hidden rows that still holds its
    /// message is moved into the destination itself, with the next free UID there, and shows
    /// again, body, attachments and search text included. Then the op goes. `false`, with
    /// nothing changed, if `op` is not a move: confirm it with [`Store::complete_op`].
    pub fn complete_local_move(&self, op: OpId) -> Result<bool, StoreError> {
        let tx = self.write_tx()?;
        let Some((OpKind::Move, folder)) = op_folder(&tx, op)? else {
            return Ok(false);
        };
        let dest: Option<i64> = tx.query_row(
            "SELECT dest_folder_id FROM pending_ops WHERE id = ?1",
            params![op.0],
            |r| r.get(0),
        )?;
        let Some(dest) = dest else {
            return Ok(false);
        };
        // #1476, as in `complete_op`: the drafts that go with the moved copies,
        // before the rows move (#1638 review).
        super::drafts::retire_in_tx(&tx, op.0)?;
        // #1156, as in `complete_op`: what the rows hid goes with them (#1448 review).
        let headers = headers_of(
            &tx,
            folder,
            "EXISTS (SELECT 1 FROM pending_op_messages pm WHERE pm.op_id = ?2 \
             AND pm.message_id = m.id AND pm.uid = m.uid)",
            Some(op.0),
        )?;
        let account: Option<i64> = tx
            .query_row(
                "SELECT account_id FROM folders WHERE id = ?1",
                params![folder.0],
                |r| r.get(0),
            )
            .optional()?;
        for m in load_messages(&tx, op)? {
            tx.execute(
                "UPDATE messages SET folder_id = ?4, hidden = 0, \
                 uid = (SELECT coalesce(max(uid), 0) + 1 FROM messages WHERE folder_id = ?4) \
                 WHERE id = ?1 AND folder_id = ?2 AND uid = ?3 AND hidden = 1",
                params![m.message_id.0, folder.0, m.uid, dest],
            )?;
        }
        if let Some(account) = account {
            carry_hidden(&tx, account, folder, FolderId(dest), &headers)?;
        }
        delete_op(&tx, op)?;
        tx.commit()?;
        Ok(true)
    }

    /// The folders of `account` that a completed move went to and that haven't synced since
    /// (#1448 review), for [`Store::moved_into_synced`] once their sync has run.
    pub fn moved_into_unsynced(&self, account: AccountId) -> Result<Vec<FolderId>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT u.folder_id FROM moved_into_unsynced u JOIN folders f ON f.id = u.folder_id \
             WHERE f.account_id = ?1 ORDER BY u.folder_id",
        )?;
        let rows = stmt.query_map(params![account.0], |r| r.get(0).map(FolderId))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// `folder` has synced since the moves into it completed (#1448 review).
    pub fn moved_into_synced(&self, folder: FolderId) -> Result<(), StoreError> {
        self.conn.execute(
            "DELETE FROM moved_into_unsynced WHERE folder_id = ?1",
            params![folder.0],
        )?;
        Ok(())
    }

    /// Drops the stashed bodies of moved messages that no sync adopted within 7 days (#1457
    /// review): not only when another move completes, so a body never stays for good.
    pub fn prune_moved_bodies(&self) -> Result<(), StoreError> {
        self.conn.execute(
            "DELETE FROM moved_bodies WHERE stashed_at < ?1",
            params![unix_now().saturating_sub(MOVED_BODY_SECS)],
        )?;
        Ok(())
    }

    /// The server refused the action for good: undoes the local change on
    /// the messages that still exist and drops the action. Returns the
    /// local ids it undid: not a row that holds another message now (#503).
    pub fn fail_op(&self, op: OpId) -> Result<Vec<MessageId>, StoreError> {
        let tx = self.write_tx()?;
        let Some((kind, folder)) = op_folder(&tx, op)? else {
            return Ok(Vec::new());
        };
        let mut reverted = Vec::new();
        for m in load_messages(&tx, op)? {
            if revert_local(&tx, op.0, kind, folder, m)? {
                reverted.push(m.message_id);
            }
        }
        release_claims(&tx, op)?;
        delete_op(&tx, op)?;
        tx.commit()?;
        Ok(reverted)
    }

    /// The server refused the action for some of its messages only (a JMAP
    /// `Email/set` can refuse ids one by one): undoes the local change on
    /// those messages and takes them out of the action, so the rest can be
    /// completed with [`Store::complete_op`]. Returns the ids it undid
    /// (not a row that holds another message now, #503).
    pub fn fail_op_messages(
        &self,
        op: OpId,
        refused: &[MessageId],
    ) -> Result<Vec<MessageId>, StoreError> {
        let tx = self.write_tx()?;
        let Some((kind, folder)) = op_folder(&tx, op)? else {
            return Ok(Vec::new());
        };
        let mut undone = Vec::new();
        for m in load_messages(&tx, op)? {
            if refused.contains(&m.message_id) {
                let still_there = revert_local(&tx, op.0, kind, folder, m)?;
                tx.execute(
                    "DELETE FROM pending_op_messages WHERE op_id = ?1 AND message_id = ?2",
                    params![op.0, m.message_id.0],
                )?;
                if still_there {
                    undone.push(m.message_id);
                }
            }
        }
        tx.commit()?;
        Ok(undone)
    }

    /// The folder's queued moves and expunges that were partly carried out
    /// on the server (#541), oldest first, to be finished before the folder
    /// is reset. With them, the moves at step 0 that recorded a
    /// [`PendingOp::target`] (#2204): one of their `UID COPY`s may have run
    /// with its OK lost, which only the destination can tell.
    pub fn half_done_ops(&self, folder: FolderId) -> Result<Vec<HalfDoneOp>, StoreError> {
        type Row = (i64, String, i64, Option<i64>, i64, Option<i64>, Option<i64>);
        let ops: Vec<Row> = {
            let mut stmt = self.conn.prepare(
                "SELECT id, kind, step, dest_folder_id, attempts, target_uidvalidity, \
                 target_uidnext FROM pending_ops \
                 WHERE folder_id = ?1 AND kind IN ('move', 'expunge') \
                 AND (step > 0 OR (kind = 'move' AND target_uidnext IS NOT NULL)) ORDER BY id",
            )?;
            let rows = stmt.query_map(params![folder.0], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            })?;
            rows.collect::<Result<_, _>>()?
        };
        let mut out = Vec::with_capacity(ops.len());
        for (id, kind, step, dest, attempts, target_uidvalidity, target_uidnext) in ops {
            let loaded = load_messages(&self.conn, OpId(id))?;
            let messages = half_done_messages(&self.conn, OpId(id), folder, &loaded)?;
            out.push(HalfDoneOp {
                id: OpId(id),
                kind: OpKind::parse(&kind)?,
                step: narrow(step, "step")?,
                dest_folder_id: dest.map(FolderId),
                target: op_target(target_uidvalidity, target_uidnext),
                attempts: narrow(attempts, "attempts")?,
                messages,
            });
        }
        Ok(out)
    }

    /// Takes `messages` out of the action without touching their rows (#541):
    /// the ones of a half-done action already finished after a renumber, so
    /// the rest can be dropped and reported. A draft going with one of their
    /// copies goes too (#1476). Returns the ids it took out.
    pub fn drop_op_messages(
        &self,
        op: OpId,
        messages: &[MessageId],
    ) -> Result<Vec<MessageId>, StoreError> {
        let tx = self.write_tx()?;
        let mut dropped = Vec::new();
        for m in messages {
            // Finished on the server: a draft going with its copy goes now
            // (#1476), before the row that ties it to the op does.
            super::drafts::retire_message_in_tx(&tx, op.0, m.0)?;
            let n = tx.execute(
                "DELETE FROM pending_op_messages WHERE op_id = ?1 AND message_id = ?2",
                params![op.0, m.0],
            )?;
            if n > 0 {
                dropped.push(*m);
            }
        }
        tx.commit()?;
        Ok(dropped)
    }

    /// Takes `messages` out of the half-done `op` into an action of their
    /// own at `step` (#2238): the ones of a step-0 move whose copy reached
    /// the destination but that couldn't be finished after a renumber, so
    /// the reset reports them as half-done and the rest of `op` as never
    /// sent. The new action is `op`'s row as it is, with the step set, and
    /// the messages keep their rows; a draft going with one of them goes
    /// with the new action. Returns its id, or `None` when none of
    /// `messages` is in `op`.
    pub fn split_op_messages(
        &self,
        op: OpId,
        messages: &[MessageId],
        step: u8,
    ) -> Result<Option<OpId>, StoreError> {
        let tx = self.write_tx()?;
        let mut taken = Vec::new();
        for m in messages {
            let in_op: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM pending_op_messages WHERE op_id = ?1 AND message_id = ?2)",
                params![op.0, m.0],
                |r| r.get(0),
            )?;
            if in_op {
                taken.push(*m);
            }
        }
        if taken.is_empty() {
            return Ok(None);
        }
        let n = tx.execute(
            "INSERT INTO pending_ops (account_id, kind, folder_id, dest_folder_id, step, attempts, \
             next_attempt_at, created_at, last_error, keyword, target_uidvalidity, target_uidnext) \
             SELECT account_id, kind, folder_id, dest_folder_id, ?2, attempts, next_attempt_at, \
             created_at, last_error, keyword, target_uidvalidity, target_uidnext \
             FROM pending_ops WHERE id = ?1",
            params![op.0, step],
        )?;
        if n == 0 {
            return Ok(None);
        }
        let new = tx.last_insert_rowid();
        for m in &taken {
            super::drafts::repoint_retired_in_tx(&tx, op.0, new, m.0)?;
            tx.execute(
                "UPDATE pending_op_messages SET op_id = ?2 WHERE op_id = ?1 AND message_id = ?3",
                params![op.0, new, m.0],
            )?;
        }
        tx.commit()?;
        Ok(Some(OpId(new)))
    }

    /// Claims `op` just before it is sent (#655): counts the attempt now, in
    /// its own transaction, so from here on Undo and an opposite action see
    /// it as tried and leave it alone (`attempts = 0 AND step = 0` is the
    /// untried test). Returns its messages as they are now, since an Undo
    /// may have taken some out after [`Store::pending_ops`] read it, or
    /// `None` when it is gone: undone meanwhile, so nothing is sent.
    ///
    /// Only while its attempts are still `attempts`, the count that was read:
    /// of two replays running at once, only one claims it and sends it
    /// (#875 review); the other gets `None` too.
    ///
    /// A failure after the claim is deferred with the attempts read before
    /// it plus one, which is the claimed value, so it isn't counted twice.
    /// A crash between the claim and the send leaves it counted as one
    /// attempt: it is replayed as usual, and Undo says too late for it.
    pub fn claim_op(&self, op: OpId, attempts: u32) -> Result<Option<Vec<OpMessage>>, StoreError> {
        let tx = self.write_tx()?;
        let claimed = tx.execute(
            "UPDATE pending_ops SET attempts = attempts + 1 WHERE id = ?1 AND attempts = ?2",
            params![op.0, attempts],
        )?;
        if claimed == 0 {
            return Ok(None);
        }
        let messages = load_messages(&tx, op)?;
        tx.commit()?;
        Ok(Some(messages))
    }

    /// Whether `op` is still queued: after a [`Store::claim_op`] that got
    /// `None`, tells an action claimed or counted elsewhere (still queued)
    /// from one undone or finished meanwhile (gone) (#2204 self-review).
    pub fn op_queued(&self, op: OpId) -> Result<bool, StoreError> {
        let queued = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM pending_ops WHERE id = ?1)",
            params![op.0],
            |r| r.get(0),
        )?;
        Ok(queued)
    }

    /// The action failed for now: records the attempt and when to try next.
    /// `error` is a short code such as `network`, never server text.
    pub fn defer_op(
        &self,
        op: OpId,
        attempts: u32,
        next_attempt_at: i64,
        error: &str,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE pending_ops SET attempts = ?2, next_attempt_at = ?3, last_error = ?4 \
             WHERE id = ?1",
            params![op.0, attempts, next_attempt_at, error],
        )?;
        Ok(())
    }

    /// Records the destination of a move without `MOVE` as its `SELECT`
    /// showed it before the first `UID COPY` (#2197). Only once per
    /// `UIDVALIDITY`: a later attempt never moves the floor up past a copy
    /// an earlier COPY may have made. A new `UIDVALIDITY` replaces it, as
    /// the old floor names nothing in the renumbered folder.
    ///
    /// The copies recorded for its messages ([`Store::record_copied_uids`])
    /// are cleared with a new `UIDVALIDITY` (#2995): their UIDs name nothing
    /// in the renumbered folder.
    pub fn set_op_target(&self, op: OpId, target: OpTarget) -> Result<(), StoreError> {
        let tx = self.write_tx()?;
        let changed = tx.execute(
            "UPDATE pending_ops SET target_uidvalidity = ?2, target_uidnext = ?3 \
             WHERE id = ?1 AND (target_uidnext IS NULL OR target_uidvalidity IS NOT ?2)",
            params![op.0, target.uidvalidity, target.uidnext],
        )?;
        if changed > 0 {
            tx.execute(
                "UPDATE pending_op_messages SET copied_uid = NULL WHERE op_id = ?1",
                params![op.0],
            )?;
            // #3167: the claims on the destination's old numbering name
            // nothing in the renumbered folder either.
            tx.execute(
                "DELETE FROM copy_claims WHERE uidvalidity IS NOT ?2 AND dest_folder_id = \
                 (SELECT dest_folder_id FROM pending_ops WHERE id = ?1)",
                params![op.0, target.uidvalidity],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The `Message-ID` (without angle brackets) and `RFC822.SIZE` of each
    /// of `messages`, in order, read from its local row while the row is
    /// still that message in `folder` (#503); both `None` for a message
    /// whose row is gone or holds another message now, and the `Message-ID`
    /// `None` for one without (#2197).
    pub fn op_message_ids(
        &self,
        op: OpId,
        folder: FolderId,
        messages: &[OpMessage],
    ) -> Result<Vec<HalfDoneMessage>, StoreError> {
        half_done_messages(&self.conn, op, folder, messages)
    }

    /// Records, for each (action, message), the UID of the copy a replay
    /// found in the action's destination (#2995), or clears it (`None`), all in one
    /// transaction: a later pass checks that UID rather than search by
    /// `Message-ID` again, and no other message of a move into the same
    /// folder takes it for its own copy ([`Store::claimed_copies`]). A
    /// message no longer in `op` (finished or dropped meanwhile) is skipped.
    /// The record goes with the message's row when the action finishes or
    /// is dropped, and [`Store::set_op_target`] clears it with a new
    /// `UIDVALIDITY`.
    ///
    /// Each UID recorded is also claimed for the destination at the
    /// action's recorded `UIDVALIDITY` (#3167): the claim outlives the
    /// action, so a move of a twin that ends later, from this pass or
    /// another folder, never takes the copy for its own. A cleared record
    /// gives up its claim.
    pub fn record_copied_uids(
        &self,
        copies: &[(OpId, MessageId, Option<u32>)],
    ) -> Result<(), StoreError> {
        if copies.is_empty() {
            return Ok(());
        }
        let tx = self.write_tx()?;
        for (op, message, uid) in copies {
            set_copied_uid(&tx, *op, *message, *uid)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Records the copies a `UID COPY` of move `op` made, as its
    /// `COPYUID` named them (RFC 4315 §3), with their claims, as
    /// [`Store::record_copied_uids`] does (#3167). Nothing is recorded
    /// unless `uidvalidity`, the destination's as the `COPYUID` gave it, is
    /// the one recorded on `op` ([`Store::set_op_target`]): a copy under
    /// another numbering is not one the floor knows of.
    pub fn record_copies_made(
        &self,
        op: OpId,
        uidvalidity: u32,
        copies: &[(MessageId, u32)],
    ) -> Result<(), StoreError> {
        if copies.is_empty() {
            return Ok(());
        }
        let tx = self.write_tx()?;
        let target: Option<Option<i64>> = tx
            .query_row(
                "SELECT target_uidvalidity FROM pending_ops WHERE id = ?1",
                params![op.0],
                |r| r.get(0),
            )
            .optional()?;
        if target.flatten() != Some(i64::from(uidvalidity)) {
            return Ok(());
        }
        for (message, uid) in copies {
            set_copied_uid(&tx, op, *message, Some(*uid))?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The destination UIDs recorded as copies ([`Store::record_copied_uids`])
    /// by any queued move into `dest` whose recorded destination is at
    /// `uidvalidity` (#2995), and those still claimed for `dest` by moves
    /// that have ended (#3167), sorted: each already belongs to one
    /// message, so no other takes it for its own copy.
    pub fn claimed_copies(&self, dest: FolderId, uidvalidity: u32) -> Result<Vec<u32>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT pm.copied_uid FROM pending_op_messages pm \
             JOIN pending_ops o ON o.id = pm.op_id \
             WHERE o.dest_folder_id = ?1 AND o.target_uidvalidity = ?2 \
             AND pm.copied_uid IS NOT NULL \
             UNION SELECT uid FROM copy_claims WHERE dest_folder_id = ?1 AND uidvalidity = ?2 \
             ORDER BY 1",
        )?;
        let rows = stmt.query_map(params![dest.0, uidvalidity], |r| r.get::<_, i64>(0))?;
        let mut out = Vec::new();
        for uid in rows {
            out.push(narrow(uid?, "copied_uid")?);
        }
        Ok(out)
    }

    /// Records that a multi-command action got past `step`, so a replay
    /// continues from there.
    pub fn set_op_step(&self, op: OpId, step: u8) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE pending_ops SET step = ?2 WHERE id = ?1",
            params![op.0, step],
        )?;
        Ok(())
    }

    /// Undo (M4-04): takes `message` out of its newest queued action if
    /// that action hasn't been tried yet, and undoes its local change, in
    /// one transaction. Returns the folder the message is in, or `None` if
    /// there was nothing to undo (already sent to the server, or no action).
    pub fn cancel_queued(&self, message: MessageId) -> Result<Option<FolderId>, StoreError> {
        let tx = self.write_tx()?;
        let folder = cancel_in_tx(&tx, message)?;
        tx.commit()?;
        Ok(folder)
    }

    /// Undo for a multi-select action (M4-14): [`Store::cancel_queued`] for
    /// each of `messages`, in one transaction. Messages whose action has
    /// already been tried stay as they are and count as too late.
    pub fn cancel_queued_many(&self, messages: &[MessageId]) -> Result<CancelReport, StoreError> {
        let tx = self.write_tx()?;
        let mut report = CancelReport::default();
        for message in messages {
            match cancel_in_tx(&tx, *message)? {
                Some(folder) => {
                    report.undone = report.undone.saturating_add(1);
                    if !report.folders.contains(&folder) {
                        report.folders.push(folder);
                    }
                }
                None => report.too_late = report.too_late.saturating_add(1),
            }
        }
        tx.commit()?;
        Ok(report)
    }

    /// When the account's next queued action may be sent (Unix seconds): the
    /// earliest `next_attempt_at`, a held Undo window or a back-off, or
    /// `None` with nothing queued. The app schedules its replay for it, also
    /// after a restart (#644 review).
    pub fn next_action_due(&self, account: AccountId) -> Result<Option<i64>, StoreError> {
        Ok(self.conn.query_row(
            "SELECT min(next_attempt_at) FROM pending_ops WHERE account_id = ?1",
            params![account.0],
            |r| r.get(0),
        )?)
    }

    /// How many actions are queued for the account.
    pub fn count_pending_ops(&self, account: AccountId) -> Result<u64, StoreError> {
        let n: i64 = self.conn.query_row(
            "SELECT count(*) FROM pending_ops WHERE account_id = ?1",
            params![account.0],
            |r| r.get(0),
        )?;
        narrow(n, "count")
    }
}

/// Whether any of `rows` has an op queued for `label`, or a flags re-read owed (P3, #1112).
fn any_busy(
    conn: &rusqlite::Connection,
    rows: &[KeptRow],
    label: ColourLabel,
) -> Result<bool, StoreError> {
    for row in rows {
        let busy: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM pending_op_messages pm \
               JOIN pending_ops o ON o.id = pm.op_id \
               WHERE pm.message_id = ?1 AND lower(o.keyword) = lower(?2)) \
             OR EXISTS (SELECT 1 FROM flags_owed WHERE message_id = ?1)",
            params![row.message_id.0, label.keyword()],
            |r| r.get(0),
        )?;
        if busy {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Every row copy `header` shows on in `account` (P4), or, without a Message-ID, row `id` alone.
/// A row whose folder hides `label` (#1156) isn't one: the user cleared it there, so it will
/// never read the label, and the copies that show it must still be provable.
fn members_of(
    conn: &rusqlite::Connection,
    account: i64,
    header: Option<&str>,
    id: i64,
    folder: FolderId,
    label: ColourLabel,
) -> Result<Vec<KeptRow>, StoreError> {
    Ok(match header {
        Some(h) => {
            let mut stmt = conn.prepare(
                "SELECT m.id, m.folder_id, m.uid FROM messages m \
                 JOIN folders f ON f.id = m.folder_id \
                 WHERE f.account_id = ?1 AND m.message_id_header = ?2 \
                 AND NOT EXISTS (SELECT 1 FROM local_colour_hidden x WHERE x.account_id = ?1 \
                   AND x.folder_id = m.folder_id AND x.message_id_header = ?2 AND x.label = ?3)",
            )?;
            let found = stmt.query_map(
                params![account, h, label.keyword().to_ascii_lowercase()],
                |r| {
                    Ok(KeptRow {
                        message_id: MessageId(r.get(0)?),
                        folder: FolderId(r.get(1)?),
                        uid: r.get(2)?,
                    })
                },
            )?;
            found.collect::<Result<_, _>>()?
        }
        None => {
            let uid: Option<u32> = conn
                .query_row("SELECT uid FROM messages WHERE id = ?1", params![id], |r| {
                    r.get(0)
                })
                .optional()?;
            uid.map(|uid| KeptRow {
                message_id: MessageId(id),
                folder,
                uid,
            })
            .into_iter()
            .collect()
        }
    })
}

/// #1129 item 4: whether `c` is still what it was when read, inside the drop's transaction:
/// the same rows (#1154 review 3: a copy that showed up in another folder since wasn't read, so
/// it isn't proven), the same keeping session for its label, nothing queued or owed, and the
/// label still kept.
fn still_candidate(tx: &Transaction<'_>, c: &KeptCandidate) -> Result<bool, StoreError> {
    let Some(first) = c.rows.first() else {
        return Ok(false);
    };
    let key = |r: &KeptRow| (r.message_id.0, r.folder.0, r.uid);
    let mut now: Vec<_> = members_of(
        tx,
        c.account.0,
        c.header.as_deref(),
        first.message_id.0,
        first.folder,
        c.label,
    )?
    .iter()
    .map(key)
    .collect();
    let mut then: Vec<_> = c.rows.iter().map(key).collect();
    now.sort_unstable();
    then.sort_unstable();
    if now != then {
        return Ok(false);
    }
    if any_busy(tx, &c.rows, c.label)? {
        return Ok(false);
    }
    let now: Option<(Option<i64>, bool)> = match &c.header {
        Some(header) => tx
            .query_row(
                &format!(
                    "SELECT {}, EXISTS (SELECT 1 FROM json_each(CASE WHEN json_valid(keywords_json) \
                     THEN keywords_json ELSE '[]' END) WHERE lower(value) = lower(?3)) \
                     FROM local_colours WHERE account_id = ?1 AND message_id_header = ?2",
                    session_of("kept_sessions_json", c.label)
                ),
                params![c.account.0, header, c.label.keyword()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?,
        None => match c.rows.first() {
            Some(row) => tx
                .query_row(
                    &format!(
                        "SELECT {}, EXISTS (SELECT 1 FROM json_each(CASE WHEN \
                         json_valid(local_keywords_json) THEN local_keywords_json ELSE '[]' END) \
                         WHERE lower(value) = lower(?2)) FROM messages WHERE id = ?1",
                        session_of("local_kept_sessions_json", c.label)
                    ),
                    params![row.message_id.0, c.label.keyword()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?,
            None => None,
        },
    };
    Ok(matches!(now, Some((session, true)) if session == c.kept_session))
}

/// How long a colour hide may stay with no row of its message in its folder before it is
/// dropped, even if some folder never syncs again (#1261): 30 days, in seconds.
///
/// Accepted: a device offline for longer (say 40 days) drops the hide on its first sync of
/// the folder that lost the row, before it syncs the folder another client moved the message
/// to, so that copy shows the colour again. Without the limit, a folder that stopped syncing
/// would keep every orphan hide for good.
pub const ORPHAN_HIDE_MAX_AGE: i64 = 30 * 24 * 60 * 60;

/// Seconds since the Unix epoch, now.
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

impl Store {
    /// Records that `folder` finished a sync now, and ages out the account's orphan colour
    /// hides (#1261). See [`Store::folder_synced_at`].
    pub fn folder_synced(&self, folder: FolderId) -> Result<(), StoreError> {
        self.folder_synced_at(folder, unix_now())
    }

    /// Records that `folder` synced as of `now` (Unix seconds): pass the time its sync
    /// started (SELECT), since what it read can be older than the end. Then ages out the
    /// account's orphan colour hides (#1261): hides kept in a folder that lost its last row of
    /// the message (migration 0042 stamps when). One is dropped once every loaded folder
    /// (selectable, first sync done) of the account synced after that, so the message turned
    /// up nowhere a move could have taken it, or [`ORPHAN_HIDE_MAX_AGE`] after it; one a folder
    /// reset left, whose message may only not be loaded again yet, only after the latter. Not
    /// while a queued action names the message: its refusal can still need the hide. The copy kept on this device is then
    /// settled: a label no row shows any more is dropped from it.
    pub fn folder_synced_at(&self, folder: FolderId, now: i64) -> Result<(), StoreError> {
        self.folder_synced_at_except(folder, now, &[])
    }

    /// [`Store::folder_synced_at`], where the hides in the folders of `except` age only
    /// through the age limit, as in [`Store::account_synced_at`]: a JMAP mailbox still
    /// waiting for its catch-up hasn't received its mail from before the Email state, so
    /// another folder's stamp doesn't cover its copy (#1911 self-review).
    pub fn folder_synced_at_except(
        &self,
        folder: FolderId,
        now: i64,
        except: &[FolderId],
    ) -> Result<(), StoreError> {
        let except = except_json(except);
        let tx = self.write_tx()?;
        let account: Option<i64> = tx
            .query_row(
                "UPDATE folders SET synced_at = ?2 WHERE id = ?1 RETURNING account_id",
                params![folder.0, now],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(account) = account {
            age_orphan_hides(&tx, account, now, &except)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Records that every folder of `account` synced now: a JMAP account's `Email/changes`
    /// covers them all at once (#1261). A mailbox not loaded yet (no first sync) isn't
    /// stamped, and isn't waited for either: a copy moved there before its first sync shows
    /// a colour cleared on its old folder again (accepted, #1261 review: a mailbox never
    /// opened would otherwise keep every orphan hide for the whole age limit).
    pub fn account_synced(&self, account: AccountId) -> Result<(), StoreError> {
        self.account_synced_at(account, unix_now(), &[])
    }

    /// [`Store::account_synced`] as of `now` (Unix seconds): pass the time the read of the
    /// changes started. The folders in `except` are not stamped, and their own hides age only
    /// through the age limit: a JMAP mailbox still waiting for its catch-up (#1901) hasn't received the mail
    /// from before the Email state yet, so the changes don't cover its copy (#1911). Each is
    /// stamped once its catch-up is done ([`Store::folder_synced_at`]).
    pub fn account_synced_at(
        &self,
        account: AccountId,
        now: i64,
        except: &[FolderId],
    ) -> Result<(), StoreError> {
        let except = except_json(except);
        let tx = self.write_tx()?;
        tx.execute(
            "UPDATE folders SET synced_at = ?2 \
             WHERE account_id = ?1 AND selectable = 1 AND uidvalidity IS NOT NULL \
             AND id NOT IN (SELECT value FROM json_each(?3))",
            params![account.0, now, except],
        )?;
        age_orphan_hides(&tx, account.0, now, &except)?;
        tx.commit()?;
        Ok(())
    }
}

/// `folders` as a JSON array of ids, for `json_each`.
fn except_json(folders: &[FolderId]) -> String {
    let ids: Vec<String> = folders.iter().map(|f| f.0.to_string()).collect();
    format!("[{}]", ids.join(","))
}

/// Drops `account`'s orphan colour hides that are old enough at `now` (#1261; see
/// [`Store::folder_synced_at`]), and settles the copy kept on this device. Hides in the
/// folders of `except`, a JSON array of folder ids ([`except_json`], `"[]"` for none), age only
/// through the age limit, never through the synced-after rule (#1911).
fn age_orphan_hides(
    tx: &Transaction<'_>,
    account: i64,
    now: i64,
    except: &str,
) -> Result<(), StoreError> {
    const HAS_ROW: &str = "EXISTS (SELECT 1 FROM messages m \
         WHERE m.folder_id = local_colour_hidden.folder_id \
         AND m.message_id_header = local_colour_hidden.message_id_header)";
    // A hide whose folder has a row again (a copy moved back, or adopted) waits no more.
    tx.execute(
        &format!(
            "UPDATE local_colour_hidden SET orphaned_at = NULL, reset_orphan = 0 \
             WHERE account_id = ?1 AND orphaned_at IS NOT NULL AND {HAS_ROW}"
        ),
        params![account],
    )?;
    // A stamp more than a day ahead came from a clock that ran fast: it counts from now,
    // or it would outlive both rules below until the clock caught up with it.
    tx.execute(
        "UPDATE local_colour_hidden SET orphaned_at = ?2 \
         WHERE account_id = ?1 AND orphaned_at > ?2 + 86400",
        params![account, now],
    )?;
    let stale: Vec<(i64, String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT folder_id, message_id_header, label FROM local_colour_hidden \
             WHERE account_id = ?1 AND orphaned_at IS NOT NULL \
             AND (orphaned_at <= ?2 - ?3 OR (reset_orphan = 0 \
               AND folder_id NOT IN (SELECT value FROM json_each(?4)) \
               AND orphaned_at < (SELECT min(coalesce(synced_at, 0)) FROM folders \
                 WHERE account_id = ?1 AND selectable = 1 AND uidvalidity IS NOT NULL))) \
             AND NOT EXISTS (SELECT 1 FROM pending_op_messages pm \
               JOIN pending_ops p ON p.id = pm.op_id \
               WHERE p.account_id = ?1 AND pm.kept_header = local_colour_hidden.message_id_header)",
        )?;
        let rows = stmt.query_map(params![account, now, ORPHAN_HIDE_MAX_AGE, except], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
        rows.collect::<Result<_, _>>()?
    };
    let mut headers: Vec<&str> = Vec::new();
    for (folder, header, label) in &stale {
        tx.execute(
            "DELETE FROM local_colour_hidden WHERE account_id = ?1 AND folder_id = ?2 \
             AND message_id_header = ?3 AND label = ?4",
            params![account, folder, header, label],
        )?;
        if !headers.contains(&header.as_str()) {
            headers.push(header);
        }
    }
    for header in headers {
        let any_row: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM messages m JOIN folders f ON f.id = m.folder_id \
             WHERE f.account_id = ?1 AND m.message_id_header = ?2)",
            params![account, header],
            |r| r.get(0),
        )?;
        // Copies left elsewhere: a label every one of them hides goes. With no copy loaded
        // anywhere the kept labels stay: a folder holds only its newest messages, so a copy
        // may still be on the server, and shows the colour the user never cleared there.
        if any_row {
            drop_unshown(tx, account, header)?;
        }
    }
    Ok(())
}
