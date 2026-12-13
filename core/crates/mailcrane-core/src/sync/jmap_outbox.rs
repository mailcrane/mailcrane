//! Recovery of JMAP sends the app stopped in the middle of (#1961): the
//! JMAP half of the outbox's recovery, which `crate::outbox`'s module doc
//! describes for all three protocols.

use super::{JmapSyncer, SyncError};
use crate::outbox::{is_hand_over, recover_interrupted_holds, GIVE_UP_AFTER_SECS};
use mailcrane_jmap::JmapError;
use mailcrane_store::{FolderRole, OutboxId, OutboxMessage, OutboxState, SentCopy};

/// What the server said about one interrupted message.
enum Answer {
    /// An email with its Message-ID is in the Sent mailbox: it went out.
    InSent,
    /// Certainly not in Sent: no email with it, hits only elsewhere (such
    /// as Drafts), no Message-ID to ask about, or no Sent mailbox.
    NotInSent,
    /// No answer: it may be in Sent.
    Unanswered,
    /// No answer, and the server can't be reached: the rest aren't asked
    /// about, each would wait out its own timeout (as IMAP stops, #1932).
    Unreachable,
}

impl JmapSyncer<'_> {
    /// Settles the account's messages left `sending` when the app stopped
    /// (#1961), as IMAP's `recover_interrupted_except` does: found in the
    /// Sent mailbox, a message is marked sent, its copy saved (the server
    /// filed it, RFC 8621 §7.5); certainly not there, it is queued again;
    /// no answer, it stays `sending` while young enough to wait
    /// ([`GIVE_UP_AFTER_SECS`] after it was due), then is queued again.
    /// Messages `in_flight` says this process is sending are left alone,
    /// asked again just before each write. A draft found with the same
    /// Message-ID is never changed. Returns how many were found sent, or
    /// [`SyncError::SearchUnanswered`] when one was held.
    pub async fn recover_interrupted_outbox(
        &mut self,
        now: i64,
        in_flight: &(dyn Fn(OutboxId) -> bool + Sync),
    ) -> Result<usize, SyncError> {
        recover_interrupted_holds(self.store, self.account, now, in_flight)?;
        let interrupted: Vec<OutboxMessage> = self
            .store
            .interrupted_outbox(self.account)?
            .into_iter()
            .filter(|m| !is_hand_over(m, now))
            .collect();
        if !interrupted.iter().any(|m| !in_flight(m.id)) {
            return Ok(0);
        }
        // `Err(())`: the mailboxes couldn't be read, so no answer for any.
        let sent = match self.sent_mailbox()? {
            Some(mailbox) => Ok(Some(mailbox)),
            // Not refreshed yet, or the server has none: ask it first.
            None => match self.refresh_mailboxes().await {
                Ok(_) => Ok(self.sent_mailbox()?),
                Err(SyncError::Jmap(_)) => Err(()),
                Err(e) => return Err(e),
            },
        };
        let mut found = 0;
        let mut held = false;
        let mut reachable = true;
        for message in interrupted {
            if in_flight(message.id) {
                continue;
            }
            let answer = match &sent {
                Err(()) => Answer::Unanswered,
                Ok(Some(_)) if !reachable => Answer::Unanswered,
                // Nowhere it could be found: sent again rather than lost.
                Ok(None) => Answer::NotInSent,
                Ok(Some(mailbox)) => self.answer(&message, mailbox).await?,
            };
            if matches!(answer, Answer::Unreachable) {
                reachable = false;
            }
            // A send may have started on it while the query was out.
            if in_flight(message.id) {
                continue;
            }
            match answer {
                // Only while it is still `sending` (#1947 review), as on IMAP.
                Answer::InSent => {
                    // Nothing appends a JMAP copy: the server filed it. One
                    // write, so it is never left due for an upload.
                    if self
                        .store
                        .recovered_sent_with_copy(message.id, now, SentCopy::Saved)?
                    {
                        // Suggestions only, as in `record` (#1940).
                        if crate::contacts::record_sent(self.store, &message, now).is_err() {
                            tracing::warn!(
                                account = self.account.0,
                                "couldn't count the recipients of a recovered message"
                            );
                        }
                        found += 1;
                    }
                }
                Answer::Unanswered | Answer::Unreachable
                    if now
                        < message
                            .next_attempt_at
                            .max(message.not_before)
                            .saturating_add(GIVE_UP_AFTER_SECS) =>
                {
                    if self
                        .store
                        .get_outbox(message.id)?
                        .is_some_and(|m| m.state == OutboxState::Sending)
                    {
                        tracing::warn!(
                            outbox = message.id.0,
                            "held an interrupted send: the Sent query got no answer"
                        );
                        held = true;
                    }
                }
                _ => {
                    self.store.requeue_interrupted(message.id, now)?;
                }
            }
        }
        if held {
            return Err(SyncError::SearchUnanswered);
        }
        Ok(found)
    }

    /// The JMAP id of the account's Sent mailbox, if a folder has that role.
    fn sent_mailbox(&self) -> Result<Option<String>, SyncError> {
        for (folder, mailbox) in self.store.jmap_mailboxes(self.account)? {
            let role = self.store.get_folder(folder)?.and_then(|f| f.details.role);
            if role == Some(FolderRole::Sent) {
                return Ok(Some(mailbox));
            }
        }
        Ok(None)
    }

    /// Asks the server whether `message` is in the `sent` mailbox. Only a
    /// store failure is an error.
    async fn answer(&self, message: &OutboxMessage, sent: &str) -> Result<Answer, SyncError> {
        let id = message
            .message_id_header
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>');
        // Never asked with an empty value, which could match every email.
        if id.is_empty() {
            return Ok(Answer::NotInSent);
        }
        Ok(match self.emails_with_message_id(id, None).await {
            Ok(emails) => {
                // A `$draft` copy is the imported one not yet submitted
                // (RFC 8621 §4.1.1), in Sent when Drafts and Sent are one
                // mailbox: not sent.
                if emails.iter().any(|e| {
                    e.mailbox_ids.iter().any(|m| m == sent)
                        && !e.keywords.iter().any(|k| k.eq_ignore_ascii_case("$draft"))
                }) {
                    Answer::InSent
                } else {
                    Answer::NotInSent
                }
            }
            // A server busy for now (RFC 8620 §3.6.2): it may be in Sent.
            Err(SyncError::Jmap(JmapError::Method(kind)))
                if matches!(
                    kind.as_str(),
                    "serverUnavailable" | "serverFail" | "serverPartialFail" | "rateLimit"
                ) =>
            {
                Answer::Unanswered
            }
            // The server refused the query itself, such as an
            // `unsupportedFilter` for the `header` condition (RFC 8621
            // §4.4.1): it can't be checked, so it is sent again rather than
            // lost, as IMAP does for a refused SEARCH.
            Err(SyncError::Jmap(JmapError::Method(_))) => Answer::NotInSent,
            // A malformed or too large reply (`TooLarge`, never "not
            // found"): it may be in Sent, and the next message may still be
            // asked about.
            Err(SyncError::Jmap(JmapError::TooLarge | JmapError::Malformed)) => Answer::Unanswered,
            // A dropped connection, a timeout, a 5xx, a refused sign-in:
            // it may be in Sent, and the server can't answer the rest.
            Err(SyncError::Jmap(_)) => Answer::Unreachable,
            Err(e) => return Err(e),
        })
    }
}
