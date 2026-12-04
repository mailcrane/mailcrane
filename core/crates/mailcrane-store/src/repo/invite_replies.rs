//! Answers to calendar invites (#263). See
//! `migrations/0043_invite_replies.sql`: the row's state follows the outbox
//! message that carries the reply.

use crate::{AccountId, NewOutboxMessage, OutboxId, Store, StoreError};
use rusqlite::{params, OptionalExtension};

/// The answer given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InviteAnswer {
    Accepted,
    Tentative,
    Declined,
}

impl InviteAnswer {
    /// The name stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Tentative => "tentative",
            Self::Declined => "declined",
        }
    }

    fn parse(s: &str) -> Result<Self, StoreError> {
        match s {
            "accepted" => Ok(Self::Accepted),
            "tentative" => Ok(Self::Tentative),
            "declined" => Ok(Self::Declined),
            _ => Err(StoreError::Corrupt {
                column: "invite_replies.partstat",
            }),
        }
    }
}

/// Where the reply is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InviteReplyState {
    /// In the outbox, waiting or being sent.
    Pending,
    /// The server took it.
    Sent,
    /// It failed for good; the invite can be answered again.
    Failed,
}

impl InviteReplyState {
    fn parse(s: &str) -> Result<Self, StoreError> {
        match s {
            "pending" => Ok(Self::Pending),
            "sent" => Ok(Self::Sent),
            "failed" => Ok(Self::Failed),
            _ => Err(StoreError::Corrupt {
                column: "invite_replies.state",
            }),
        }
    }
}

/// Which event a reply answers: its UID, and for one changed occurrence
/// its RECURRENCE-ID as written (empty for the whole event).
#[derive(Clone, PartialEq, Eq)]
pub struct InviteKey {
    pub account_id: AccountId,
    pub ical_uid: String,
    pub recurrence_id: String,
}

// UIDs can embed addresses; keep them out of logs.
impl std::fmt::Debug for InviteKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InviteKey")
            .field("account_id", &self.account_id)
            .finish_non_exhaustive()
    }
}

/// A stored answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteReply {
    /// The invite's SEQUENCE when it was answered.
    pub sequence: u32,
    pub answer: InviteAnswer,
    pub state: InviteReplyState,
    pub outbox_id: Option<OutboxId>,
    /// Unix seconds.
    pub replied_at: i64,
}

impl Store {
    /// Puts the reply message in the outbox and records the answer, in one
    /// transaction. An earlier answer to the same event is replaced: its
    /// reply is taken out of the outbox if it is still queued or failed,
    /// and one already sent is kept, to come back if the new reply is taken
    /// back. `None`, with nothing changed, while the earlier reply is being
    /// sent: two answers would go, and the first would no longer be tracked.
    pub fn insert_invite_reply(
        &self,
        key: &InviteKey,
        sequence: u32,
        answer: InviteAnswer,
        message: &NewOutboxMessage,
        now: i64,
    ) -> Result<Option<OutboxId>, StoreError> {
        let tx = self.write_tx()?;
        let k = params![key.account_id.0, key.ical_uid, key.recurrence_id];
        let sending: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM invite_replies r JOIN outbox o ON o.id = r.outbox_id \
             WHERE r.account_id = ?1 AND r.ical_uid = ?2 AND r.recurrence_id = ?3 \
             AND o.state = 'sending')",
            k,
            |r| r.get(0),
        )?;
        if sending {
            return Ok(None);
        }
        // An earlier answer still waiting (in its undo window) or failed is
        // taken back, so only the new one goes. The outbox delete trigger
        // puts back the answer sent before it, if any.
        tx.execute(
            "DELETE FROM outbox WHERE state IN ('queued', 'failed') AND id = \
             (SELECT outbox_id FROM invite_replies \
              WHERE account_id = ?1 AND ical_uid = ?2 AND recurrence_id = ?3)",
            k,
        )?;
        // One deleted and held for its Undo (#1364) is let go now: its purge
        // trigger puts back the answer sent before it, and an Undo can't
        // bring back a second answer to go with the new one.
        tx.execute(
            "DELETE FROM outbox_deleted WHERE id = \
             (SELECT outbox_id FROM invite_replies \
              WHERE account_id = ?1 AND ical_uid = ?2 AND recurrence_id = ?3)",
            k,
        )?;
        // The answer already sent, kept while the new one hasn't gone.
        let prev: Option<(i64, String, i64)> = tx
            .query_row(
                "SELECT sequence, partstat, replied_at FROM invite_replies \
                 WHERE account_id = ?1 AND ical_uid = ?2 AND recurrence_id = ?3 \
                 AND state = 'sent'",
                k,
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let prev_sequence = prev.as_ref().map(|p| p.0);
        let prev_partstat = prev.as_ref().map(|p| p.1.as_str());
        let prev_replied_at = prev.as_ref().map(|p| p.2);
        let id = self.insert_outbox(message, now)?;
        tx.execute(
            "INSERT OR REPLACE INTO invite_replies \
             (account_id, ical_uid, recurrence_id, sequence, partstat, state, outbox_id, replied_at, \
              prev_sequence, prev_partstat, prev_replied_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6, ?7, ?8, ?9, ?10)",
            params![
                key.account_id.0,
                key.ical_uid,
                key.recurrence_id,
                sequence,
                answer.as_str(),
                id.0,
                now,
                prev_sequence,
                prev_partstat,
                prev_replied_at
            ],
        )?;
        tx.commit()?;
        Ok(Some(id))
    }

    /// Whether outbox message `id` carries an answer recorded here.
    pub fn is_invite_reply(&self, id: OutboxId) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM invite_replies WHERE outbox_id = ?1)",
            params![id.0],
            |r| r.get(0),
        )?)
    }

    /// The answer recorded for this event, if any.
    pub fn invite_reply(&self, key: &InviteKey) -> Result<Option<InviteReply>, StoreError> {
        let row = self
            .conn
            .query_row(
                // A newer answer that failed leaves the one sent before it
                // in force.
                "SELECT \
                 CASE WHEN state = 'failed' AND prev_sequence IS NOT NULL \
                      THEN prev_sequence ELSE sequence END, \
                 CASE WHEN state = 'failed' AND prev_sequence IS NOT NULL \
                      THEN prev_partstat ELSE partstat END, \
                 CASE WHEN state = 'failed' AND prev_sequence IS NOT NULL \
                      THEN 'sent' ELSE state END, \
                 CASE WHEN state = 'failed' AND prev_sequence IS NOT NULL \
                      THEN NULL ELSE outbox_id END, \
                 CASE WHEN state = 'failed' AND prev_sequence IS NOT NULL \
                      THEN prev_replied_at ELSE replied_at END \
                 FROM invite_replies \
                 WHERE account_id = ?1 AND ical_uid = ?2 AND recurrence_id = ?3",
                params![key.account_id.0, key.ical_uid, key.recurrence_id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, i64>(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((sequence, answer, state, outbox_id, replied_at)) = row else {
            return Ok(None);
        };
        Ok(Some(InviteReply {
            sequence: u32::try_from(sequence).map_err(|_| StoreError::Corrupt {
                column: "invite_replies.sequence",
            })?,
            answer: InviteAnswer::parse(&answer)?,
            state: InviteReplyState::parse(&state)?,
            outbox_id: outbox_id.map(OutboxId),
            replied_at,
        }))
    }

    /// Undo send for a reply: deletes outbox message `id` if it carries an
    /// invite reply and is still queued, which forgets the answer, or brings
    /// back the one sent for an earlier version (the delete trigger). Returns
    /// whether it was deleted; `false` when it is being
    /// sent, sent or gone.
    pub fn undo_invite_reply(&self, id: OutboxId) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "DELETE FROM outbox WHERE id = ?1 AND state = 'queued' \
             AND EXISTS (SELECT 1 FROM invite_replies WHERE outbox_id = ?1)",
            params![id.0],
        )?;
        Ok(n > 0)
    }
}
