//! The outbox (M2-06): messages waiting for the server to accept them.
//!
//! State changes are single guarded statements (`WHERE state = ...`), so
//! two senders racing (the app and a background job) can't both claim one
//! message.

use super::narrow;
use crate::{AccountId, DraftFields, DraftId, FolderId, ServerCopy, Store, StoreError};
use rusqlite::{params, OptionalExtension, Row};

/// Row id of an outbox message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OutboxId(pub i64);

/// Where an outbox message is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboxState {
    /// Waiting to be sent.
    Queued,
    /// Being sent now (or the app stopped while sending).
    Sending,
    /// Accepted by the server.
    Sent,
    /// Refused for good, or retried for too long. Can be retried by hand.
    Failed,
}

impl OutboxState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Sending => "sending",
            Self::Sent => "sent",
            Self::Failed => "failed",
        }
    }

    fn parse(text: &str) -> Result<Self, StoreError> {
        Ok(match text {
            "queued" => Self::Queued,
            "sending" => Self::Sending,
            "sent" => Self::Sent,
            "failed" => Self::Failed,
            _ => return Err(StoreError::Corrupt { column: "state" }),
        })
    }
}

/// A sent message's copy in the Sent folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SentCopy {
    /// Not sent yet.
    None,
    /// To upload.
    Pending,
    /// In the Sent folder.
    Saved,
    /// Not kept: the server saves it, the account says never, or the
    /// account has nowhere to keep it (a JMAP account without a Sent
    /// mailbox).
    Skipped,
    /// The upload was refused; the message was sent but isn't in Sent.
    Failed,
}

impl SentCopy {
    fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Pending => "pending",
            Self::Saved => "saved",
            Self::Skipped => "skipped",
            Self::Failed => "failed",
        }
    }

    fn parse(text: &str) -> Result<Self, StoreError> {
        Ok(match text {
            "none" => Self::None,
            "pending" => Self::Pending,
            "saved" => Self::Saved,
            "skipped" => Self::Skipped,
            "failed" => Self::Failed,
            _ => {
                return Err(StoreError::Corrupt {
                    column: "sent_copy",
                })
            }
        })
    }
}

/// Who sends a scheduled message (M4-07).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleMode {
    /// Not scheduled.
    None,
    /// Scheduled; who sends it isn't known yet.
    Pending,
    /// Held by the server (RFC 4865); goes out on time with the phone off.
    Server,
    /// This device sends it at the time.
    Device,
}

impl ScheduleMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Pending => "pending",
            Self::Server => "server",
            Self::Device => "device",
        }
    }

    fn parse(text: &str) -> Result<Self, StoreError> {
        Ok(match text {
            "none" => Self::None,
            "pending" => Self::Pending,
            "server" => Self::Server,
            "device" => Self::Device,
            _ => {
                return Err(StoreError::Corrupt {
                    column: "schedule_mode",
                })
            }
        })
    }
}

/// Whether to save sent messages to the Sent folder, per account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SaveSentCopy {
    /// Yes, unless the server does it itself.
    #[default]
    Auto,
    Always,
    Never,
}

impl SaveSentCopy {
    fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Always => "always",
            Self::Never => "never",
        }
    }

    fn parse(text: &str) -> Result<Self, StoreError> {
        Ok(match text {
            "auto" => Self::Auto,
            "always" => Self::Always,
            "never" => Self::Never,
            _ => {
                return Err(StoreError::Corrupt {
                    column: "save_sent_copy",
                })
            }
        })
    }
}

/// Whether to offer a read receipt when a message asks for one (#264,
/// RFC 8098 §2.1), per account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReadReceiptPolicy {
    /// Ask each time, on opening the message.
    #[default]
    Ask,
    /// Never send one, and never ask.
    Never,
}

impl ReadReceiptPolicy {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Never => "never",
        }
    }

    fn parse(text: &str) -> Result<Self, StoreError> {
        Ok(match text {
            "ask" => Self::Ask,
            "never" => Self::Never,
            _ => {
                return Err(StoreError::Corrupt {
                    column: "read_receipts",
                })
            }
        })
    }
}

/// A message to put in the outbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewOutboxMessage {
    pub account_id: AccountId,
    pub raw: Vec<u8>,
    pub envelope_from: String,
    pub envelope_to: Vec<String>,
    pub message_id_header: String,
    /// What the user typed, for editing it again.
    pub fields: DraftFields,
    /// Held back until this time (Unix seconds); 0 for at once.
    pub not_before: i64,
    /// A scheduled message (M4-07), rather than one held for undo send.
    pub scheduled: bool,
    /// The Message-ID of the draft it was sent from, if any (#1042).
    pub draft_message_id: Option<String>,
    /// That draft's uploaded copy, if it had one (#1042).
    pub draft_server_copy: Option<ServerCopy>,
}

/// A message in the outbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxMessage {
    pub id: OutboxId,
    pub account_id: AccountId,
    pub raw: Vec<u8>,
    pub envelope_from: String,
    pub envelope_to: Vec<String>,
    pub message_id_header: String,
    pub fields: DraftFields,
    pub state: OutboxState,
    pub attempts: u32,
    pub next_attempt_at: i64,
    pub not_before: i64,
    pub last_error: Option<String>,
    pub rejected: Vec<String>,
    pub created_at: i64,
    /// When its give-up day starts (#2804): when it was last due, which is
    /// its queueing or scheduled time, a move to a new time, a Retry, or
    /// the last time it was held back for a sign-in. Never before `created_at`.
    pub give_up_from: i64,
    pub sent_at: Option<i64>,
    /// Its copy in the Sent folder, once sent.
    pub sent_copy: SentCopy,
    pub copy_attempts: u32,
    /// Who sends it, for a scheduled message.
    pub schedule_mode: ScheduleMode,
    /// The Message-ID of the draft it was sent from, if any: Undo restores
    /// that draft (#1042).
    pub draft_message_id: Option<String>,
    /// That draft's uploaded copy, if it had one: Undo gives it back (#1042).
    pub draft_server_copy: Option<ServerCopy>,
    /// `raw` is OpenPGP-encrypted (#527), and the row holds no plaintext:
    /// [`DraftFields::body`] is empty and [`DraftFields::rich_json`] is
    /// `None`. Edit and Undo decrypt `raw` to get the text back.
    pub encrypted: bool,
    /// A read receipt the user sent (#264, RFC 8098 §3): no Undo, no Edit,
    /// no copy in Sent.
    pub receipt: bool,
}

/// A Bcc recipient's copy of an encrypted outbox message (#527): encrypted
/// to that recipient and the sender only.
#[derive(Clone, PartialEq, Eq)]
pub struct OutboxBccCopy {
    /// Its place among the message's copies, from 0.
    pub position: u32,
    /// The one address it goes to.
    pub address: String,
    pub raw: Vec<u8>,
    /// The server accepted it.
    pub sent: bool,
    /// The server refused its address for good (#1537 review): done with,
    /// but nobody got it.
    pub refused: bool,
}

impl std::fmt::Debug for OutboxBccCopy {
    // No address in logs (AGENTS.md §4.4).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutboxBccCopy")
            .field("position", &self.position)
            .field("raw", &self.raw.len())
            .field("sent", &self.sent)
            .field("refused", &self.refused)
            .finish_non_exhaustive()
    }
}

fn lines(entries: &[String]) -> String {
    entries
        .iter()
        .map(|e| e.replace(['\r', '\n'], " "))
        .filter(|e| !e.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn split(text: &str) -> Vec<String> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_owned)
        .collect()
}

/// The first wait before asking the server again about undecided scheduled
/// messages (#1973).
const RECHECK_FIRST_SECS: i64 = 5 * 60;
/// The longest wait before asking again (#1973): core's `status` caps a
/// stored time with it too, for a clock set back.
pub const SCHEDULE_RECHECK_MAX_SECS: i64 = 60 * 60;
/// Where the count of undecided tries stops growing: far past the cap, and
/// never near overflowing.
const RECHECK_FAILURES_MAX: i64 = 1_000;

/// The wait after the `failures`th undecided try in a row: 5 min, 10, 20,
/// 40, then an hour. Capped before the shift, so it can't overflow.
pub fn schedule_recheck_gap(failures: i64) -> i64 {
    let doublings = u32::try_from(failures.saturating_sub(1).clamp(0, 8)).unwrap_or(8);
    RECHECK_FIRST_SECS
        .checked_shl(doublings)
        .map_or(SCHEDULE_RECHECK_MAX_SECS, |gap| {
            gap.min(SCHEDULE_RECHECK_MAX_SECS)
        })
}

const COLS: &str = "id, account_id, raw, envelope_from, envelope_to, message_id_header, \
    to_list, cc_list, bcc_list, subject, body, in_reply_to, references_list, state, attempts, \
    next_attempt_at, not_before, last_error, rejected, created_at, sent_at, sent_copy, \
    copy_attempts, schedule_mode, priority, rich_json, draft_message_id, draft_server_folder_id, \
    draft_server_uid, encrypted, pgp_sign, pgp_encrypt, identity_id, identity_email, \
    request_read_receipt, receipt, security_scheme, security_chosen, give_up_from, \
    keep_photo_details";

/// Every column of `outbox`, which `outbox_deleted` holds too (#1364): a
/// deleted message moves there and back with nothing lost. A column added
/// to `outbox` is added here and to `outbox_deleted` in the same migration.
const MOVED_COLS: &str = "id, account_id, raw, envelope_from, envelope_to, message_id_header, \
    to_list, cc_list, bcc_list, subject, body, in_reply_to, references_list, state, attempts, \
    next_attempt_at, not_before, last_error, rejected, created_at, sent_at, sent_copy, \
    copy_attempts, copy_next_attempt_at, schedule_mode, priority, rich_json, draft_message_id, \
    draft_server_folder_id, draft_server_uid, encrypted, pgp_sign, pgp_encrypt, identity_id, \
    identity_email, request_read_receipt, receipt, security_scheme, security_chosen, give_up_from, \
    keep_photo_details";

fn from_row(r: &Row<'_>) -> Result<OutboxMessage, StoreError> {
    let references: String = r.get(12)?;
    Ok(OutboxMessage {
        id: OutboxId(r.get(0)?),
        account_id: AccountId(r.get(1)?),
        raw: r.get(2)?,
        envelope_from: r.get(3)?,
        envelope_to: split(&r.get::<_, String>(4)?),
        message_id_header: r.get(5)?,
        fields: DraftFields {
            to: split(&r.get::<_, String>(6)?),
            cc: split(&r.get::<_, String>(7)?),
            bcc: split(&r.get::<_, String>(8)?),
            subject: r.get(9)?,
            body: r.get(10)?,
            in_reply_to: r.get(11)?,
            references: references.split_whitespace().map(str::to_owned).collect(),
            priority: crate::Priority::parse(&r.get::<_, String>(24)?),
            request_read_receipt: r.get(34)?,
            keep_photo_details: r.get(39)?,
            rich_json: r.get(25)?,
            // A forward's attachments are already in `raw`.
            forward_of: None,
            forward_excluded: Vec::new(),
            // Inside `raw`, the built message.
            attachments: Vec::new(),
            security: crate::DraftSecurity {
                chosen: r.get(37)?,
                sign: r.get(30)?,
                encrypt: r.get(31)?,
                scheme: crate::SecurityScheme::from_column(r.get(36)?)?,
            },
            identity_id: r.get(32)?,
            identity_email: r.get(33)?,
        },
        state: OutboxState::parse(&r.get::<_, String>(13)?)?,
        attempts: narrow(r.get(14)?, "attempts")?,
        next_attempt_at: r.get(15)?,
        not_before: r.get(16)?,
        last_error: r.get(17)?,
        rejected: split(&r.get::<_, String>(18)?),
        created_at: r.get(19)?,
        give_up_from: r.get(38)?,
        sent_at: r.get(20)?,
        sent_copy: SentCopy::parse(&r.get::<_, String>(21)?)?,
        copy_attempts: narrow(r.get(22)?, "copy_attempts")?,
        schedule_mode: ScheduleMode::parse(&r.get::<_, String>(23)?)?,
        draft_message_id: r.get(26)?,
        draft_server_copy: match (r.get::<_, Option<i64>>(27)?, r.get::<_, Option<i64>>(28)?) {
            (Some(folder), Some(uid)) => Some(ServerCopy {
                folder: FolderId(folder),
                uid: narrow(uid, "draft_server_uid")?,
            }),
            _ => None,
        },
        encrypted: r.get(29)?,
        receipt: r.get(35)?,
    })
}

/// Failed tries after which a deferred Sent copy no longer wakes the app
/// at its retry time (#1974 review); syncs still retry it. The copy's
/// back-off doubles from 5 s up to 10 minutes, so 20 tries cover about two
/// hours of a server that can't be reached; syncs and snooze replays that
/// fail count too.
pub const COPY_WAKE_ATTEMPTS: u32 = 20;

impl Store {
    /// Puts a message in the outbox, queued and due at `now` (or at its
    /// `not_before`, if later).
    pub fn insert_outbox(&self, m: &NewOutboxMessage, now: i64) -> Result<OutboxId, StoreError> {
        insert_row(&self.conn, m, false, false, now)
    }

    /// [`Store::insert_outbox`] for an encrypted message (#527), with its
    /// Bcc copies, in one transaction. `m.fields` must hold no plaintext
    /// (no body, no rich text): the row is marked `encrypted`.
    pub fn insert_outbox_encrypted(
        &self,
        m: &NewOutboxMessage,
        bcc: &[(String, Vec<u8>)],
        now: i64,
    ) -> Result<OutboxId, StoreError> {
        let tx = self.write_tx()?;
        let id = insert_row(&tx, m, true, false, now)?;
        for (position, (address, raw)) in (0_i64..).zip(bcc) {
            tx.execute(
                "INSERT INTO outbox_bcc_copies (outbox_id, account_id, position, address, raw)                  VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id.0, m.account_id.0, position, address, raw],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// Outbox message `id`'s Bcc copies (#527), in order.
    pub fn outbox_bcc_copies(&self, id: OutboxId) -> Result<Vec<OutboxBccCopy>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT position, address, raw, sent, refused FROM outbox_bcc_copies              WHERE outbox_id = ?1 ORDER BY position",
        )?;
        let mut rows = stmt.query(params![id.0])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(OutboxBccCopy {
                position: narrow(r.get(0)?, "position")?,
                address: r.get(1)?,
                raw: r.get(2)?,
                sent: r.get(3)?,
                refused: r.get(4)?,
            });
        }
        Ok(out)
    }

    /// Marks Bcc copies of outbox message `id` as accepted by the server
    /// (#527), so no retry sends them again.
    pub fn outbox_bcc_sent(&self, id: OutboxId, positions: &[u32]) -> Result<(), StoreError> {
        for position in positions {
            self.conn.execute(
                "UPDATE outbox_bcc_copies SET sent = 1 WHERE outbox_id = ?1 AND position = ?2",
                params![id.0, position],
            )?;
        }
        Ok(())
    }

    /// Marks Bcc copies of message `id` refused for good (#1537 review):
    /// not sent again, and not counted as delivered.
    pub fn outbox_bcc_refused(&self, id: OutboxId, positions: &[u32]) -> Result<(), StoreError> {
        for position in positions {
            self.conn.execute(
                "UPDATE outbox_bcc_copies SET refused = 1 WHERE outbox_id = ?1 AND position = ?2",
                params![id.0, position],
            )?;
        }
        Ok(())
    }

    /// Whether message `id` has Bcc copies (#527), without reading them.
    pub fn outbox_has_bcc_copies(&self, id: OutboxId) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM outbox_bcc_copies WHERE outbox_id = ?1)",
            params![id.0],
            |r| r.get(0),
        )?)
    }

    /// Whether any of message `id`'s Bcc copies was delivered (#527),
    /// without reading them.
    pub fn outbox_bcc_any_sent(&self, id: OutboxId) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM outbox_bcc_copies WHERE outbox_id = ?1 AND sent = 1)",
            params![id.0],
            |r| r.get(0),
        )?)
    }
}

pub(crate) fn insert_row(
    conn: &rusqlite::Connection,
    m: &NewOutboxMessage,
    encrypted: bool,
    receipt: bool,
    now: i64,
) -> Result<OutboxId, StoreError> {
    let f = &m.fields;
    conn.execute(
        "INSERT INTO outbox (account_id, raw, envelope_from, envelope_to, message_id_header, \
             to_list, cc_list, bcc_list, subject, body, in_reply_to, references_list, \
             next_attempt_at, not_before, created_at, schedule_mode, priority, rich_json, \
             draft_message_id, draft_server_folder_id, draft_server_uid, encrypted, pgp_sign, \
             pgp_encrypt, identity_id, identity_email, request_read_receipt, receipt, \
             security_scheme, security_chosen, give_up_from, keep_photo_details) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, \
             ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32)",
        params![
            m.account_id.0,
            m.raw,
            m.envelope_from,
            lines(&m.envelope_to),
            m.message_id_header,
            lines(&f.to),
            lines(&f.cc),
            lines(&f.bcc),
            f.subject,
            f.body,
            f.in_reply_to,
            f.references.join(" "),
            now.max(m.not_before),
            m.not_before,
            now,
            if m.scheduled { "pending" } else { "none" },
            f.priority.as_str(),
            f.rich_json,
            m.draft_message_id,
            m.draft_server_copy.map(|c| c.folder.0),
            m.draft_server_copy.map(|c| c.uid),
            encrypted,
            f.security.sign,
            f.security.encrypt,
            f.identity_id,
            f.identity_email,
            f.request_read_receipt,
            receipt,
            f.security.scheme.to_column(),
            f.security.chosen,
            now.max(m.not_before),
            f.keep_photo_details
        ],
    )?;
    Ok(OutboxId(conn.last_insert_rowid()))
}

impl Store {
    pub fn get_outbox(&self, id: OutboxId) -> Result<Option<OutboxMessage>, StoreError> {
        let sql = format!("SELECT {COLS} FROM outbox WHERE id = ?1");
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params![id.0])?;
        rows.next()?.map(from_row).transpose()
    }

    fn outbox_where(
        &self,
        filter: &str,
        args: &[&dyn rusqlite::ToSql],
    ) -> Result<Vec<OutboxMessage>, StoreError> {
        let sql = format!("SELECT {COLS} FROM outbox WHERE {filter} ORDER BY id");
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(args)?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(from_row(r)?);
        }
        Ok(out)
    }

    /// The account's messages that need attention: queued, sending and
    /// failed, sent ones whose copy in Sent failed, and ones the server
    /// holds until a time still to come. Oldest first.
    pub fn list_outbox(&self, account: AccountId) -> Result<Vec<OutboxMessage>, StoreError> {
        self.outbox_where(
            "account_id = ?1 AND (state != 'sent' OR sent_copy = 'failed' \
             OR (schedule_mode = 'server' AND not_before > CAST(strftime('%s', 'now') AS INTEGER)))",
            &[&account.0],
        )
    }

    /// Scheduled, queued messages of the account whose sender isn't decided
    /// yet.
    pub fn undecided_scheduled(
        &self,
        account: AccountId,
    ) -> Result<Vec<OutboxMessage>, StoreError> {
        self.outbox_where(
            "account_id = ?1 AND state = 'queued' AND schedule_mode = 'pending'",
            &[&account.0],
        )
    }

    /// Records who sends a scheduled message.
    pub fn set_schedule_mode(&self, id: OutboxId, mode: ScheduleMode) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE outbox SET schedule_mode = ?2 WHERE id = ?1",
            params![id.0, mode.as_str()],
        )?;
        Ok(())
    }

    /// Claims an undecided scheduled message for a hand-over to the server
    /// (`decide_scheduled`, #1940), only while it is as that pass read it:
    /// queued, undecided, and still due at `not_before`. Returns false if it
    /// was moved, cancelled or claimed meanwhile: don't submit it then.
    pub fn claim_scheduled(&self, id: OutboxId, not_before: i64) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE outbox SET state = 'sending' WHERE id = ?1 AND state = 'queued' \
             AND schedule_mode = 'pending' AND not_before = ?2",
            params![id.0, not_before],
        )?;
        Ok(n > 0)
    }

    /// Records who sends an undecided scheduled message (`decide_scheduled`,
    /// #1940), only while it is as that pass read it (see
    /// [`Self::claim_scheduled`]). Returns false if it was moved, cancelled
    /// or claimed meanwhile: the next pass decides it.
    pub fn decide_schedule_mode(
        &self,
        id: OutboxId,
        not_before: i64,
        mode: ScheduleMode,
    ) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE outbox SET schedule_mode = ?3, last_error = NULL WHERE id = ?1 \
             AND state = 'queued' \
             AND schedule_mode = 'pending' AND not_before = ?2",
            params![id.0, not_before, mode.as_str()],
        )?;
        Ok(n > 0)
    }

    /// A hand-over to the server failed for now (`decide_scheduled`,
    /// #1940): back to queued, still undecided, due at its own time
    /// `not_before`, with the error's code, so the next pass asks once more
    /// and knows it already failed once. Only a message in `sending`; no
    /// attempt is counted (it wasn't a send). Returns whether it was
    /// sending.
    pub fn requeue_hold(
        &self,
        id: OutboxId,
        not_before: i64,
        code: &str,
    ) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE outbox SET state = 'queued', next_attempt_at = ?2, last_error = ?3 \
             WHERE id = ?1 AND state = 'sending'",
            params![id.0, not_before, code],
        )?;
        Ok(n > 0)
    }

    /// The server took a scheduled message to hold until its time
    /// (`decide_scheduled`, #1940), in one write: sent at `now` (the
    /// hand-over), held by the server, and its Sent copy due only at the
    /// message's own `not_before`, when the server sends it, so the Sent
    /// folder never shows it before it has gone. `rejected` lists
    /// recipients the server refused.
    ///
    /// Only from `sending` and undecided, as the hand-over's claim left it
    /// (#1978), or from what a recovery that ran during the hand-over left
    /// (queued again, for the device by [`Self::requeue_for_device`] or
    /// still undecided by [`Self::requeue_interrupted`]) while its time is
    /// still the hand-over's and nothing has tried it since, so the
    /// server's copy isn't followed by the device's (#1999 review). A write
    /// never overwrites a message that moved on otherwise (deleted,
    /// rescheduled, being sent or tried by the device, or recorded
    /// already). False if it wasn't, and nothing is written.
    pub fn outbox_held(
        &self,
        id: OutboxId,
        not_before: i64,
        rejected: &[String],
        now: i64,
    ) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE outbox SET state = 'sent', rejected = ?2, sent_at = ?3, last_error = NULL, \
             schedule_mode = 'server', \
             sent_copy = CASE WHEN receipt = 1 THEN 'skipped' ELSE 'pending' END, \
             copy_next_attempt_at = not_before \
             WHERE id = ?1 AND not_before = ?4 AND ((state = 'sending' AND schedule_mode = 'pending') \
             OR (state = 'queued' AND schedule_mode IN ('pending', 'device') \
             AND attempts = 0))",
            params![id.0, lines(rejected), now, not_before],
        )?;
        Ok(n > 0)
    }

    /// A hand-over to the server that didn't happen, or one a stopped app
    /// cut off (#1940): back to `queued` for its time, for this device to
    /// send, in one write, so a crash can't leave it undecided to be handed
    /// over again. Only from `sending` and undecided. False if it wasn't.
    pub fn requeue_for_device(&self, id: OutboxId, not_before: i64) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE outbox SET state = 'queued', attempts = 0, next_attempt_at = ?2, \
             schedule_mode = 'device', last_error = NULL \
             WHERE id = ?1 AND state = 'sending' AND schedule_mode = 'pending'",
            params![id.0, not_before],
        )?;
        Ok(n > 0)
    }

    /// A try at deciding the account's scheduled messages left them
    /// undecided for a reason that may pass (#1973): secure storage locked,
    /// the `FUTURERELEASE` probe failed, a hand-over failed for now. Counts
    /// the try and sets when to ask again: 5 minutes after `now` the first
    /// time, doubling each time after, at most an hour. Returns that time,
    /// or `None` (and writes nothing) for an account deleted meanwhile.
    pub fn note_schedule_recheck(
        &self,
        account: AccountId,
        now: i64,
    ) -> Result<Option<i64>, StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        let Some(failures) = tx
            .query_row(
                "UPDATE accounts SET schedule_recheck_failures = \
                 MIN(schedule_recheck_failures, ?2) + 1 WHERE id = ?1 \
                 RETURNING schedule_recheck_failures",
                params![account.0, RECHECK_FAILURES_MAX],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
        else {
            return Ok(None);
        };
        let at = now.saturating_add(schedule_recheck_gap(failures));
        tx.execute(
            "UPDATE accounts SET schedule_recheck_at = ?2 WHERE id = ?1",
            params![account.0, at],
        )?;
        tx.commit()?;
        Ok(Some(at))
    }

    /// The account's scheduled messages are decided (#1973): no early look,
    /// and the next undecided try starts the back-off again. Only once none
    /// is left undecided, queued or being handed over (#2004 review): passes
    /// overlap, and one that read its list before another queued a message
    /// again must not end the look that other pass just noted for it. One
    /// write, so nothing can be queued between the check and the clear.
    pub fn clear_schedule_recheck(&self, account: AccountId) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE accounts SET schedule_recheck_at = NULL, schedule_recheck_failures = 0 \
             WHERE id = ?1 AND (schedule_recheck_at IS NOT NULL OR schedule_recheck_failures != 0) \
             AND NOT EXISTS (SELECT 1 FROM outbox WHERE account_id = ?1 \
             AND schedule_mode = 'pending' AND state IN ('queued', 'sending'))",
            params![account.0],
        )?;
        Ok(())
    }

    /// Ends the account's early look whatever is left undecided (#2004
    /// self-review): the server refused outright, so nothing will change by
    /// asking again soon. The messages wait for their time, or a later pass.
    pub fn end_schedule_recheck(&self, account: AccountId) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE accounts SET schedule_recheck_at = NULL, schedule_recheck_failures = 0 \
             WHERE id = ?1 AND (schedule_recheck_at IS NOT NULL OR schedule_recheck_failures != 0)",
            params![account.0],
        )?;
        Ok(())
    }

    /// Starts the account's back-off again without ending its early look
    /// (#2004 review): the server answered (the probe worked), or the
    /// account is signed out, so earlier failures say nothing about the
    /// next try. The next undecided try waits 5 minutes again.
    pub fn reset_schedule_recheck_failures(&self, account: AccountId) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE accounts SET schedule_recheck_failures = 0 \
             WHERE id = ?1 AND schedule_recheck_failures != 0",
            params![account.0],
        )?;
        Ok(())
    }

    /// When to ask the server again about the account's scheduled messages
    /// (#1973), and how many tries in a row left them undecided. `(None, 0)`
    /// for none, or for an account that doesn't exist.
    pub fn schedule_recheck(&self, account: AccountId) -> Result<(Option<i64>, i64), StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT schedule_recheck_at, schedule_recheck_failures FROM accounts WHERE id = ?1",
                params![account.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .unwrap_or((None, 0)))
    }

    /// Moves a queued scheduled message to `send_at` (and lets the server
    /// question be asked again). Returns false if it isn't queued, or the
    /// server already holds it.
    pub fn reschedule_outbox(&self, id: OutboxId, send_at: i64) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE outbox SET not_before = ?2, next_attempt_at = ?2, give_up_from = max(created_at, ?2), \
             schedule_mode = 'pending', last_error = NULL WHERE id = ?1 AND state = 'queued' AND schedule_mode != 'none'",
            params![id.0, send_at],
        )?;
        Ok(n > 0)
    }

    /// Sent messages of the account whose copy is due to be uploaded. A
    /// read receipt never is (#264), even one an older build recorded
    /// `pending` (#2113): the copy queries below skip receipts too.
    pub fn pending_sent_copies(
        &self,
        account: AccountId,
        now: i64,
    ) -> Result<Vec<OutboxMessage>, StoreError> {
        self.outbox_where(
            "account_id = ?1 AND state = 'sent' AND sent_copy = 'pending' AND receipt = 0 AND copy_next_attempt_at <= ?2",
            &[&account.0, &now],
        )
    }

    /// How many sent messages of the account still have a copy to upload.
    pub fn count_pending_sent_copies(&self, account: AccountId) -> Result<u64, StoreError> {
        let n: i64 = self.conn.query_row(
            "SELECT count(*) FROM outbox WHERE account_id = ?1 AND state = 'sent' \
             AND sent_copy = 'pending' AND receipt = 0",
            params![account.0],
            |r| r.get(0),
        )?;
        narrow(n, "count")
    }

    /// When the account's next Sent copy comes due after `now` (#1974): a
    /// server-held message's copy waits for its time, and a deferred one
    /// for its retry, up to [`COPY_WAKE_ATTEMPTS`] failed tries (#1974
    /// review: a copy that can never be saved, as on a server refusing a
    /// Sent folder, would otherwise wake the phone every 10 minutes
    /// forever; after that only syncs retry it, as before). `None` when none
    /// waits for a later time (one due now is the next pass's to save).
    pub fn next_sent_copy_at(
        &self,
        account: AccountId,
        now: i64,
    ) -> Result<Option<i64>, StoreError> {
        Ok(self.conn.query_row(
            "SELECT MIN(copy_next_attempt_at) FROM outbox WHERE account_id = ?1 \
             AND state = 'sent' AND sent_copy = 'pending' AND receipt = 0 AND copy_next_attempt_at > ?2 \
             AND copy_attempts < ?3",
            params![account.0, now, COPY_WAKE_ATTEMPTS],
            |r| r.get(0),
        )?)
    }

    /// When any account's next Sent copy comes due after `now` (#1974),
    /// for the background run to wake then: after its own saves (one that
    /// failed is deferred to its retry) and when it finds none due yet. As
    /// [`Self::next_sent_copy_at`], a copy failed [`COPY_WAKE_ATTEMPTS`]
    /// times wakes nothing.
    pub fn next_sent_copy_wake(&self, now: i64) -> Result<Option<i64>, StoreError> {
        Ok(self.conn.query_row(
            "SELECT MIN(copy_next_attempt_at) FROM outbox WHERE state = 'sent' \
             AND sent_copy = 'pending' AND receipt = 0 AND copy_next_attempt_at > ?1 AND copy_attempts < ?2",
            params![now, COPY_WAKE_ATTEMPTS],
            |r| r.get(0),
        )?)
    }

    /// Accounts with a Sent copy due by `now` (#1974), as
    /// [`Self::pending_sent_copies`] would list, for the background sender
    /// woken to save them.
    pub fn sent_copy_accounts(&self, now: i64) -> Result<Vec<AccountId>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT account_id FROM outbox WHERE state = 'sent' \
             AND sent_copy = 'pending' AND receipt = 0 AND copy_next_attempt_at <= ?1 ORDER BY account_id",
        )?;
        let mut rows = stmt.query(params![now])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(AccountId(r.get(0)?));
        }
        Ok(out)
    }

    /// Records where a sent message's copy stands.
    pub fn set_sent_copy(&self, id: OutboxId, copy: SentCopy) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE outbox SET sent_copy = ?2, copy_next_attempt_at = 0 WHERE id = ?1",
            params![id.0, copy.as_str()],
        )?;
        Ok(())
    }

    /// The copy upload failed for now: try again at `next_attempt_at`.
    pub fn defer_sent_copy(
        &self,
        id: OutboxId,
        attempts: u32,
        next_attempt_at: i64,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE outbox SET copy_attempts = ?2, copy_next_attempt_at = ?3 WHERE id = ?1",
            params![id.0, attempts, next_attempt_at],
        )?;
        Ok(())
    }

    /// Tries a failed copy again. Returns whether there was one.
    pub fn retry_sent_copy(&self, id: OutboxId) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE outbox SET sent_copy = 'pending', copy_attempts = 0, copy_next_attempt_at = 0 \
             WHERE id = ?1 AND sent_copy = 'failed'",
            params![id.0],
        )?;
        Ok(n > 0)
    }

    /// The account's setting for saving sent messages.
    pub fn save_sent_copy(&self, account: AccountId) -> Result<Option<SaveSentCopy>, StoreError> {
        let text: Option<String> = self
            .conn
            .query_row(
                "SELECT save_sent_copy FROM accounts WHERE id = ?1",
                params![account.0],
                |r| r.get(0),
            )
            .optional()?;
        text.map(|t| SaveSentCopy::parse(&t)).transpose()
    }

    /// Changes the account's setting. Returns whether the account exists.
    pub fn set_save_sent_copy(
        &self,
        account: AccountId,
        value: SaveSentCopy,
    ) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE accounts SET save_sent_copy = ?2 WHERE id = ?1",
            params![account.0, value.as_str()],
        )?;
        Ok(n > 0)
    }

    /// The account's read receipt setting (#264); `None` for no such account.
    pub fn read_receipt_policy(
        &self,
        account: AccountId,
    ) -> Result<Option<ReadReceiptPolicy>, StoreError> {
        let text: Option<String> = self
            .conn
            .query_row(
                "SELECT read_receipts FROM accounts WHERE id = ?1",
                params![account.0],
                |r| r.get(0),
            )
            .optional()?;
        text.map(|t| ReadReceiptPolicy::parse(&t)).transpose()
    }

    /// Changes the account's read receipt setting (#264). Returns whether the
    /// account exists.
    pub fn set_read_receipt_policy(
        &self,
        account: AccountId,
        value: ReadReceiptPolicy,
    ) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE accounts SET read_receipts = ?2 WHERE id = ?1",
            params![account.0, value.as_str()],
        )?;
        Ok(n > 0)
    }

    /// Answers the read receipt message `m` (in `folder` of `account`) asks
    /// for (#264), in one transaction: `receipt`, the built receipt, goes in
    /// the outbox (Send; `None` for Don't send), and `$MDNSent` is set on the
    /// message and queued for the server either way (RFC 3503 §2), so it
    /// isn't asked for again. `false`, with nothing changed, when the row no
    /// longer holds `m` or it has `$MDNSent` already: a second answer sends
    /// nothing.
    pub fn answer_read_receipt(
        &self,
        account: AccountId,
        folder: FolderId,
        m: crate::OpMessage,
        receipt: Option<&NewOutboxMessage>,
        now: i64,
    ) -> Result<bool, StoreError> {
        let tx = self.write_tx()?;
        if super::pending_ops::has_mdn_sent(&tx, folder, m)? != Some(false) {
            return Ok(false);
        }
        if let Some(receipt) = receipt {
            insert_row(&tx, receipt, false, true, now)?;
        }
        super::pending_ops::queue_in_tx(
            &tx,
            account,
            crate::OpKind::MarkMdnSent,
            folder,
            None,
            &[m],
            now,
            now,
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Whether outbox message `id` is a read receipt (#264): it has no draft
    /// to go back to.
    pub fn is_read_receipt(&self, id: OutboxId) -> Result<bool, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT receipt FROM outbox WHERE id = ?1",
                params![id.0],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(false))
    }

    /// Queued messages of the account that are due by `now`, oldest first.
    pub fn due_outbox(
        &self,
        account: AccountId,
        now: i64,
    ) -> Result<Vec<OutboxMessage>, StoreError> {
        self.outbox_where(
            "account_id = ?1 AND state = 'queued' AND next_attempt_at <= ?2 AND not_before <= ?2",
            &[&account.0, &now],
        )
    }

    /// Messages of the account left in `sending` (the app stopped mid-send).
    pub fn interrupted_outbox(&self, account: AccountId) -> Result<Vec<OutboxMessage>, StoreError> {
        self.outbox_where("account_id = ?1 AND state = 'sending'", &[&account.0])
    }

    /// Accounts with messages still to send (queued or interrupted).
    pub fn outbox_accounts(&self) -> Result<Vec<AccountId>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT account_id FROM outbox WHERE state IN ('queued', 'sending') ORDER BY account_id",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(AccountId(r.get(0)?));
        }
        Ok(out)
    }

    /// The earliest time a queued message of the account is due, if any.
    pub fn next_outbox_attempt(&self, account: AccountId) -> Result<Option<i64>, StoreError> {
        Ok(self.conn.query_row(
            "SELECT min(max(next_attempt_at, not_before)) FROM outbox \
             WHERE account_id = ?1 AND state = 'queued'",
            params![account.0],
            |r| r.get(0),
        )?)
    }

    /// The device's claim (#1970 review): claims a queued message for
    /// sending only while it is due at `now` (its time and its next try
    /// both reached), and takes one still undecided for the device in the
    /// same write. False if it isn't queued or due, for example moved to a
    /// later time since the pass read it: don't send it then. So a message
    /// is never sent early, and a row left `sending` and undecided is only
    /// ever a hand-over to the server ([`Store::claim_scheduled`]).
    pub fn claim_due_outbox(&self, id: OutboxId, now: i64) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE outbox SET state = 'sending', schedule_mode = CASE schedule_mode \
             WHEN 'pending' THEN 'device' ELSE schedule_mode END \
             WHERE id = ?1 AND state = 'queued' AND not_before <= ?2 AND next_attempt_at <= ?2",
            params![id.0, now],
        )?;
        Ok(n > 0)
    }

    /// Claims a queued message for sending. Returns false if it isn't queued
    /// (someone else claimed it, or it was deleted): don't send it then.
    pub fn claim_outbox(&self, id: OutboxId) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE outbox SET state = 'sending' WHERE id = ?1 AND state = 'queued'",
            params![id.0],
        )?;
        Ok(n > 0)
    }

    /// The server accepted it; `rejected` lists recipients it refused.
    pub fn outbox_sent(
        &self,
        id: OutboxId,
        rejected: &[String],
        now: i64,
    ) -> Result<(), StoreError> {
        // The copy for the Sent folder is due at once (M2-07).
        self.conn.execute(
            // A read receipt is never kept in Sent (#264).
            "UPDATE outbox SET state = 'sent', rejected = ?2, sent_at = ?3, last_error = NULL, \
             sent_copy = CASE WHEN receipt = 1 THEN 'skipped' ELSE 'pending' END, \
             copy_next_attempt_at = ?3 WHERE id = ?1",
            params![id.0, lines(rejected), now],
        )?;
        Ok(())
    }

    /// The server accepted message `id` at `at` (#1996): marks it sent as
    /// [`Self::outbox_sent`] does, in one write, with its Sent copy at
    /// `copy` (`Pending`: due at once; a JMAP server's filing, `Saved` or
    /// `Skipped`, needs no upload). Only while it is `sending`, or queued
    /// again by a recovery that ran meanwhile: a row deleted, or recorded
    /// sent or failed by then, is left as it is, never brought back.
    /// Returns whether it was changed.
    pub fn outbox_sent_as(
        &self,
        id: OutboxId,
        rejected: &[String],
        at: i64,
        copy: SentCopy,
    ) -> Result<bool, StoreError> {
        let copy_at = if copy == SentCopy::Pending { at } else { 0 };
        let n = self.conn.execute(
            "UPDATE outbox SET state = 'sent', rejected = ?2, sent_at = ?3, last_error = NULL, \
             sent_copy = ?4, copy_next_attempt_at = ?5 \
             WHERE id = ?1 AND state IN ('sending', 'queued')",
            params![id.0, lines(rejected), at, copy.as_str(), copy_at],
        )?;
        Ok(n > 0)
    }

    /// Start-up recovery found message `id` in the Sent folder: marks it
    /// sent as [`Self::outbox_sent`] does, with no refused recipients, but
    /// only while it is still `sending` (#1947 review): a send that
    /// finished meanwhile has recorded what really happened. Returns
    /// whether it was changed.
    pub fn recovered_sent(&self, id: OutboxId, now: i64) -> Result<bool, StoreError> {
        self.recovered_sent_with_copy(id, now, SentCopy::Pending)
    }

    /// [`Self::recovered_sent`] with its Sent copy recorded as `copy` in the
    /// same write (#1961): a JMAP server filed the copy itself, so it is
    /// `Saved`, never left due for an upload. A read receipt's is skipped.
    pub fn recovered_sent_with_copy(
        &self,
        id: OutboxId,
        now: i64,
        copy: SentCopy,
    ) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE outbox SET state = 'sent', rejected = ?3, sent_at = ?2, last_error = NULL, \
             sent_copy = CASE WHEN receipt = 1 THEN 'skipped' ELSE ?4 END, \
             copy_next_attempt_at = ?2 WHERE id = ?1 AND state = 'sending'",
            params![id.0, now, lines(&[]), copy.as_str()],
        )?;
        Ok(n > 0)
    }

    /// It failed for now: queued again for `next_attempt_at`.
    pub fn outbox_retry_at(
        &self,
        id: OutboxId,
        attempts: u32,
        next_attempt_at: i64,
        error: &str,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE outbox SET state = 'queued', attempts = ?2, next_attempt_at = ?3, \
             last_error = ?4 WHERE id = ?1",
            params![id.0, attempts, next_attempt_at, error],
        )?;
        Ok(())
    }

    /// It is held back for a sign-in (#766): its give-up day starts again
    /// at `now`, as the failure that follows the sign-in is the message's own
    /// (#2804). So does every other queued message of its account due by
    /// `now`: the send pass stops at this one, so they wait for the same
    /// sign-in untried (#2874 review).
    pub fn outbox_held_for_sign_in(&self, id: OutboxId, now: i64) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE outbox SET give_up_from = max(give_up_from, ?2) WHERE id = ?1 \
             OR (account_id = (SELECT account_id FROM outbox WHERE id = ?1) \
             AND state = 'queued' AND not_before <= ?2)",
            params![id.0, now],
        )?;
        Ok(())
    }

    /// It failed for good (or for too long).
    pub fn outbox_failed(
        &self,
        id: OutboxId,
        attempts: u32,
        error: &str,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE outbox SET state = 'failed', attempts = ?2, last_error = ?3 WHERE id = ?1",
            params![id.0, attempts, error],
        )?;
        Ok(())
    }

    /// Queues a failed message again, due at `now`: the user's Retry.
    /// Never a message being sent (#1360): a double tap, or a tap as the
    /// sender claims it, would put a live send back in the queue, and a
    /// crash or the next pass could then send it twice. Returns whether
    /// it was failed.
    pub fn requeue_outbox(&self, id: OutboxId, now: i64) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE outbox SET state = 'queued', attempts = 0, next_attempt_at = ?2, \
             give_up_from = max(give_up_from, ?2) WHERE id = ?1 AND state = 'failed'",
            params![id.0, now],
        )?;
        Ok(n > 0)
    }

    /// Queues a message in `sending` again, due at `now`, with no error
    /// left from before (#1970 self-review). Only for the
    /// sender's own code (#1360): start-up recovery of a message a stopped
    /// app left in `sending`, and a scheduled message this pass claimed
    /// that the server couldn't hold. Never for a user action, which can't
    /// know whether a send is running. Returns whether it was sending.
    pub fn requeue_interrupted(&self, id: OutboxId, now: i64) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE outbox SET state = 'queued', attempts = 0, next_attempt_at = ?2, \
             last_error = NULL WHERE id = ?1 AND state = 'sending'",
            params![id.0, now],
        )?;
        Ok(n > 0)
    }

    /// Makes queued message `id` due now, its back-off starting again
    /// (#1307: Send now), if it is waiting for its next try after a failed
    /// one. Never a message being sent (#1307 review: that would hide it
    /// from start-up recovery), one never tried, one already due, one
    /// whose scheduled time is still ahead, or one whose last error is
    /// `keep_error` (waiting for the user to sign in again). Returns
    /// whether it was changed.
    pub fn outbox_due_now(
        &self,
        id: OutboxId,
        keep_error: &str,
        now: i64,
    ) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE outbox SET attempts = 0, next_attempt_at = ?2 \
             WHERE id = ?1 AND state = 'queued' AND attempts > 0 \
             AND next_attempt_at > ?2 AND not_before <= ?2 AND last_error IS NOT ?3",
            params![id.0, now, keep_error],
        )?;
        Ok(n > 0)
    }

    /// Makes every queued message whose last try failed to reach the
    /// server (`last_error` one of `connection_errors`) due now, if it
    /// isn't already, and starts its back-off again (#1307: the network
    /// came back). `not_before` still holds a scheduled message back.
    /// Returns how many changed: made due, or due already with their
    /// back-off reset.
    pub fn outbox_due_now_after(
        &self,
        connection_errors: &[&str],
        now: i64,
    ) -> Result<usize, StoreError> {
        let mut changed = 0;
        for code in connection_errors {
            changed += self.conn.execute(
                "UPDATE outbox SET attempts = 0, next_attempt_at = min(next_attempt_at, ?1) \
                 WHERE state = 'queued' AND last_error = ?2 \
                 AND (attempts > 0 OR next_attempt_at > ?1)",
                params![now, code],
            )?;
        }
        Ok(changed)
    }

    /// Turns outbox message `id` back into a draft in one transaction
    /// (#1151): the row goes and the draft comes, or neither does. `draft`
    /// gives the draft's fields and fresh Message-ID from the message; an
    /// error from it, or from any write, leaves the outbox row as it was.
    ///
    /// Only a queued message when `only_if_queued` (undo send, M4-08: one
    /// whose sending has started is too late), otherwise a queued or failed
    /// one (edit from the outbox): never one being sent or already sent,
    /// which a stale Outbox list would otherwise send again (#1168 review).
    /// `None` when there's no such message: then nothing changed.
    ///
    /// `draft` runs before the write lock is taken, since it may parse a
    /// large message: it must only read. A message that changes state
    /// meanwhile is then simply not taken.
    pub fn outbox_to_draft<E: From<StoreError>>(
        &self,
        id: OutboxId,
        only_if_queued: bool,
        now: i64,
        draft: impl FnOnce(&OutboxMessage) -> Result<(DraftFields, String), E>,
    ) -> Result<Option<DraftId>, E> {
        let Some(message) = self.get_outbox(id)? else {
            return Ok(None);
        };
        // A message past taking back isn't decrypted or parsed first (#1537
        // review): no screen-lock prompt for a TooLate. The DELETE below
        // checks again under the lock.
        let can_take = match message.state {
            OutboxState::Queued => true,
            OutboxState::Failed => !only_if_queued,
            _ => false,
        };
        if !can_take || self.outbox_bcc_any_sent(id)? {
            return Ok(None);
        }
        // Outside the lock: parsing a message of up to 35 MB mustn't keep
        // sync waiting on its busy timeout (#1168 review). The raw message
        // never changes once queued, so this stays valid.
        let (fields, message_id_header) = draft(&message)?;
        // BEGIN IMMEDIATE: a deferred transaction that reads and then
        // deletes fails at once with SQLITE_BUSY if the sender wrote in
        // between, and the message would go out (#1151 review). Dropped
        // without a commit on every early return, which rolls back.
        let tx = self.write_tx()?;
        // A message some of whose Bcc copies went out (#527) is past taking
        // back: sent again, those recipients would get it twice.
        let taken = if only_if_queued {
            "DELETE FROM outbox WHERE id = ?1 AND state = 'queued' \
             AND NOT EXISTS (SELECT 1 FROM outbox_bcc_copies WHERE outbox_id = ?1 AND sent = 1)"
        } else {
            "DELETE FROM outbox WHERE id = ?1 AND state IN ('queued', 'failed') \
             AND NOT EXISTS (SELECT 1 FROM outbox_bcc_copies WHERE outbox_id = ?1 AND sent = 1)"
        };
        if tx.execute(taken, params![id.0]).map_err(StoreError::from)? == 0 {
            return Ok(None);
        }
        // Undo restores the draft it was sent from under its own Message-ID,
        // so the next upload replaces that draft's server copy instead of
        // adding a second one (#1042). Checked inside the transaction: if a
        // draft holds that Message-ID again (the send never deleted it), the
        // restored one is a new message with the fresh Message-ID.
        let kept = match &message.draft_message_id {
            Some(kept) if only_if_queued => {
                let taken: bool = tx
                    .query_row(
                        "SELECT EXISTS (SELECT 1 FROM drafts WHERE message_id_header = ?1)",
                        params![kept],
                        |r| r.get(0),
                    )
                    .map_err(StoreError::from)?;
                (!taken).then_some(kept.as_str())
            }
            _ => None,
        };
        let draft_id = super::drafts::insert_draft(
            &tx,
            message.account_id,
            &fields,
            kept.unwrap_or(&message_id_header),
            now,
        )?;
        // The same draft gets its server copy back, so its next upload keeps a
        // version another device saved under that Message-ID as a conflict
        // draft, rather than deleting it as a stale copy of ours. Only while
        // that folder is still stored: one deleted in the meantime took the
        // copy with it, and Undo must still work (#1202 review).
        if let (Some(_), Some(copy)) = (kept, message.draft_server_copy) {
            tx.execute(
                "UPDATE drafts SET server_folder_id = ?2, server_uid = ?3 \
                 WHERE id = ?1 AND EXISTS (SELECT 1 FROM folders WHERE id = ?2)",
                params![draft_id.0, copy.folder.0, copy.uid],
            )
            .map_err(StoreError::from)?;
        }
        tx.commit().map_err(StoreError::from)?;
        Ok(Some(draft_id))
    }

    /// Removes a message that isn't being sent. Returns it, or `None` if it
    /// doesn't exist or is being sent right now.
    pub fn take_outbox(&self, id: OutboxId) -> Result<Option<OutboxMessage>, StoreError> {
        let Some(message) = self.get_outbox(id)? else {
            return Ok(None);
        };
        let n = self.conn.execute(
            "DELETE FROM outbox WHERE id = ?1 AND state != 'sending'",
            params![id.0],
        )?;
        Ok((n > 0).then_some(message))
    }

    /// Delete with Undo (#1364): moves a message that isn't being sent out
    /// of the outbox into `outbox_deleted`, its id and every column as they
    /// were, in one transaction. No outbox query sees it there, so nothing
    /// sends it. Returns it as it was, or `None` (nothing changed) if it
    /// doesn't exist or is being sent right now.
    pub fn hold_outbox(&self, id: OutboxId, now: i64) -> Result<Option<OutboxMessage>, StoreError> {
        // BEGIN IMMEDIATE, as in `outbox_to_draft`: the sender's claim can't
        // slip in between the read, the copy and the delete.
        let tx = self.write_tx()?;
        let sql = format!("SELECT {COLS} FROM outbox WHERE id = ?1 AND state != 'sending'");
        let message = {
            let mut stmt = tx.prepare(&sql).map_err(StoreError::from)?;
            let mut rows = stmt.query(params![id.0]).map_err(StoreError::from)?;
            match rows.next().map_err(StoreError::from)? {
                Some(r) => Some(from_row(r)?),
                None => None,
            }
        };
        let Some(message) = message else {
            return Ok(None);
        };
        tx.execute(
            &format!(
                "INSERT INTO outbox_deleted ({MOVED_COLS}, deleted_at) \
                 SELECT {MOVED_COLS}, ?2 FROM outbox WHERE id = ?1"
            ),
            params![id.0, now],
        )
        .map_err(StoreError::from)?;
        // The invite-reply trigger sees the row in `outbox_deleted` and keeps
        // the answer (migration 0046).
        tx.execute("DELETE FROM outbox WHERE id = ?1", params![id.0])
            .map_err(StoreError::from)?;
        tx.commit().map_err(StoreError::from)?;
        Ok(Some(message))
    }

    /// Undo for [`Store::hold_outbox`]: moves message `id` back into the
    /// outbox exactly as it was (same id, state, attempts, times and Sent
    /// copy), if it was held at most `max_age` seconds before `now`.
    /// Returns whether it came back; `false` (nothing changed) when it is
    /// too late or gone.
    pub fn restore_outbox(&self, id: OutboxId, now: i64, max_age: i64) -> Result<bool, StoreError> {
        let tx = self.write_tx()?;
        let n = tx
            .execute(
                &format!(
                    "INSERT INTO outbox ({MOVED_COLS}) SELECT {MOVED_COLS} FROM outbox_deleted \
                     WHERE id = ?1 AND deleted_at >= ?2"
                ),
                params![id.0, now.saturating_sub(max_age)],
            )
            .map_err(StoreError::from)?;
        if n == 0 {
            return Ok(false);
        }
        // Back in the outbox first, so the purge trigger keeps an invite
        // reply's answer.
        tx.execute("DELETE FROM outbox_deleted WHERE id = ?1", params![id.0])
            .map_err(StoreError::from)?;
        tx.commit().map_err(StoreError::from)?;
        Ok(true)
    }

    /// Forgets the messages [`Store::hold_outbox`] held before `before`
    /// (Unix seconds): their delete stands. Returns how many went. Takes
    /// the write lock only when there is one to purge.
    pub fn purge_deleted_outbox(&self, before: i64) -> Result<usize, StoreError> {
        let any: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM outbox_deleted WHERE deleted_at < ?1)",
            params![before],
            |r| r.get(0),
        )?;
        if !any {
            return Ok(0);
        }
        Ok(self.conn.execute(
            "DELETE FROM outbox_deleted WHERE deleted_at < ?1",
            params![before],
        )?)
    }

    /// Sets the state directly; for tests and recovery only.
    pub fn set_outbox_state(&self, id: OutboxId, state: OutboxState) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE outbox SET state = ?2 WHERE id = ?1",
            params![id.0, state.as_str()],
        )?;
        Ok(())
    }
}
