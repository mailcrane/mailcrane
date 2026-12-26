//! Snoozed messages (M4-06). See `migrations/0009_snooze.sql` for the states.

use super::narrow;
use super::notify::MAX_DELIVERIES;
use crate::{AccountId, FolderId, MessageId, Store, StoreError};
use rusqlite::{params, OptionalExtension, Row};

/// Row id of a snooze.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SnoozeId(pub i64);

/// Where a snooze is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnoozeState {
    /// Snoozed on this device; the server move is still to do.
    ToSnooze,
    /// In the Snoozed folder on the server.
    Snoozed,
    /// Due or unsnoozed; the move back is still to do.
    ToWake,
}

impl SnoozeState {
    /// The name stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ToSnooze => "to_snooze",
            Self::Snoozed => "snoozed",
            Self::ToWake => "to_wake",
        }
    }

    fn parse(text: &str) -> Result<Self, StoreError> {
        Ok(match text {
            "to_snooze" => Self::ToSnooze,
            "snoozed" => Self::Snoozed,
            "to_wake" => Self::ToWake,
            _ => return Err(StoreError::Corrupt { column: "state" }),
        })
    }
}

/// How long a "back from snooze" notice waits for the app: 90 days.
const NOTICE_KEEP_SECS: i64 = 90 * 24 * 60 * 60;

/// A "back from snooze" notice waiting for the app's acknowledgement
/// (#1350, `migrations/0044_notice_ack.sql`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnoozeNotice {
    /// Row id: what the app acknowledges.
    pub id: i64,
    pub account_id: AccountId,
    /// The woken message's `Message-ID` header.
    pub message_id_header: String,
    /// The message's current row (#1368): a visible row outside the
    /// Snoozed folder, the moved-back copy before Gmail's All Mail copy;
    /// else its row in the Snoozed folder when it woke, while that row
    /// still exists; else `None`. Never an id whose row is gone.
    pub local_message_id: Option<MessageId>,
    /// The subject the snooze kept when it was made (#1386), else the
    /// Snoozed folder row's when it woke; empty if neither was known.
    pub subject: String,
    /// The sender as `kept_sender_sql` picks it (the display name, or the
    /// address when the name is blank or could claim an address or domain,
    /// #1466), by the same rule as [`SnoozeNotice::subject`].
    pub sender: String,
    /// When it woke, unix seconds UTC.
    pub woken_at: i64,
    /// How many times it has been delivered, this time included.
    pub deliveries: i64,
}

/// A new snooze.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSnooze {
    pub account_id: AccountId,
    /// The message's `Message-ID` header.
    pub message_id_header: String,
    /// Where it goes back to.
    pub original_folder_id: Option<FolderId>,
    /// The local row to hide until the server move is done, if any.
    pub hide_message: Option<MessageId>,
    /// The row whose subject and sender the snooze keeps for its "back from
    /// snooze" notice (#1386): the row the user snoozed. A snooze made
    /// again keeps what it had where this gives nothing.
    pub snapshot_from: Option<MessageId>,
    /// Wake time, unix seconds UTC.
    pub wake_at: i64,
}

/// A snooze [`Store::take_due_snoozes`] woke.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueSnooze {
    pub snooze: Snooze,
    /// The Snoozed folder whose row of the message it hid, if it found one.
    pub hidden_in: Option<FolderId>,
    /// The folder whose hidden row of the message it showed again, for a
    /// snooze the server never had (#1874 QA): `to_snooze` at step 0 with
    /// its row outside Snoozed, woken on this device.
    pub shown_in: Option<FolderId>,
    /// The folder that lists the message now that it is back (#1840): its
    /// wake destination, which lists its row in Snoozed until the move back
    /// lands, offline included (`woken_rows`). `None` when it has no
    /// destination (no original folder and no Inbox), and for a snooze the
    /// server never had (its folder is [`DueSnooze::shown_in`]).
    pub back_in: Option<FolderId>,
}

/// How long [`Store::next_snooze_wake`] puts off a due snooze whose move to
/// Snoozed is under way (`to_snooze` past step 0), which
/// [`Store::take_due_snoozes`] can't take until a sync finishes that move:
/// 15 minutes, so the background wake checks again then rather than at once
/// (#1874 QA: an overdue row reported as due but never taken made the
/// waker reschedule itself at once, for ever).
pub const SNOOZE_RECHECK_SECS: i64 = 15 * 60;

/// The rows [`Store::take_due_snoozes`] takes once due (in a statement on
/// `snoozes`): on the server (`snoozed`), or not moved yet (`to_snooze` at
/// step 0). Past step 0 a move is under way on the server, and the row is
/// left to the sync that finishes it (#1874 QA).
const TAKEABLE: &str = "(state = 'snoozed' OR (state = 'to_snooze' AND step = 0))";

/// The snoozes of accounts with no snooze replay (JMAP, local-only) that an
/// older version left woken (`to_wake` at step 0), waiting for a server move
/// back that never comes (#1918): [`Store::take_due_snoozes`] finishes them
/// on the device (in a statement on `snoozes`). So is one whose wake found a
/// move or delete of its row in Snoozed queued (the user's action replaced
/// the wake, #459): once that action lands or is undone. Not while it is
/// queued, so a wake never waits on it in a loop.
const LEFT_WAKING: &str = concat!(
    "(state = 'to_wake' AND step = 0 AND account_id IN (SELECT a.id FROM accounts a WHERE NOT ",
    snooze_replay_sql!("a"),
    ") AND NOT EXISTS (SELECT 1 FROM messages m JOIN folders f ON f.id = m.folder_id \
     JOIN pending_op_messages pm ON pm.message_id = m.id AND pm.uid = m.uid \
     JOIN pending_ops o ON o.id = pm.op_id AND o.folder_id = m.folder_id \
     WHERE f.account_id = snoozes.account_id \
     AND m.message_id_header = snoozes.message_id_header \
     AND o.kind IN ('move', 'expunge') AND ",
    snoozed_folder_sql!(),
    "))"
);

/// Whether `account` has a snooze replay (`snooze_replay_sql!`, #1918).
fn has_replay(conn: &rusqlite::Connection, account: AccountId) -> Result<bool, StoreError> {
    Ok(conn
        .query_row(
            concat!(
                "SELECT ",
                snooze_replay_sql!("a"),
                " FROM accounts a WHERE a.id = ?1"
            ),
            params![account.0],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(false))
}

/// The folder a wake of snooze `id` moves its message to
/// (`wake_destination_sql!`), if there is one.
fn wake_destination(
    conn: &rusqlite::Connection,
    id: SnoozeId,
) -> Result<Option<FolderId>, StoreError> {
    Ok(conn
        .query_row(
            concat!(
                "SELECT ",
                wake_destination_sql!(),
                " FROM snoozes s WHERE s.id = ?1"
            ),
            params![id.0],
            |r| r.get::<_, Option<i64>>(0),
        )
        .optional()?
        .flatten()
        .map(FolderId))
}

/// Keeps `message`, a row in `account`'s Snoozed folder being snoozed again,
/// in Snoozed, in `tx` (#1840): a hidden one is a woken message its
/// destination lists until the move back. The move back a device wake
/// queued is undone (#1918), with its "mark unread", which shows the row in
/// Snoozed as a snooze made there is; actions the user queued on the woken
/// row since stay (#1931 review). A row a server wake hid stays hidden: the
/// snooze stops that wake, and the snoozed view lists it, as before.
/// `false`, to refuse the snooze as waking, when the move can't be undone
/// any more (the replay has tried it). A visible row, or one outside
/// Snoozed, is left alone.
fn keep_woken_in_snoozed(
    tx: &rusqlite::Transaction<'_>,
    account: AccountId,
    message: MessageId,
) -> Result<bool, StoreError> {
    let hidden = |tx: &rusqlite::Transaction<'_>| -> Result<Option<bool>, StoreError> {
        Ok(tx
            .query_row(
                concat!(
                    "SELECT EXISTS (SELECT 1 FROM pending_op_messages pm \
                     JOIN pending_ops o ON o.id = pm.op_id \
                     WHERE pm.message_id = m.id AND pm.uid = m.uid \
                     AND o.folder_id = m.folder_id AND o.kind = 'move') \
                     FROM messages m JOIN folders f ON f.id = m.folder_id \
                     WHERE m.id = ?1 AND f.account_id = ?2 AND m.hidden = 1 AND ",
                    snoozed_folder_sql!()
                ),
                params![message.0, account.0],
                |r| r.get(0),
            )
            .optional()?)
    };
    match hidden(tx)? {
        None | Some(false) => Ok(true),
        Some(true) => {
            Ok(super::pending_ops::cancel_wake_move_in_tx(tx, message)? && hidden(tx)?.is_none())
        }
    }
}

/// Where [`move_back_on_device`] left a message: the folders whose lists changed.
#[derive(Default)]
struct MovedBack {
    /// The Snoozed folder a queued move takes it out of.
    hidden_in: Option<FolderId>,
    /// The Snoozed folder it is shown in again, having nowhere to go.
    shown_in: Option<FolderId>,
    /// The folder the queued move takes it to.
    back_in: Option<FolderId>,
}

/// Brings the message `header` of `account` back from its Snoozed folder on
/// the device, in `tx`, for an account with no snooze replay (#1918): its row
/// there gets a queued move to `dest` through the action queue, which a JMAP
/// replay carries out on the server and a local-only one on the device,
/// preceded by a queued "mark unread" when `mark_unread` and the row is read.
/// The snooze row must already be gone, or the move is refused as waking.
/// Nothing is queued for a row a queued move or delete is already taking
/// elsewhere (the user moved it during the snooze, #1417), nor for one
/// flagged `\Deleted`. With no row in Snoozed nothing is done; with no
/// destination the row is shown again in Snoozed, never left hidden.
fn move_back_on_device(
    tx: &rusqlite::Transaction<'_>,
    account: AccountId,
    header: &str,
    dest: Option<FolderId>,
    mark_unread: bool,
    now: i64,
) -> Result<MovedBack, StoreError> {
    let row: Option<(i64, i64, u32, bool, bool, bool, bool)> = tx
        .query_row(
            &format!(
                "SELECT m.id, m.folder_id, m.uid, m.seen, m.deleted, m.hidden, \
                 EXISTS (SELECT 1 FROM pending_op_messages pm \
                     JOIN pending_ops o ON o.id = pm.op_id \
                     WHERE pm.message_id = m.id AND pm.uid = m.uid \
                     AND o.folder_id = m.folder_id AND o.kind IN ('move', 'expunge')) \
                 FROM messages m WHERE m.id = ({SNOOZED_ROW_ID})"
            ),
            params![account.0, header],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .optional()?;
    let Some((m, folder, uid, seen, deleted, hidden, queued)) = row else {
        return Ok(MovedBack::default());
    };
    if queued {
        return Ok(MovedBack::default());
    }
    let message = [crate::OpMessage {
        message_id: MessageId(m),
        uid,
    }];
    match dest {
        Some(dest) if dest.0 != folder && !deleted => {
            if mark_unread && seen {
                super::pending_ops::queue_in_tx(
                    tx,
                    account,
                    crate::OpKind::MarkUnread,
                    FolderId(folder),
                    None,
                    &message,
                    now,
                    now,
                )?;
            }
            super::pending_ops::queue_in_tx(
                tx,
                account,
                crate::OpKind::Move,
                FolderId(folder),
                Some(dest),
                &message,
                now,
                now,
            )?;
            Ok(MovedBack {
                hidden_in: Some(FolderId(folder)),
                shown_in: None,
                back_in: Some(dest),
            })
        }
        _ if hidden => {
            // Hidden by an older version's wake (#1918): nowhere to go, so it
            // shows in Snoozed again rather than nowhere.
            tx.execute("UPDATE messages SET hidden = 0 WHERE id = ?1", params![m])?;
            Ok(MovedBack {
                shown_in: Some(FolderId(folder)),
                ..MovedBack::default()
            })
        }
        _ => Ok(MovedBack::default()),
    }
}

/// A stored snooze.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snooze {
    pub id: SnoozeId,
    pub account_id: AccountId,
    pub message_id_header: String,
    pub original_folder_id: Option<FolderId>,
    /// The hidden local row (state `ToSnooze` only).
    pub local_message_id: Option<MessageId>,
    pub wake_at: i64,
    pub state: SnoozeState,
    /// The wake time is in a server keyword, so other installs know it.
    pub on_server: bool,
    /// Mark it unread when it wakes (false when the user unsnoozed it).
    pub mark_unread: bool,
    pub attempts: u32,
    pub next_attempt_at: i64,
    /// How far a move without MOVE got (`migrations/0023_snooze_step.sql`):
    /// 0 when nothing has been done on the server yet.
    pub step: u8,
    /// The target folder's UIDNEXT recorded just before the COPY.
    pub target_uidnext: Option<u32>,
    /// When a rollback (step 4) began, unix seconds.
    pub rollback_since: Option<i64>,
    /// The copy's UID in the target, from the server's COPYUID
    /// (`migrations/0025_snooze_copy_uid.sql`, #450); `None` if it sent none.
    pub copy_uid: Option<u32>,
    /// The message's subject when it was snoozed
    /// (`migrations/0045_snooze_snapshot.sql`, #1386); empty if unknown.
    pub subject: String,
    /// Its sender then, as `kept_sender_sql` picks it: the display name, or
    /// the address when the name is blank or could claim an address or
    /// domain (#1466).
    pub sender: String,
}

impl Snooze {
    /// The row as this copy of it says it is: what a guarded write
    /// requires the stored row still to be (#459).
    pub fn seen(&self) -> SnoozeSeen {
        SnoozeSeen {
            id: self.id,
            state: self.state,
            step: self.step,
            wake_at: self.wake_at,
            mark_unread: self.mark_unread,
            target_uidnext: self.target_uidnext,
            copy_uid: self.copy_uid,
        }
    }
}

/// A snooze row as a sync read it (#459, invariant 5). Every write that
/// finishes, advances or deletes a row takes one, and changes nothing if
/// the stored row differs in any of these: the user changed it meanwhile,
/// and the next sync reads it again and decides afresh. Compared with
/// `IS`, so NULL columns match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnoozeSeen {
    pub id: SnoozeId,
    pub state: SnoozeState,
    pub step: u8,
    pub wake_at: i64,
    pub mark_unread: bool,
    pub target_uidnext: Option<u32>,
    pub copy_uid: Option<u32>,
}

impl SnoozeSeen {
    /// The same row after this sync's own write of `step`, and of
    /// `target_uidnext` and `copy_uid` where given.
    pub fn at_step(self, step: u8, target_uidnext: Option<u32>, copy_uid: Option<u32>) -> Self {
        Self {
            step,
            target_uidnext: target_uidnext.or(self.target_uidnext),
            copy_uid: copy_uid.or(self.copy_uid),
            ..self
        }
    }
}

/// The guard every conditional write ends its `WHERE` with: parameters ?1
/// to ?7 are the [`SnoozeSeen`] fields, in order ([`seen_params`]).
const SEEN: &str = "id = ?1 AND state IS ?2 AND step IS ?3 AND wake_at IS ?4 \
    AND mark_unread IS ?5 AND target_uidnext IS ?6 AND copy_uid IS ?7";

/// A queued move or delete of the snooze row's message as it is in
/// Snoozed, in its account (used inside a statement on `snoozes`).
const QUEUED_MOVE: &str = concat!(
    "SELECT 1 FROM pending_ops o \
    JOIN pending_op_messages pm ON pm.op_id = o.id \
    JOIN messages m ON m.id = pm.message_id \
    JOIN folders f ON f.id = m.folder_id \
    WHERE o.account_id = snoozes.account_id AND o.kind IN ('move', 'expunge') \
    AND f.account_id = snoozes.account_id AND ",
    snoozed_folder_sql!(),
    " AND m.message_id_header = snoozes.message_id_header"
);

impl Store {
    /// The account's folders the store counts as Mailcrane's Snoozed folder, by the same rule as
    /// mailcrane-core's `folder_match::is_snoozed` (`snoozed_folder_sql!`, #653). For the test that
    /// keeps the two the same.
    pub fn snoozed_folder_ids(&self, account: AccountId) -> Result<Vec<FolderId>, StoreError> {
        let mut stmt = self.conn.prepare(concat!(
            "SELECT f.id FROM folders f WHERE f.account_id = ?1 AND ",
            snoozed_folder_sql!(),
            " ORDER BY f.id"
        ))?;
        let ids = stmt
            .query_map(params![account.0], |r| r.get(0).map(FolderId))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ids)
    }
}

fn seen_params(s: &SnoozeSeen) -> Vec<rusqlite::types::Value> {
    use rusqlite::types::Value;
    vec![
        Value::Integer(s.id.0),
        Value::Text(s.state.as_str().to_owned()),
        Value::Integer(i64::from(s.step)),
        Value::Integer(s.wake_at),
        Value::Integer(i64::from(s.mark_unread)),
        s.target_uidnext
            .map_or(Value::Null, |v| Value::Integer(i64::from(v))),
        s.copy_uid
            .map_or(Value::Null, |v| Value::Integer(i64::from(v))),
    ]
}

/// A stored message with keywords that start with a given prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeywordedMessage {
    pub id: MessageId,
    pub message_id_header: Option<String>,
    /// The matching keywords.
    pub keywords: Vec<String>,
}

const COLS: &str = "id, account_id, message_id_header, original_folder_id, local_message_id, \
    wake_at, state, on_server, mark_unread, attempts, next_attempt_at, step, target_uidnext, \
    rollback_since, copy_uid, subject, sender";

fn from_row(r: &Row<'_>) -> Result<Snooze, StoreError> {
    Ok(Snooze {
        id: SnoozeId(r.get(0)?),
        account_id: AccountId(r.get(1)?),
        message_id_header: r.get(2)?,
        original_folder_id: r.get::<_, Option<i64>>(3)?.map(FolderId),
        local_message_id: r.get::<_, Option<i64>>(4)?.map(MessageId),
        wake_at: r.get(5)?,
        state: SnoozeState::parse(&r.get::<_, String>(6)?)?,
        on_server: narrow::<u8>(r.get(7)?, "on_server")? != 0,
        mark_unread: narrow::<u8>(r.get(8)?, "mark_unread")? != 0,
        attempts: narrow(r.get(9)?, "attempts")?,
        next_attempt_at: r.get(10)?,
        step: narrow(r.get(11)?, "step")?,
        target_uidnext: r
            .get::<_, Option<i64>>(12)?
            .map(|v| narrow(v, "target_uidnext"))
            .transpose()?,
        rollback_since: r.get(13)?,
        copy_uid: r
            .get::<_, Option<i64>>(14)?
            .map(|v| narrow(v, "copy_uid"))
            .transpose()?,
        subject: r.get(15)?,
        sender: r.get(16)?,
    })
}

/// The sender a snooze keeps for its notice, from the `messages` columns
/// prefixed with `$p` (`""` or `"m."`): the display name, unless it is blank
/// or could claim an address or domain, then the address (`''` if none).
///
/// Blank is what the SQL function [`SHOWS_NOTHING`] says (#2649): `NULL`,
/// spaces, or a name of zero-width spaces, the Braille blank or a control,
/// which shows nothing in the app but which SQL `TRIM` (spaces only) can't
/// tell. The kept sender outlives the row, so the address is kept while it
/// is known.
///
/// The store can't run the look-alike check (#1466,
/// `mailcrane_core::phishing::display_name_warning`), and the kept sender
/// outlives the row, so nothing could check it later. That check only fires
/// on a name holding a dot, or a character its `normalise` maps to one
/// ([`mailcrane_mime::holds_a_dot`], #2673, #2689), against an address with an `@`, and without one any
/// address or domain in the name is a claim (#2665,
/// `mailcrane_core::phishing::unbacked_claim`): any such name keeps the
/// address instead, or `''` with none. Honest names with a dot (`J. Smith`)
/// are named by their address too, which is still who sent the message.
macro_rules! kept_sender_sql {
    ($p:literal) => {
        concat!(
            "CASE WHEN line_shows_nothing(",
            $p,
            "from_name) OR has_a_dot(",
            $p,
            "from_name) THEN COALESCE(",
            $p,
            "from_addr, '') ELSE TRIM(",
            $p,
            "from_name) END"
        )
    };
}

/// The SQL functions [`kept_sender_sql`] calls (#2649, #2673).
const SHOWS_NOTHING: &str = "line_shows_nothing";
const HAS_A_DOT: &str = "has_a_dot";

/// Registers `line_shows_nothing(text)` on `conn` (#2649): 1 when
/// [`mailcrane_mime::line_shows_nothing`] says the text shows nothing on one
/// line, as the app's sender rows decide it (`mailcrane-ffi`'s `sender.rs`),
/// so the notice's kept sender and the rows agree; 0 otherwise. Anything
/// that isn't text (`NULL`, a blob) shows nothing.
///
/// Also `has_a_dot(text)` (#2673, #2689): 1 when the text holds a
/// character that reads as a dot where it is, or a digit with a full stop
/// ([`mailcrane_mime::holds_a_dot`]), what the core's look-alike check maps
/// to `.`; 0 otherwise, and for anything that isn't text.
pub(crate) fn register(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    use rusqlite::functions::FunctionFlags;
    use rusqlite::types::ValueRef;
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    conn.create_scalar_function(SHOWS_NOTHING, 1, flags, |ctx| {
        Ok(match ctx.get_raw(0) {
            ValueRef::Text(text) => {
                mailcrane_mime::line_shows_nothing(&String::from_utf8_lossy(text))
            }
            _ => true,
        })
    })?;
    conn.create_scalar_function(HAS_A_DOT, 1, flags, |ctx| {
        Ok(match ctx.get_raw(0) {
            ValueRef::Text(text) => mailcrane_mime::holds_a_dot(&String::from_utf8_lossy(text)),
            _ => false,
        })
    })
}

/// Subject and sender of message row ?1, for a snooze's snapshot (#1386):
/// the sender as [`kept_sender_sql`] picks it.
const SNAPSHOT: &str = concat!(
    "SELECT subject, ",
    kept_sender_sql!(""),
    " FROM messages WHERE id = ?1"
);

/// The snapshot of `message`, or two empty strings if there's none.
fn snapshot(
    conn: &rusqlite::Connection,
    message: Option<MessageId>,
) -> Result<(String, String), StoreError> {
    let Some(m) = message else {
        return Ok(Default::default());
    };
    Ok(conn
        .query_row(SNAPSHOT, params![m.0], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .unwrap_or_default())
}

/// The message's row in its account's Snoozed folder (?1 the account, ?2
/// the `Message-ID`), as `find_message_by_header` orders them, with that
/// folder's id.
const SNOOZED_ROW: &str = concat!(
    "SELECT m.id, f.id FROM messages m JOIN folders f ON f.id = m.folder_id \
     WHERE f.account_id = ?1 AND ",
    snoozed_folder_sql!(),
    " AND m.message_id_header = ?2 ORDER BY m.deleted, m.id LIMIT 1"
);

/// The id of [`SNOOZED_ROW`]'s row (?1 the account, ?2 the `Message-ID`),
/// for use as a scalar subquery.
const SNOOZED_ROW_ID: &str = concat!(
    "SELECT m.id FROM messages m JOIN folders f ON f.id = m.folder_id \
     WHERE f.account_id = ?1 AND ",
    snoozed_folder_sql!(),
    " AND m.message_id_header = ?2 ORDER BY m.deleted, m.id LIMIT 1"
);

/// The current row of notice `n`'s message (#1368): a visible row in its
/// account with that `Message-ID`, outside the Snoozed folder; a live row
/// first, then one outside the `\All` folder (RFC 6154 §2: the moved-back
/// copy wins over the copy every message also has there), then the newest.
/// Rows in Trash and Junk don't count.
const CURRENT_ROW: &str = concat!(
    "(SELECT m.id FROM messages m JOIN folders f ON f.id = m.folder_id \
     WHERE f.account_id = n.account_id AND m.message_id_header = n.message_id_header \
     AND m.hidden = 0 AND COALESCE(f.role, '') NOT IN ('trash', 'junk') AND COALESCE(NOT ",
    snoozed_folder_sql!(),
    ", 1) ORDER BY m.deleted, COALESCE(f.role, '') = 'all', m.id DESC LIMIT 1)"
);

/// Notice `n`'s message's visible row in the folder its wake moved it to
/// (#1368), live first: its destination while that folder exists, else the
/// account's Inbox by role, else the folder named INBOX, as
/// `wake_destination_sql!` falls back (#1417 review).
const DESTINATION_ROW: &str = "(SELECT m.id FROM messages m JOIN folders f ON f.id = m.folder_id \
     WHERE f.account_id = n.account_id AND m.message_id_header = n.message_id_header \
     AND m.hidden = 0 AND f.id = COALESCE( \
     (SELECT d.id FROM folders d WHERE d.id = n.destination_folder_id), \
     (SELECT i.id FROM folders i WHERE i.account_id = n.account_id AND i.role = 'inbox' \
      ORDER BY i.remote_name LIMIT 1), \
     (SELECT i.id FROM folders i WHERE i.account_id = n.account_id \
      AND lower(i.remote_name) = 'inbox' ORDER BY i.remote_name LIMIT 1)) \
     ORDER BY m.deleted, m.id DESC LIMIT 1)";

/// What [`Store::snooze_messages`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Snoozing {
    /// Snoozed, one row per message, in order.
    Done(Vec<SnoozeId>),
    /// Nothing changed: a message is being woken past step 0 (#431).
    Waking,
}

impl Store {
    /// Snoozes a message: hides `hide_message` and records the snooze, in
    /// one transaction. Snoozing a message that is already snoozed changes
    /// its wake time (the server keyword is updated on the next run).
    /// Returns `None` if the message is being woken past step 0 (#431):
    /// then nothing is changed (see [`Store::snooze_messages`]).
    pub fn snooze_message(&self, s: &NewSnooze) -> Result<Option<SnoozeId>, StoreError> {
        Ok(match self.snooze_messages(std::slice::from_ref(s))? {
            Snoozing::Done(ids) => ids.first().copied(),
            Snoozing::Waking => None,
        })
    }

    /// Snoozes several messages in one transaction: all of them, or none
    /// if any is being woken past step 0 (#431, lead's decision on #455).
    /// Such a wake has started moving the message on the server, so a new
    /// snooze would cross it: the user snoozes again once it lands.
    pub fn snooze_messages(&self, plans: &[NewSnooze]) -> Result<Snoozing, StoreError> {
        let tx = self.write_tx()?;
        for s in plans {
            let waking: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM snoozes WHERE account_id = ?1 \
                     AND message_id_header = ?2 AND state = 'to_wake' AND step > 0)",
                params![s.account_id.0, s.message_id_header],
                |r| r.get(0),
            )?;
            if waking {
                return Ok(Snoozing::Waking);
            }
        }
        let mut ids = Vec::with_capacity(plans.len());
        for s in plans {
            // Snoozed again from where its wake lists it: its hidden row in
            // Snoozed (#1840). Dropped here, nothing is committed.
            if let (None, Some(m)) = (s.hide_message, s.snapshot_from) {
                if !keep_woken_in_snoozed(&tx, s.account_id, m)? {
                    return Ok(Snoozing::Waking);
                }
            }
            // Read before hiding, while the row is known for sure (#1386).
            let (subject, sender) = snapshot(&tx, s.snapshot_from)?;
            if let Some(message) = s.hide_message {
                tx.execute(
                    "UPDATE messages SET hidden = 1 WHERE id = ?1",
                    params![message.0],
                )?;
            }
            tx.execute(
                "INSERT INTO snoozes (account_id, message_id_header, original_folder_id, \
                 local_message_id, wake_at, state, subject, sender) \
                 VALUES (?1, ?2, ?3, ?4, ?5, 'to_snooze', ?6, ?7) \
                 ON CONFLICT (account_id, message_id_header) DO UPDATE SET \
                 wake_at = excluded.wake_at, state = 'to_snooze', mark_unread = 1, \
                 subject = CASE WHEN excluded.subject <> '' THEN excluded.subject ELSE subject END, \
                 sender = CASE WHEN excluded.sender <> '' THEN excluded.sender ELSE sender END, \
                 local_message_id = COALESCE(excluded.local_message_id, local_message_id), \
                 original_folder_id = COALESCE(original_folder_id, excluded.original_folder_id), \
                 attempts = 0, next_attempt_at = 0, \
                 step = CASE WHEN state = 'to_snooze' THEN step ELSE 0 END, \
                 target_uidnext = CASE WHEN state = 'to_snooze' THEN target_uidnext ELSE NULL END, \
                 rollback_since = CASE WHEN state = 'to_snooze' THEN rollback_since ELSE NULL END",
                params![
                    s.account_id.0,
                    s.message_id_header,
                    s.original_folder_id.map(|f| f.0),
                    s.hide_message.map(|m| m.0),
                    s.wake_at,
                    subject,
                    sender
                ],
            )?;
            ids.push(SnoozeId(tx.query_row(
                "SELECT id FROM snoozes WHERE account_id = ?1 AND message_id_header = ?2",
                params![s.account_id.0, s.message_id_header],
                |r| r.get(0),
            )?));
        }
        tx.commit()?;
        Ok(Snoozing::Done(ids))
    }

    /// Records a snooze another install made (learnt from the server
    /// keyword on `message`, its row in the Snoozed folder, whose subject
    /// and sender it keeps, #1386). Does nothing if this message already
    /// has one.
    pub fn learn_snooze(
        &self,
        account: AccountId,
        message_id_header: &str,
        wake_at: i64,
        message: Option<MessageId>,
    ) -> Result<bool, StoreError> {
        let tx = self.write_tx()?;
        let (subject, sender) = snapshot(&tx, message)?;
        let n = tx.execute(
            "INSERT OR IGNORE INTO snoozes (account_id, message_id_header, wake_at, state, \
             on_server, subject, sender) VALUES (?1, ?2, ?3, 'snoozed', 1, ?4, ?5)",
            params![account.0, message_id_header, wake_at, subject, sender],
        )?;
        tx.commit()?;
        Ok(n > 0)
    }

    /// The snooze of a message, by `Message-ID`.
    pub fn get_snooze(
        &self,
        account: AccountId,
        message_id_header: &str,
    ) -> Result<Option<Snooze>, StoreError> {
        let sql =
            format!("SELECT {COLS} FROM snoozes WHERE account_id = ?1 AND message_id_header = ?2");
        self.conn
            .query_row(&sql, params![account.0, message_id_header], |r| {
                Ok(from_row(r))
            })
            .optional()?
            .transpose()
    }

    /// All snoozes of an account (`None`: of every account), soonest first.
    pub fn list_snoozes(&self, account: Option<AccountId>) -> Result<Vec<Snooze>, StoreError> {
        let sql = format!(
            "SELECT {COLS} FROM snoozes WHERE ?1 IS NULL OR account_id = ?1 \
             ORDER BY wake_at, id"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params![account.map(|a| a.0)], |r| Ok(from_row(r)))?;
        rows.map(|r| r?).collect()
    }

    /// The earliest time [`Store::take_due_snoozes`] has something to take,
    /// for scheduling the next wake (unix seconds UTC), or `None` when
    /// nothing is snoozed. A time at or before `now` is only ever returned
    /// for a row `take_due_snoozes(now)` takes (#1874 QA): a due row whose
    /// move to Snoozed is under way counts at `now` plus
    /// [`SNOOZE_RECHECK_SECS`] instead, until the sync that finishes the move
    /// makes it takeable. Rows already woken (`to_wake`) don't count, except
    /// one `take_due_snoozes` finishes on the device (`LEFT_WAKING`, #1918),
    /// which counts at `now`.
    pub fn next_snooze_wake(&self, now: i64) -> Result<Option<i64>, StoreError> {
        Ok(self.conn.query_row(
            &format!(
                "SELECT MIN(CASE WHEN {LEFT_WAKING} THEN ?1 WHEN {TAKEABLE} THEN wake_at \
                 ELSE MAX(wake_at, ?1 + ?2) END) \
                 FROM snoozes WHERE state <> 'to_wake' OR {LEFT_WAKING}"
            ),
            params![now, SNOOZE_RECHECK_SECS],
            |r| r.get(0),
        )?)
    }

    /// Whether a sync carries `account`'s snoozes out on its server (IMAP,
    /// not local-only: `snooze_replay_sql!`, #1918). Without one, a snooze
    /// is finished on the device at its wake or unsnooze. `false` for an
    /// account that doesn't exist.
    pub fn has_snooze_replay(&self, account: AccountId) -> Result<bool, StoreError> {
        has_replay(&self.conn, account)
    }

    /// The folder a wake of `account`'s snooze of `message_id_header` brings
    /// it back to (`wake_destination_sql!`: its original folder, else the
    /// Inbox), which lists it from its wake until its move back lands
    /// (#1840). `None` with no snooze or no such folder.
    pub fn snooze_destination(
        &self,
        account: AccountId,
        message_id_header: &str,
    ) -> Result<Option<FolderId>, StoreError> {
        Ok(self
            .conn
            .query_row(
                concat!(
                    "SELECT ",
                    wake_destination_sql!(),
                    " FROM snoozes s WHERE s.account_id = ?1 AND s.message_id_header = ?2"
                ),
                params![account.0, message_id_header],
                |r| r.get::<_, Option<i64>>(0),
            )
            .optional()?
            .flatten()
            .map(FolderId))
    }

    /// The folder that lists `message`, a hidden row in Snoozed, as a woken
    /// message until its move back lands (`woken_rows`, #1840), or `None`
    /// when no folder lists it that way.
    pub fn woken_listed_in(&self, message: MessageId) -> Result<Option<FolderId>, StoreError> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT w.dest FROM ({}) w WHERE w.id = ?1 LIMIT 1",
                    super::woken_rows("1", true)
                ),
                params![message.0],
                |r| r.get(0).map(FolderId),
            )
            .optional()?)
    }

    /// Wakes every snooze due at `now` and returns them. Each is returned
    /// once. A snooze on the server (`Snoozed`), or one made again of a
    /// message already in Snoozed whose server work hasn't started
    /// (`ToSnooze` at step 0 with no hidden row), becomes `ToWake`: the next
    /// sync moves it back. A snooze the server never had (`ToSnooze` at step
    /// 0 with a hidden row outside Snoozed: snoozed offline and never synced)
    /// comes back on this device (#1874 QA), unless a copy of it is in
    /// Snoozed (snoozed again from a Gmail label: `ToWake` then). Its row is
    /// shown again, marked unread through a queued action when the wake asks
    /// for that, and the snooze is dropped. Nothing was moved on the server,
    /// and a sync that read the row before this finds it gone and sends
    /// nothing (every step is guarded, #459); a keyword it had already set
    /// stays on the message in its own folder, where nothing reads it (as
    /// after a refused snooze).
    /// A snooze whose server move is under way (`ToSnooze` past step 0) is
    /// left to the sync that finishes it.
    ///
    /// On an account with no snooze replay (JMAP, local-only:
    /// [`Store::has_snooze_replay`]) no sync ever moves it back, so the wake
    /// is finished here (#1918): the snooze is dropped, and its message's
    /// row in Snoozed gets a queued move to its wake destination (and a
    /// queued "mark unread" when the wake asks for it), which the account's
    /// replay carries out. A `ToWake` row such an account was left with by
    /// an older version is finished the same way at the next call, without
    /// a second notice.
    ///
    /// Until the move back lands, offline included, the wake destination
    /// lists the woken message by its hidden row in Snoozed (#1840,
    /// [`DueSnooze::back_in`]).
    ///
    /// In the same transaction (#1368)
    /// each also gets a "back from snooze" notice, which
    /// [`Store::pending_snooze_notices`] returns until the app acknowledges
    /// it (#1350), and its message's row in the account's Snoozed folder, if
    /// there is one, is hidden until the move back. The notice keeps that
    /// row, and the subject and sender the snooze kept when it was made
    /// (#1386), or that row's where the snooze kept none. While a move or
    /// delete of its message's Snoozed row is queued, the notice is held
    /// back ([`Store::pending_snooze_notices`]): undone or refused, it is
    /// delivered; done, the server wake finds the message gone and drops it
    /// (#1417 review).
    pub fn take_due_snoozes(&self, now: i64) -> Result<Vec<DueSnooze>, StoreError> {
        let tx = self.write_tx()?;
        let due = {
            let sql = format!(
                "SELECT {COLS} FROM snoozes WHERE ({TAKEABLE} AND wake_at <= ?1) \
                 OR {LEFT_WAKING} ORDER BY wake_at, id"
            );
            let mut stmt = tx.prepare(&sql)?;
            let rows = stmt.query_map(params![now], |r| Ok(from_row(r)))?;
            rows.map(|r| r?).collect::<Result<Vec<_>, _>>()?
        };
        let mut woken = Vec::with_capacity(due.len());
        for mut s in due {
            let row: Option<(i64, i64)> = tx
                .query_row(
                    SNOOZED_ROW,
                    params![s.account_id.0, s.message_id_header],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            // Not moved, and no copy in Snoozed: the server never had it. A
            // message snoozed again from another copy (a Gmail label) while
            // one is in Snoozed is moved back by the sync instead.
            if s.state == SnoozeState::ToSnooze && s.local_message_id.is_some() && row.is_none() {
                woken.push(Self::wake_unmoved(&tx, s, now)?);
                continue;
            }
            // No sync will move it back (JMAP, local-only): done here (#1918).
            if !has_replay(&tx, s.account_id)? {
                woken.push(Self::wake_on_device(&tx, s, now)?);
                continue;
            }
            let local = row.map(|(m, _)| m);
            tx.execute(
                concat!(
                    "INSERT INTO snooze_notices (account_id, message_id_header, woken_at, \
                     local_message_id, subject, sender, destination_folder_id) \
                     SELECT s.account_id, s.message_id_header, ?2, m.id, \
                     COALESCE(NULLIF(s.subject, ''), m.subject, ''), \
                     COALESCE(NULLIF(s.sender, ''), ",
                    kept_sender_sql!("m."),
                    ", ''), ",
                    wake_destination_sql!(),
                    " FROM snoozes s LEFT JOIN messages m ON m.id = ?3 WHERE s.id = ?1"
                ),
                params![s.id.0, now, local],
            )?;
            // Shown unread in its destination when the wake marks it so: the
            // row itself, so reading it there queues a "mark read" (#1840).
            if let Some(m) = local {
                tx.execute(
                    "UPDATE messages SET hidden = 1, seen = CASE WHEN ?2 THEN 0 ELSE seen END \
                     WHERE id = ?1",
                    params![m, s.mark_unread],
                )?;
            }
            // Snoozed again from another copy (a Gmail label) that never left
            // its folder: show it again now, since the sync that finishes the
            // wake only deletes the Snoozed copy (#1874 review).
            let mut shown_in = None;
            if s.state == SnoozeState::ToSnooze {
                if let Some(copy) = s.local_message_id.take() {
                    shown_in = tx
                        .query_row(
                            "UPDATE messages SET hidden = 0 \
                             WHERE id = ?1 AND message_id_header = ?2 AND hidden = 1 \
                             RETURNING folder_id",
                            params![copy.0, s.message_id_header],
                            |r| r.get(0).map(FolderId),
                        )
                        .optional()?;
                    tx.execute(
                        "UPDATE snoozes SET local_message_id = NULL WHERE id = ?1",
                        params![s.id.0],
                    )?;
                }
            }
            let back_in = match row {
                Some(_) => wake_destination(&tx, s.id)?,
                None => None,
            };
            woken.push(DueSnooze {
                snooze: s,
                hidden_in: row.map(|(_, f)| FolderId(f)),
                shown_in,
                back_in,
            });
        }
        tx.execute(
            &format!(
                "UPDATE snoozes SET state = 'to_wake', attempts = 0, next_attempt_at = 0, \
                 step = 0, target_uidnext = NULL, rollback_since = NULL, copy_uid = NULL \
                 WHERE {TAKEABLE} AND wake_at <= ?1"
            ),
            params![now],
        )?;
        tx.commit()?;
        Ok(woken)
    }

    /// [`Store::take_due_snoozes`]'s wake of `s`, a snooze the server never
    /// had (`ToSnooze` at step 0 with a hidden row), in `tx`: writes its
    /// notice, shows its row again, queues "mark unread" when the wake asks
    /// for it and the row is read, and drops the snooze (#1874 QA). A row a
    /// sync has removed since (or an id that now names another message, or a
    /// row already shown) is left alone: the next sync of its folder brings
    /// the message back unhidden.
    fn wake_unmoved(
        tx: &rusqlite::Transaction<'_>,
        s: Snooze,
        now: i64,
    ) -> Result<DueSnooze, StoreError> {
        let row: Option<(i64, i64, u32, bool)> = match s.local_message_id {
            Some(m) => tx
                .query_row(
                    "SELECT id, folder_id, uid, seen FROM messages \
                     WHERE id = ?1 AND message_id_header = ?2 AND hidden = 1",
                    params![m.0, s.message_id_header],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?,
            None => None,
        };
        tx.execute(
            concat!(
                "INSERT INTO snooze_notices (account_id, message_id_header, woken_at, \
                 local_message_id, subject, sender, destination_folder_id) \
                 SELECT s.account_id, s.message_id_header, ?2, m.id, \
                 COALESCE(NULLIF(s.subject, ''), m.subject, ''), \
                 COALESCE(NULLIF(s.sender, ''), ",
                kept_sender_sql!("m."),
                ", ''), COALESCE(m.folder_id, ",
                wake_destination_sql!(),
                ") FROM snoozes s LEFT JOIN messages m ON m.id = ?3 WHERE s.id = ?1"
            ),
            params![s.id.0, now, row.map(|(m, ..)| m)],
        )?;
        if let Some((m, folder, uid, seen)) = row {
            tx.execute("UPDATE messages SET hidden = 0 WHERE id = ?1", params![m])?;
            if s.mark_unread && seen {
                super::pending_ops::queue_in_tx(
                    tx,
                    s.account_id,
                    crate::OpKind::MarkUnread,
                    FolderId(folder),
                    None,
                    &[crate::OpMessage {
                        message_id: MessageId(m),
                        uid,
                    }],
                    now,
                    now,
                )?;
            }
        }
        tx.execute("DELETE FROM snoozes WHERE id = ?1", params![s.id.0])?;
        Ok(DueSnooze {
            snooze: s,
            hidden_in: None,
            shown_in: row.map(|(_, f, ..)| FolderId(f)),
            back_in: None,
        })
    }

    /// [`Store::take_due_snoozes`]'s wake of `s`, a snooze of an account
    /// with no snooze replay (JMAP, local-only: no sync moves it back), in
    /// `tx` (#1918): writes its notice (not for a `to_wake` row an older
    /// version left, which had one at its wake), shows again a copy it was
    /// snoozed from outside Snoozed (a Gmail label), drops the snooze, and
    /// brings the message's row in Snoozed back to its wake destination
    /// through the action queue ([`move_back_on_device`]).
    fn wake_on_device(
        tx: &rusqlite::Transaction<'_>,
        mut s: Snooze,
        now: i64,
    ) -> Result<DueSnooze, StoreError> {
        // A move or delete of its row in Snoozed is queued: the user's
        // action replaces the wake (#459). The snooze stays, `to_wake`, until
        // that action lands or is undone (`LEFT_WAKING`), and no notice.
        let queued: bool = tx.query_row(
            &format!(
                "SELECT EXISTS (SELECT 1 FROM messages m \
                 JOIN pending_op_messages pm ON pm.message_id = m.id AND pm.uid = m.uid \
                 JOIN pending_ops o ON o.id = pm.op_id AND o.folder_id = m.folder_id \
                 WHERE m.id = ({SNOOZED_ROW_ID}) AND o.kind IN ('move', 'expunge'))"
            ),
            params![s.account_id.0, s.message_id_header],
            |r| r.get(0),
        )?;
        if queued {
            tx.execute(
                "UPDATE snoozes SET state = 'to_wake', step = 0, attempts = 0, \
                 next_attempt_at = 0 WHERE id = ?1",
                params![s.id.0],
            )?;
            return Ok(DueSnooze {
                snooze: s,
                hidden_in: None,
                shown_in: None,
                back_in: None,
            });
        }
        if s.state != SnoozeState::ToWake {
            tx.execute(
                concat!(
                    "INSERT INTO snooze_notices (account_id, message_id_header, woken_at, \
                     local_message_id, subject, sender, destination_folder_id) \
                     SELECT s.account_id, s.message_id_header, ?2, m.id, \
                     COALESCE(NULLIF(s.subject, ''), m.subject, ''), \
                     COALESCE(NULLIF(s.sender, ''), ",
                    kept_sender_sql!("m."),
                    ", ''), ",
                    wake_destination_sql!(),
                    " FROM snoozes s LEFT JOIN messages m ON m.id = (",
                    "SELECT m.id FROM messages m JOIN folders f ON f.id = m.folder_id \
                     WHERE f.account_id = s.account_id AND ",
                    snoozed_folder_sql!(),
                    " AND m.message_id_header = s.message_id_header \
                     ORDER BY m.deleted, m.id LIMIT 1) WHERE s.id = ?1"
                ),
                params![s.id.0, now],
            )?;
        }
        let dest = wake_destination(tx, s.id)?;
        let mut shown_in = None;
        if let Some(copy) = s.local_message_id.take() {
            shown_in = tx
                .query_row(
                    "UPDATE messages SET hidden = 0 \
                     WHERE id = ?1 AND message_id_header = ?2 AND hidden = 1 \
                     RETURNING folder_id",
                    params![copy.0, s.message_id_header],
                    |r| r.get(0).map(FolderId),
                )
                .optional()?;
        }
        // Gone first: a queued move of a waking message is refused.
        tx.execute("DELETE FROM snoozes WHERE id = ?1", params![s.id.0])?;
        // A copy it was snoozed from is shown again: a move of the one in
        // Snoozed too would leave two in the destination, so that one is
        // only shown again if an older version's wake hid it.
        let moved = move_back_on_device(
            tx,
            s.account_id,
            &s.message_id_header,
            dest.filter(|_| shown_in.is_none()),
            s.mark_unread,
            now,
        )?;
        Ok(DueSnooze {
            snooze: s,
            hidden_in: moved.hidden_in,
            shown_in: shown_in.or(moved.shown_in),
            back_in: moved.back_in,
        })
    }

    /// The "back from snooze" notices the app hasn't acknowledged, oldest
    /// first (#1350). Each call counts as a delivery: a notice delivered
    /// [`MAX_DELIVERIES`] times, or woken more than 90 days before `now`, is
    /// dropped instead. So is one that no longer applies (#1368), as
    /// `take_new_mail` drops new mail that no longer qualifies: its message
    /// was snoozed again, a newer notice exists for it, or, once the move
    /// back is done, its row in the folder the wake moved it to is read or
    /// deleted, or its only visible copies are in Trash or Junk. With no
    /// such row the notice is kept. One transaction.
    pub fn pending_snooze_notices(&self, now: i64) -> Result<Vec<SnoozeNotice>, StoreError> {
        let tx = self.write_tx()?;
        tx.execute(
            "DELETE FROM snooze_notices WHERE deliveries >= ?1 OR woken_at < ?2",
            params![MAX_DELIVERIES, now.saturating_sub(NOTICE_KEEP_SECS)],
        )?;
        // Snoozed again: the next wake makes a fresh notice.
        tx.execute(
            "DELETE FROM snooze_notices AS n WHERE EXISTS (SELECT 1 FROM snoozes s \
             WHERE s.account_id = n.account_id AND s.message_id_header = n.message_id_header \
             AND s.state IN ('to_snooze', 'snoozed'))",
            [],
        )?;
        // Woke twice: the newest stays.
        tx.execute(
            "DELETE FROM snooze_notices AS n WHERE EXISTS (SELECT 1 FROM snooze_notices o \
             WHERE o.account_id = n.account_id AND o.message_id_header = n.message_id_header \
             AND o.id > n.id)",
            [],
        )?;
        // Back, and read or deleted since: only the row where the wake put
        // it counts. A copy elsewhere (a Gmail label, All Mail) can still be
        // marked read from before the snooze until that folder syncs. Moved
        // to Trash or Junk since, with no other visible copy, counts as
        // deleted.
        tx.execute(
            &format!(
                "DELETE FROM snooze_notices AS n WHERE NOT EXISTS (SELECT 1 FROM snoozes s \
                 WHERE s.account_id = n.account_id AND s.message_id_header = n.message_id_header) \
                 AND (EXISTS (SELECT 1 FROM messages c WHERE c.id = {DESTINATION_ROW} \
                 AND (c.seen = 1 OR c.deleted = 1)) \
                 OR ({CURRENT_ROW} IS NULL AND EXISTS (SELECT 1 FROM messages t \
                 JOIN folders tf ON tf.id = t.folder_id WHERE tf.account_id = n.account_id \
                 AND t.message_id_header = n.message_id_header AND t.hidden = 0 \
                 AND tf.role IN ('trash', 'junk'))))"
            ),
            [],
        )?;
        // Held back, neither delivered nor counted, while a move or delete
        // of the message's Snoozed row is queued (#1417 review).
        let notices = {
            let mut stmt = tx.prepare(&format!(
                "SELECT n.id, n.account_id, n.message_id_header, \
                 COALESCE({CURRENT_ROW}, (SELECT k.id FROM messages k \
                 WHERE k.id = n.local_message_id)), \
                 n.woken_at, n.deliveries, n.subject, n.sender FROM snooze_notices n \
                 WHERE NOT EXISTS (SELECT 1 FROM snoozes WHERE snoozes.account_id = n.account_id \
                 AND snoozes.message_id_header = n.message_id_header AND EXISTS ({QUEUED_MOVE})) \
                 ORDER BY n.woken_at, n.id"
            ))?;
            let rows = stmt.query_map([], |r| {
                Ok(SnoozeNotice {
                    id: r.get(0)?,
                    account_id: AccountId(r.get(1)?),
                    message_id_header: r.get(2)?,
                    local_message_id: r.get::<_, Option<i64>>(3)?.map(MessageId),
                    woken_at: r.get(4)?,
                    deliveries: r.get::<_, i64>(5)?.saturating_add(1),
                    subject: r.get(6)?,
                    sender: r.get(7)?,
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        for n in &notices {
            tx.execute(
                "UPDATE snooze_notices SET deliveries = deliveries + 1 WHERE id = ?1",
                params![n.id],
            )?;
        }
        tx.commit()?;
        Ok(notices)
    }

    /// Acknowledges "back from snooze" notices the app has posted, or
    /// decided not to (#1350): they are deleted. Unknown ids are ignored.
    /// Returns how many were deleted.
    pub fn ack_snooze_notices(&self, ids: &[i64]) -> Result<usize, StoreError> {
        let tx = self.write_tx()?;
        let mut acked = 0;
        for id in ids {
            acked += tx.execute("DELETE FROM snooze_notices WHERE id = ?1", params![id])?;
        }
        tx.commit()?;
        Ok(acked)
    }

    /// Unsnoozes: the message goes back now, without being marked unread.
    /// On an account with no snooze replay (JMAP, local-only) a snooze that
    /// reached Snoozed is finished here: its row there gets a queued move
    /// back and the snooze is dropped (#1918). Returns false if it wasn't
    /// snoozed.
    pub fn request_unsnooze(
        &self,
        account: AccountId,
        message_id_header: &str,
        now: i64,
    ) -> Result<bool, StoreError> {
        let tx = self.write_tx()?;
        let existing: Option<(i64, String, Option<i64>, i64)> = tx
            .query_row(
                "SELECT id, state, local_message_id, step FROM snoozes \
                 WHERE account_id = ?1 AND message_id_header = ?2",
                params![account.0, message_id_header],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((id, state, local, step)) = existing else {
            return Ok(false);
        };
        if (state != "to_snooze" || local.is_none()) && !has_replay(&tx, account)? {
            // No sync will move it back (JMAP, local-only, #1918): the move
            // is queued now, with no "mark unread", and the snooze dropped
            // first (a queued move of a waking message is refused). That
            // includes a `to_snooze` row snoozed from Snoozed (no hidden
            // local row), which on such an account stays `to_snooze` until
            // its wake.
            let dest = wake_destination(&tx, SnoozeId(id))?;
            tx.execute("DELETE FROM snoozes WHERE id = ?1", params![id])?;
            move_back_on_device(&tx, account, message_id_header, dest, false, now)?;
        } else if state == "to_snooze" && step > 0 {
            // The server move has started (#423): dropping the row now would
            // leave a copy in the Snoozed folder. Let it finish (or roll
            // back), then wake it at once, without marking it unread, and
            // without waiting out the back-off.
            tx.execute(
                "UPDATE snoozes SET wake_at = ?3, mark_unread = 0, attempts = 0, \
                 next_attempt_at = 0 WHERE account_id = ?1 AND message_id_header = ?2",
                params![account.0, message_id_header, now],
            )?;
            // A rollback (step 4) ends with the message where it was: show
            // it now rather than when the server finally allows it.
            if step == 4 {
                if let Some(m) = local {
                    tx.execute("UPDATE messages SET hidden = 0 WHERE id = ?1", params![m])?;
                }
            }
        } else if state == "to_snooze" {
            // Not on the server yet: just show it again.
            if let Some(m) = local {
                tx.execute("UPDATE messages SET hidden = 0 WHERE id = ?1", params![m])?;
            }
            tx.execute(
                "DELETE FROM snoozes WHERE account_id = ?1 AND message_id_header = ?2",
                params![account.0, message_id_header],
            )?;
        } else {
            // A wake already under way keeps its step, so it resumes rather
            // than copying again (#423).
            tx.execute(
                "UPDATE snoozes SET mark_unread = 0, wake_at = ?3, attempts = 0, \
                 next_attempt_at = 0, \
                 step = CASE WHEN state = 'to_wake' THEN step ELSE 0 END, \
                 target_uidnext = CASE WHEN state = 'to_wake' THEN target_uidnext ELSE NULL END, \
                 rollback_since = CASE WHEN state = 'to_wake' THEN rollback_since ELSE NULL END, \
                 state = 'to_wake' \
                 WHERE account_id = ?1 AND message_id_header = ?2",
                params![account.0, message_id_header, now],
            )?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// The server move to the Snoozed folder is done: the hidden local row
    /// is deleted (the next sync of the Snoozed folder brings it back).
    pub fn finish_snooze(&self, id: SnoozeId, on_server: bool) -> Result<(), StoreError> {
        let tx = self.write_tx()?;
        tx.execute(
            "DELETE FROM messages WHERE hidden = 1 AND id = \
             (SELECT local_message_id FROM snoozes WHERE id = ?1)",
            params![id.0],
        )?;
        tx.execute(
            "UPDATE snoozes SET state = 'snoozed', on_server = ?2, local_message_id = NULL, \
             attempts = 0, next_attempt_at = 0, step = 0, target_uidnext = NULL, \
             rollback_since = NULL WHERE id = ?1 AND state = 'to_snooze'",
            params![id.0, on_server],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Drops a snooze. With `unhide`, its hidden local row is shown again
    /// (the server refused the move for good).
    pub fn delete_snooze(&self, id: SnoozeId, unhide: bool) -> Result<(), StoreError> {
        let tx = self.write_tx()?;
        if unhide {
            tx.execute(
                "UPDATE messages SET hidden = 0 WHERE id = \
                 (SELECT local_message_id FROM snoozes WHERE id = ?1)",
                params![id.0],
            )?;
        }
        tx.execute("DELETE FROM snoozes WHERE id = ?1", params![id.0])?;
        tx.commit()?;
        Ok(())
    }

    /// Records step 1 (the target's UIDNEXT, just before the COPY or MOVE
    /// is sent), but only while the row is still in `state` and hasn't
    /// gone past step 1. Returns false if it has changed meanwhile, for
    /// example a wake at step 0 the user replaced by snoozing again
    /// (#431): then nothing may be sent (review of #455).
    pub fn start_snooze_move(
        &self,
        id: SnoozeId,
        state: SnoozeState,
        target_uidnext: u32,
    ) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE snoozes SET step = 1, target_uidnext = ?3 \
             WHERE id = ?1 AND state = ?2 AND step <= 1",
            params![id.0, state.as_str(), target_uidnext],
        )?;
        Ok(n > 0)
    }

    /// Records how far a move without MOVE got (#423). `target_uidnext` is
    /// kept unless a new value is given.
    pub fn set_snooze_step(
        &self,
        id: SnoozeId,
        step: u8,
        target_uidnext: Option<u32>,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE snoozes SET step = ?2, target_uidnext = COALESCE(?3, target_uidnext) \
             WHERE id = ?1",
            params![id.0, step, target_uidnext],
        )?;
        Ok(())
    }

    /// The server refused after the COPY: step 4, the copy is to be
    /// removed. `rollback_since` keeps the time of the first refusal.
    pub fn start_snooze_rollback(&self, id: SnoozeId, now: i64) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE snoozes SET step = 4, rollback_since = COALESCE(rollback_since, ?2) \
             WHERE id = ?1",
            params![id.0, now],
        )?;
        Ok(())
    }

    /// Back to step 0 with nothing recorded, after a refused wake (or its
    /// rollback) is to be tried again (#436). `rollback_since` keeps the
    /// start of the run of refusals, `now` if it's the first, so the
    /// give-up rule can end it.
    pub fn reset_snooze_step(&self, id: SnoozeId, now: i64) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE snoozes SET step = 0, target_uidnext = NULL, \
             rollback_since = COALESCE(rollback_since, ?2) WHERE id = ?1",
            params![id.0, now],
        )?;
        Ok(())
    }

    /// Runs `sql` (an `UPDATE` or `DELETE` on `snoozes` ending in
    /// `WHERE {SEEN}`) with the guard's parameters first and `extra` after
    /// them (?8 on), in `tx`. Returns whether the row matched.
    fn guarded(
        tx: &rusqlite::Transaction<'_>,
        sql: &str,
        seen: &SnoozeSeen,
        extra: &[rusqlite::types::Value],
    ) -> Result<bool, StoreError> {
        let mut values = seen_params(seen);
        values.extend_from_slice(extra);
        let n = tx.execute(sql, rusqlite::params_from_iter(values))?;
        Ok(n > 0)
    }

    /// [`Store::finish_snooze`], only if the row is still `seen` (#459).
    /// Returns whether it was finished.
    pub fn finish_snooze_if(&self, seen: &SnoozeSeen, on_server: bool) -> Result<bool, StoreError> {
        let tx = self.write_tx()?;
        let local: Option<Option<i64>> = tx
            .query_row(
                &format!(
                    "SELECT local_message_id FROM snoozes WHERE {SEEN} AND state = 'to_snooze'"
                ),
                rusqlite::params_from_iter(seen_params(seen)),
                |r| r.get(0),
            )
            .optional()?;
        let Some(local) = local else {
            return Ok(false);
        };
        if let Some(m) = local {
            tx.execute(
                "DELETE FROM messages WHERE hidden = 1 AND id = ?1",
                params![m],
            )?;
        }
        let done = Self::guarded(
            &tx,
            &format!(
                "UPDATE snoozes SET state = 'snoozed', on_server = ?8, local_message_id = NULL, \
                 attempts = 0, next_attempt_at = 0, step = 0, target_uidnext = NULL, \
                 rollback_since = NULL, copy_uid = NULL WHERE {SEEN}"
            ),
            seen,
            &[rusqlite::types::Value::Integer(i64::from(on_server))],
        )?;
        tx.commit()?;
        Ok(done)
    }

    /// [`Store::delete_snooze`], only if the row is still `seen` (#459),
    /// with `message` (a wake's row in the Snoozed folder) deleted in the
    /// same transaction. Returns whether it was deleted; if not, nothing
    /// changed.
    pub fn delete_snooze_if(
        &self,
        seen: &SnoozeSeen,
        unhide: bool,
        message: Option<MessageId>,
    ) -> Result<bool, StoreError> {
        let tx = self.write_tx()?;
        let local: Option<Option<i64>> = tx
            .query_row(
                &format!("SELECT local_message_id FROM snoozes WHERE {SEEN}"),
                rusqlite::params_from_iter(seen_params(seen)),
                |r| r.get(0),
            )
            .optional()?;
        let Some(local) = local else {
            return Ok(false);
        };
        if unhide {
            if let Some(m) = local {
                tx.execute("UPDATE messages SET hidden = 0 WHERE id = ?1", params![m])?;
            }
        }
        if let Some(m) = message {
            tx.execute("DELETE FROM messages WHERE id = ?1", params![m.0])?;
        }
        let done = Self::guarded(&tx, &format!("DELETE FROM snoozes WHERE {SEEN}"), seen, &[])?;
        tx.commit()?;
        Ok(done)
    }

    /// [`Store::delete_snooze_if`] for a wake that found its message gone
    /// from the server, moved or deleted out of Snoozed elsewhere (#1417
    /// review): the "back from snooze" notices for it that the app hasn't
    /// acknowledged go too, in the same transaction, so none is delivered
    /// again for a message that isn't back.
    pub fn delete_gone_snooze_if(
        &self,
        seen: &SnoozeSeen,
        message: Option<MessageId>,
    ) -> Result<bool, StoreError> {
        let tx = self.write_tx()?;
        let gone: Option<(i64, String)> = tx
            .query_row(
                &format!("SELECT account_id, message_id_header FROM snoozes WHERE {SEEN}"),
                rusqlite::params_from_iter(seen_params(seen)),
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((account, header)) = gone else {
            return Ok(false);
        };
        // The guarded delete first: if it applies nothing, nothing else
        // goes either (the transaction rolls back when dropped).
        if !Self::guarded(&tx, &format!("DELETE FROM snoozes WHERE {SEEN}"), seen, &[])? {
            return Ok(false);
        }
        if let Some(m) = message {
            tx.execute("DELETE FROM messages WHERE id = ?1", params![m.0])?;
        }
        tx.execute(
            "DELETE FROM snooze_notices WHERE account_id = ?1 AND message_id_header = ?2",
            params![account, header],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Whether `account` has a visible copy of the message `header` names
    /// in a folder other than its Snoozed folder, Trash, Junk or All Mail
    /// (#1417 review): a wake that finds Snoozed empty takes that as the
    /// message being back, wherever another install woke it to.
    pub fn has_copy_outside_snoozed(
        &self,
        account: AccountId,
        header: &str,
    ) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            concat!(
                "SELECT EXISTS (SELECT 1 FROM messages m JOIN folders f ON f.id = m.folder_id \
                 WHERE f.account_id = ?1 AND m.message_id_header = ?2 AND m.hidden = 0 \
                 AND m.deleted = 0 AND (f.role IS NULL OR f.role NOT IN ('trash', 'junk', 'all')) \
                 AND NOT COALESCE(",
                snoozed_folder_sql!(),
                ", 0))"
            ),
            params![account.0, header],
            |r| r.get(0),
        )?)
    }

    /// Records step 1 (the target's UIDNEXT, just before the COPY or MOVE
    /// is sent), only if the row is still `seen` and at step 0 or 1.
    /// Returns false if the user changed it meanwhile: then nothing may be
    /// sent (#431, #459).
    ///
    /// A wake also waits while a move or delete of the same message is
    /// queued: the user's action, accepted at step 0, goes first (#459
    /// review). Once it has run, the wake finds the message gone.
    pub fn start_snooze_move_if(
        &self,
        seen: &SnoozeSeen,
        target_uidnext: u32,
    ) -> Result<bool, StoreError> {
        if seen.step > 1 {
            return Ok(false);
        }
        let tx = self.write_tx()?;
        let done = Self::guarded(
            &tx,
            &format!(
                "UPDATE snoozes SET step = 1, target_uidnext = ?8, copy_uid = NULL WHERE {SEEN} \
                 AND (state <> 'to_wake' OR NOT EXISTS ({QUEUED_MOVE}))"
            ),
            seen,
            &[rusqlite::types::Value::Integer(i64::from(target_uidnext))],
        )?;
        tx.commit()?;
        Ok(done)
    }

    /// Records how far a move got (#423), and the copy's UID when the server
    /// sent COPYUID (#450), only if the row is still `seen` (#459).
    /// `target_uidnext` and `copy_uid` are kept unless new values are given.
    pub fn set_snooze_step_if(
        &self,
        seen: &SnoozeSeen,
        step: u8,
        target_uidnext: Option<u32>,
        copy_uid: Option<u32>,
    ) -> Result<bool, StoreError> {
        use rusqlite::types::Value;
        let opt = |v: Option<u32>| v.map_or(Value::Null, |v| Value::Integer(i64::from(v)));
        let tx = self.write_tx()?;
        let done = Self::guarded(
            &tx,
            &format!(
                "UPDATE snoozes SET step = ?8, target_uidnext = COALESCE(?9, target_uidnext), \
                 copy_uid = COALESCE(?10, copy_uid) WHERE {SEEN}"
            ),
            seen,
            &[
                Value::Integer(i64::from(step)),
                opt(target_uidnext),
                opt(copy_uid),
            ],
        )?;
        tx.commit()?;
        Ok(done)
    }

    /// The copy's UID from COPYUID (RFC 4315 §3) on its own, when the step
    /// write after a committed MOVE or COPY lost (#544): only while the row
    /// is still at step 1 for the same target UIDNEXT and has no copy UID
    /// yet, so the next pass finds the copy by its UID rather than by the
    /// UIDNEXT floor (#450). Returns whether it was recorded.
    pub fn record_snooze_copy_uid_if(
        &self,
        id: SnoozeId,
        target_uidnext: Option<u32>,
        copy_uid: u32,
    ) -> Result<bool, StoreError> {
        // Through write_tx, like the other guarded writes: it waits out a
        // busy database and gives way to the user's urgent writes.
        let tx = self.write_tx()?;
        let n = tx.execute(
            "UPDATE snoozes SET copy_uid = ?3 WHERE id = ?1 AND step = 1 \
             AND target_uidnext IS ?2 AND copy_uid IS NULL",
            params![id.0, target_uidnext, copy_uid],
        )?;
        tx.commit()?;
        Ok(n > 0)
    }

    /// [`Store::start_snooze_rollback`], only if the row is still `seen`.
    pub fn start_snooze_rollback_if(
        &self,
        seen: &SnoozeSeen,
        now: i64,
    ) -> Result<bool, StoreError> {
        let tx = self.write_tx()?;
        let done = Self::guarded(
            &tx,
            &format!(
                "UPDATE snoozes SET step = 4, rollback_since = COALESCE(rollback_since, ?8) \
                 WHERE {SEEN}"
            ),
            seen,
            &[rusqlite::types::Value::Integer(now)],
        )?;
        tx.commit()?;
        Ok(done)
    }

    /// Records a transient refusal (or a search with no answer) without
    /// touching the step, so the give-up rule can end a run of them (#1932).
    /// The first of a run (no `rollback_since`) starts it: `rollback_since`
    /// is `now` and `attempts` starts again from 0, so failures before the
    /// run (dropped connections) don't count toward the give-up. Later ones
    /// keep both. Only if the row is still `seen`.
    pub fn note_snooze_refusal_if(&self, seen: &SnoozeSeen, now: i64) -> Result<bool, StoreError> {
        let tx = self.write_tx()?;
        let done = Self::guarded(
            &tx,
            &format!(
                "UPDATE snoozes SET \
                 attempts = CASE WHEN rollback_since IS NULL THEN 0 ELSE attempts END, \
                 rollback_since = COALESCE(rollback_since, ?8) WHERE {SEEN}"
            ),
            seen,
            &[rusqlite::types::Value::Integer(now)],
        )?;
        tx.commit()?;
        Ok(done)
    }

    /// Ends a run of refusals of a row not being rolled back (#1932): a
    /// dropped connection came between, so the next refusal starts a new run
    /// and the give-up counts only refusals in a row. A rollback (step 4)
    /// keeps its run.
    pub fn end_snooze_refusal_run(&self, id: SnoozeId) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE snoozes SET rollback_since = NULL \
             WHERE id = ?1 AND state IN ('to_snooze', 'to_wake') AND step < 4",
            params![id.0],
        )?;
        Ok(())
    }

    /// Step 1 back to step 0, after the server refused the COPY or MOVE
    /// itself (#1932): one answered NO changed nothing (RFC 9051 §6.4.7,
    /// §6.4.8), so no copy exists and the move can start afresh. Leaves
    /// `rollback_since` and `attempts` alone. Only if the row is still
    /// `seen` and at step 1.
    pub fn cancel_snooze_move_if(&self, seen: &SnoozeSeen) -> Result<bool, StoreError> {
        let tx = self.write_tx()?;
        let done = Self::guarded(
            &tx,
            &format!(
                "UPDATE snoozes SET step = 0, target_uidnext = NULL, copy_uid = NULL \
                 WHERE {SEEN} AND step = 1"
            ),
            seen,
            &[],
        )?;
        tx.commit()?;
        Ok(done)
    }

    /// [`Store::reset_snooze_step`], only if the row is still `seen`.
    pub fn reset_snooze_step_if(&self, seen: &SnoozeSeen, now: i64) -> Result<bool, StoreError> {
        let tx = self.write_tx()?;
        let done = Self::guarded(
            &tx,
            &format!(
                "UPDATE snoozes SET step = 0, target_uidnext = NULL, copy_uid = NULL, \
                 rollback_since = COALESCE(rollback_since, ?8) WHERE {SEEN}"
            ),
            seen,
            &[rusqlite::types::Value::Integer(now)],
        )?;
        tx.commit()?;
        Ok(done)
    }

    /// The snooze with this id, as stored now.
    pub fn get_snooze_by_id(&self, id: SnoozeId) -> Result<Option<Snooze>, StoreError> {
        let sql = format!("SELECT {COLS} FROM snoozes WHERE id = ?1");
        self.conn
            .query_row(&sql, params![id.0], |r| Ok(from_row(r)))
            .optional()?
            .transpose()
    }

    /// Tries a snooze again at `next_attempt_at`.
    pub fn defer_snooze(&self, id: SnoozeId, next_attempt_at: i64) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE snoozes SET attempts = attempts + 1, next_attempt_at = ?2 WHERE id = ?1",
            params![id.0, next_attempt_at],
        )?;
        Ok(())
    }

    /// Hides or shows a message row (used while it is being woken).
    pub fn set_message_hidden(&self, id: MessageId, hidden: bool) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE messages SET hidden = ?2 WHERE id = ?1",
            params![id.0, hidden],
        )?;
        Ok(())
    }

    /// Deletes a message row (it moved away on the server).
    pub fn delete_message_row(&self, id: MessageId) -> Result<(), StoreError> {
        self.conn
            .execute("DELETE FROM messages WHERE id = ?1", params![id.0])?;
        Ok(())
    }

    /// Messages in `folder` with a keyword starting with `prefix`, and the
    /// matching keywords.
    pub fn messages_with_keyword_prefix(
        &self,
        folder: FolderId,
        prefix: &str,
    ) -> Result<Vec<KeywordedMessage>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT m.id, m.message_id_header, j.value FROM messages m, \
             json_each(CASE WHEN json_valid(m.keywords_json) \
               AND json_type(m.keywords_json) = 'array' THEN m.keywords_json ELSE '[]' END) j \
             WHERE m.folder_id = ?1 AND m.deleted = 0 \
             AND substr(j.value, 1, length(?2)) = ?2 ORDER BY m.id",
        )?;
        let rows = stmt.query_map(params![folder.0, prefix], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out: Vec<KeywordedMessage> = Vec::new();
        for row in rows {
            let (id, mid, keyword) = row?;
            match out.last_mut() {
                Some(last) if last.id.0 == id => last.keywords.push(keyword),
                _ => out.push(KeywordedMessage {
                    id: MessageId(id),
                    message_id_header: mid,
                    keywords: vec![keyword],
                }),
            }
        }
        Ok(out)
    }

    /// The local row of the message with this `Message-ID` in `folder`. A
    /// live row comes before one flagged `\Deleted` (the original a move
    /// leaves on a server without MOVE or UIDPLUS), so hiding or showing the
    /// result acts on what the user sees (#519 review).
    pub fn find_message_by_header(
        &self,
        folder: FolderId,
        message_id_header: &str,
    ) -> Result<Option<MessageId>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT id FROM messages WHERE folder_id = ?1 AND message_id_header = ?2 \
                 ORDER BY deleted, id LIMIT 1",
                params![folder.0, message_id_header],
                |r| r.get(0),
            )
            .optional()?
            .map(MessageId))
    }
}

/// The states, for callers that filter.
impl Snooze {
    /// Whether the wake time is known to this device only.
    pub fn device_only(&self) -> bool {
        self.state == SnoozeState::Snoozed && !self.on_server
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_names_round_trip() {
        for s in [
            SnoozeState::ToSnooze,
            SnoozeState::Snoozed,
            SnoozeState::ToWake,
        ] {
            assert_eq!(SnoozeState::parse(s.as_str()).expect("parses"), s);
        }
        assert!(SnoozeState::parse("other").is_err());
    }
}
