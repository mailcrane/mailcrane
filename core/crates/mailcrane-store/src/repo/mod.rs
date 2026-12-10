//! Repository functions, grouped by table.

mod accounts;
mod attachments;
mod autocrypt;
mod contacts;
mod drafts;
mod flags_owed;
mod folders;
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
mod snooze;
mod threads;
mod trusted_images;

pub use accounts::FolderResets;
pub use autocrypt::{AutocryptPeer, AutocryptSeen, PeerUpdate, MAX_AUTOCRYPT_KEY_BYTES};
pub use contacts::Correspondent;
pub use drafts::{
    Draft, DraftAttachment, DraftFields, DraftId, DraftOrigin, DraftSecurity, ServerCopy,
    MAX_DRAFT_ATTACHMENT_BYTES,
};
pub use identities::{IdentityAddress, IdentityChange, StoredIdentity};
pub use invite_replies::{InviteAnswer, InviteKey, InviteReply, InviteReplyState};
pub use jmap::{JmapMailboxesApplied, JmapRow, JmapUpserted, Protocol};
pub use notify::{NewMail, MAX_DELIVERIES as MAX_NOTICE_DELIVERIES};
pub use outbox::{
    NewOutboxMessage, OutboxBccCopy, OutboxId, OutboxMessage, OutboxState, SaveSentCopy,
    ScheduleMode, SentCopy,
};
pub use pending_ops::{
    CancelReport, ColourLabel, DroppedOp, HalfDoneMessage, HalfDoneOp, KeptCandidate, KeptRow,
    NewOp, OpId, OpKind, OpMessage, PendingOp, QueuedOps, ORPHAN_HIDE_MAX_AGE,
};
pub use pgp_keys::{PgpKeyRow, WrappedPrivate};
pub use push::PushSubscriptionRow;
pub use rules::{NewRule, Rule, RuleAction, RuleCondition, RuleId};
pub use search::SearchFilter;
pub use server_rules::{ServerRules, ServerRulesState};
pub use settings::{
    is_valid_authserv_id, SignatureSetting, ACCOUNT_COLOR_COUNT, MAX_AUTHSERV_ID_LEN,
    MAX_SIGNATURE_BYTES,
};
pub use sign_in::{SignInEpoch, SignInMethod, SignInNeeded, SignInScope};
pub use snooze::{
    DueSnooze, KeywordedMessage, NewSnooze, Snooze, SnoozeId, SnoozeNotice, SnoozeSeen,
    SnoozeState, Snoozing, SNOOZE_RECHECK_SECS,
};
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
