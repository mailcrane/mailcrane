//! Repository functions, grouped by table.

mod accounts;
mod attachments;
mod autocrypt;
mod blocked;
mod contacts;
mod drafts;
mod flags_owed;
mod folders;
mod headers_owed;
mod identities;
mod invite_replies;
mod jmap;
mod messages;
mod notify;
mod outbox;
mod pending_ops;
mod pgp_keys;
mod push;
mod rules;
mod search;
mod server_rules;
mod settings;
mod sign_in;
mod smime;
mod snooze;
mod templates;
mod text_budget;
mod threads;
mod trusted_images;

pub use accounts::FolderResets;
pub use autocrypt::{
    AutocryptPeer, AutocryptPeerKey, AutocryptSeen, PeerKeySource, PeerUpdate,
    MAX_AUTOCRYPT_KEY_BYTES, MAX_PEER_KEYS_PAGE,
};
pub use blocked::{BlockInsert, BlockKind, BlockedSender, MAX_BLOCKED_SENDERS};
pub use contacts::Correspondent;
pub use drafts::{
    Draft, DraftAttachment, DraftFields, DraftId, DraftOrigin, DraftSecurity, DraftUploadFloor,
    DraftUploadLeftover, SecurityScheme, ServerCopy, DRAFT_PARKED, MAX_DRAFT_ATTACHMENT_BYTES,
};
pub use headers_owed::OwedHeader;
pub use identities::{IdentityAddress, IdentityChange, StoredIdentity};
pub use invite_replies::{InviteAnswer, InviteKey, InviteReply, InviteReplyState};
pub use jmap::{JmapMailboxesApplied, JmapPaging, JmapRow, JmapUpserted, Protocol};
pub use notify::{NewMail, MAX_DELIVERIES as MAX_NOTICE_DELIVERIES};
pub use outbox::{
    schedule_recheck_gap, NewOutboxMessage, OutboxBccCopy, OutboxId, OutboxMessage, OutboxState,
    ReadReceiptPolicy, SaveSentCopy, ScheduleMode, SentCopy, COPY_WAKE_ATTEMPTS,
    SCHEDULE_RECHECK_MAX_SECS,
};
pub use pending_ops::{
    CancelReport, ColourLabel, DroppedOp, HalfDoneMessage, HalfDoneOp, KeptCandidate, KeptRow,
    NewOp, OpId, OpKind, OpMessage, OpTarget, PendingOp, QueuedOps, MDN_SENT, ORPHAN_HIDE_MAX_AGE,
};
pub use pgp_keys::{PgpKeyRow, WrappedPrivate};
pub use push::PushSubscriptionRow;
pub use rules::{NewRule, Rule, RuleAction, RuleCondition, RuleId, RuleValueStat};
pub use search::SearchFilter;
pub use server_rules::{ServerRules, ServerRulesState};
pub use settings::{
    is_valid_authserv_id, RecipientChecksRow, SignatureSetting, ACCOUNT_COLOR_COUNT,
    MAX_AUTHSERV_ID_LEN, MAX_OWN_DOMAINS_BYTES, MAX_REPLY_ALL_THRESHOLD, MAX_SIGNATURE_BYTES,
};
pub use sign_in::{SignInEpoch, SignInMethod, SignInNeeded, SignInScope};
pub use smime::{
    SmimeCertRow, SmimeCertSource, MAX_SMIME_CAPABILITIES_BYTES, MAX_SMIME_CERT_ADDRESSES,
    MAX_SMIME_CERT_DER_BYTES, MAX_SMIME_PEER_CERTS,
};
pub(crate) use snooze::register as register_shows_nothing;
pub use snooze::{
    DueSnooze, KeywordedMessage, NewSnooze, Snooze, SnoozeId, SnoozeNotice, SnoozeSeen,
    SnoozeState, Snoozing, SNOOZE_RECHECK_SECS,
};
pub use templates::{StoredTemplate, TemplateFields, TemplateId};
pub use threads::{ThreadSummary, UnthreadedMessage};
pub use trusted_images::{TrustKind, TrustedImageSender};

use crate::error::StoreError;

/// Converts a value read from the database into a narrower type, treating
/// out-of-range data as corruption rather than panicking.
pub(crate) fn narrow<T: TryFrom<i64>>(v: i64, column: &'static str) -> Result<T, StoreError> {
    T::try_from(v).map_err(|_| StoreError::Corrupt { column })
}

/// SQL: the `messages` row in scope has a queued action, matched by row id,
/// folder and UID as the queue keys it, never by id alone: a reused row id
/// mustn't inherit another message's queued op (#659 review).
pub(crate) const HAS_QUEUED_OP: &str = "EXISTS (SELECT 1 FROM pending_op_messages pm \
     JOIN pending_ops p ON p.id = pm.op_id \
     WHERE pm.message_id = messages.id AND pm.uid = messages.uid \
     AND p.folder_id = messages.folder_id)";

/// SQL (#1448): the unread messages of queued moves whose destination folder
/// `o.dest_folder_id` meets `dest` (a condition on `o`), counted once each.
/// Their rows are still the hidden ones in the source, matched as the queue
/// keys them; nothing is in the destination until it syncs. A message whose
/// Message-ID already shows in the destination (a half-done move's copy,
/// synced) is counted there, not again here. One with no Message-ID can't be
/// matched, so in that short window it counts twice: a known overcount, gone
/// once the move completes (#1448 review).
pub(crate) fn unread_moving_into(dest: &str) -> String {
    format!(
        "SELECT count(DISTINCT m.id) FROM pending_ops o \
         JOIN pending_op_messages pm ON pm.op_id = o.id \
         JOIN messages m ON m.id = pm.message_id AND m.uid = pm.uid \
           AND m.folder_id = o.folder_id \
         WHERE o.kind = 'move' AND ({dest}) \
           AND m.hidden = 1 AND m.seen = 0 AND m.deleted = 0 \
           AND NOT (m.message_id_header IS NOT NULL AND EXISTS (SELECT 1 FROM messages d \
             WHERE d.folder_id = o.dest_folder_id AND d.message_id_header = m.message_id_header \
             AND d.hidden = 0 AND d.deleted = 0))"
    )
}

/// SQL (#1840): the rows a woken message is listed by in its wake destination
/// while the move back is pending, offline included, as columns `id` (the
/// row), `dest` (the folder that lists it) and `seen` (whether it shows read),
/// for the destinations `w.dest` meets `dest` (a condition on `w`). Each is
/// the message's hidden row in its account's Snoozed folder:
/// - a woken snooze (`to_wake`, IMAP's `sync_snoozes` still to move it): the
///   destination is `wake_destination_sql!` (its original folder, else the
///   Inbox), and it shows unread when the wake marks it so, unless the user
///   has read it since (a queued "mark read" of the row);
/// - with `moves`, a row a queued move is taking out of Snoozed on an account
///   with no snooze replay (JMAP, local-only: its wake or unsnooze queues
///   one, #1918), with no snooze left (not a move the user queued while it
///   was snoozed): the destination is the move's. Its unread count is already `unread_moving_into`'s, so counts
///   leave `moves` off.
///
/// Never in Snoozed itself, never a `\Deleted` row, one row per snooze (the
/// one `take_due_snoozes` hid), none a queued move or delete of its own
/// is taking elsewhere, and none whose Message-ID already has a visible row in
/// the destination (the real copy has synced: the same dedupe as
/// `unread_moving_into`). A snooze with no row in Snoozed lists nothing. The
/// `to_wake` branch starts from `idx_snoozes_state_wake`.
pub(crate) fn woken_rows(dest: &str, moves: bool) -> String {
    let queued = |kinds: &str| {
        format!(
            "EXISTS (SELECT 1 FROM pending_op_messages pm JOIN pending_ops p ON p.id = pm.op_id \
             WHERE pm.message_id = m.id AND pm.uid = m.uid AND p.folder_id = m.folder_id \
             AND p.kind IN ({kinds}))"
        )
    };
    let woken = format!(
        concat!(
            "SELECT m.id AS id, m.folder_id AS folder_id, m.message_id_header AS header, \
             CASE WHEN s.mark_unread = 1 AND NOT {read} THEN 0 ELSE m.seen END AS seen, ",
            wake_destination_sql!(),
            " AS dest FROM snoozes s \
             JOIN messages m ON m.message_id_header = s.message_id_header \
             JOIN folders f ON f.id = m.folder_id \
             WHERE s.state = 'to_wake' AND f.account_id = s.account_id \
             AND m.hidden = 1 AND m.deleted = 0 AND ",
            snoozed_folder_sql!(),
            " AND m.id = (SELECT k.id FROM messages k WHERE k.folder_id = m.folder_id \
             AND k.message_id_header = m.message_id_header AND k.deleted = 0 \
             ORDER BY k.id LIMIT 1) AND NOT {moved}"
        ),
        read = queued("'mark_read'"),
        moved = queued("'move', 'expunge'"),
    );
    let moving = if moves {
        concat!(
            " UNION ALL SELECT m.id, m.folder_id, m.message_id_header, m.seen, o.dest_folder_id \
             FROM pending_ops o JOIN pending_op_messages pm ON pm.op_id = o.id \
             JOIN messages m ON m.id = pm.message_id AND m.uid = pm.uid \
               AND m.folder_id = o.folder_id \
             JOIN folders f ON f.id = m.folder_id JOIN accounts a ON a.id = f.account_id \
             WHERE o.kind = 'move' AND m.hidden = 1 AND m.deleted = 0 \
             AND NOT EXISTS (SELECT 1 FROM snoozes z WHERE z.account_id = f.account_id \
               AND z.message_id_header = m.message_id_header) AND NOT ",
            snooze_replay_sql!("a"),
            " AND ",
            snoozed_folder_sql!()
        )
    } else {
        ""
    };
    format!(
        "SELECT DISTINCT w.id AS id, w.dest AS dest, w.seen AS seen FROM ({woken}{moving}) w \
         WHERE w.dest IS NOT NULL AND w.dest <> w.folder_id AND ({dest}) \
         AND NOT (w.header IS NOT NULL AND EXISTS (SELECT 1 FROM messages d \
           WHERE d.folder_id = w.dest AND d.message_id_header = w.header \
           AND d.hidden = 0 AND d.deleted = 0))"
    )
}
