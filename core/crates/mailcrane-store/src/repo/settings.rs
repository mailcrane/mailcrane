//! Per-account settings.

use crate::{AccountId, Store, StoreError};
use rusqlite::{params, OptionalExtension};

/// An account's signature setting.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SignatureSetting {
    /// The signature as plain text; may be empty.
    pub text: String,
    /// Whether to add it to new messages, replies and forwards.
    pub enabled: bool,
}

/// Longest signature kept, in bytes. Longer text is refused, not cut.
pub const MAX_SIGNATURE_BYTES: usize = 10 * 1024;

impl Store {
    /// The account's signature setting, or `None` if the account doesn't exist.
    pub fn get_signature(
        &self,
        account: AccountId,
    ) -> Result<Option<SignatureSetting>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT signature_text, signature_enabled FROM accounts WHERE id = ?1",
                params![account.0],
                |r| {
                    Ok(SignatureSetting {
                        text: r.get(0)?,
                        enabled: r.get::<_, i64>(1)? != 0,
                    })
                },
            )
            .optional()?)
    }

    /// Saves the account's signature setting. Returns whether the account
    /// exists. Text longer than [`MAX_SIGNATURE_BYTES`] is refused.
    pub fn set_signature(
        &self,
        account: AccountId,
        setting: &SignatureSetting,
    ) -> Result<bool, StoreError> {
        if setting.text.len() > MAX_SIGNATURE_BYTES {
            return Err(StoreError::Invalid { field: "signature" });
        }
        let n = self.conn.execute(
            "UPDATE accounts SET signature_text = ?2, signature_enabled = ?3 WHERE id = ?1",
            params![account.0, setting.text, setting.enabled],
        )?;
        Ok(n > 0)
    }
}

/// How many marker colours there are (M4-20). A chosen colour is an index
/// below this; the apps hold the palette.
pub const ACCOUNT_COLOR_COUNT: u32 = 8;

impl Store {
    /// The colour the user chose for the account, or `None` when it is
    /// automatic or the account doesn't exist.
    pub fn get_account_color(&self, account: AccountId) -> Result<Option<u32>, StoreError> {
        let color: Option<Option<i64>> = self
            .conn
            .query_row(
                "SELECT color FROM accounts WHERE id = ?1",
                params![account.0],
                |r| r.get(0),
            )
            .optional()?;
        // A value outside the palette (a damaged file) counts as automatic.
        Ok(color
            .flatten()
            .and_then(|c| u32::try_from(c).ok())
            .filter(|c| *c < ACCOUNT_COLOR_COUNT))
    }

    /// Every account's chosen colour, `None` where it is automatic, by
    /// account id.
    pub fn list_account_colors(&self) -> Result<Vec<(AccountId, Option<u32>)>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, color FROM accounts ORDER BY id")?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let color = r
                .get::<_, Option<i64>>(1)?
                .and_then(|c| u32::try_from(c).ok())
                .filter(|c| *c < ACCOUNT_COLOR_COUNT);
            out.push((AccountId(r.get(0)?), color));
        }
        Ok(out)
    }

    /// Chooses the account's colour, or makes it automatic again with
    /// `None`. Returns whether the account exists. A colour of
    /// [`ACCOUNT_COLOR_COUNT`] or more is refused and nothing changes.
    pub fn set_account_color(
        &self,
        account: AccountId,
        color: Option<u32>,
    ) -> Result<bool, StoreError> {
        if color.is_some_and(|c| c >= ACCOUNT_COLOR_COUNT) {
            return Err(StoreError::Invalid { field: "color" });
        }
        let n = self.conn.execute(
            "UPDATE accounts SET color = ?2 WHERE id = ?1",
            params![account.0, color],
        )?;
        Ok(n > 0)
    }
}

/// Longest provider authserv-id accepted (a host name).
pub const MAX_AUTHSERV_ID_LEN: usize = 253;

/// Whether `id` is a valid provider authserv-id: a host name of at most
/// [`MAX_AUTHSERV_ID_LEN`] lowercase ASCII letters, digits, `-`, `_` and
/// dots, with at least one dot and no empty label.
pub fn is_valid_authserv_id(id: &str) -> bool {
    id.len() <= MAX_AUTHSERV_ID_LEN
        && id.contains('.')
        && id.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        })
}

impl Store {
    /// The authserv-id the user said their provider writes (M5-08), or
    /// `None` when it is unset or the account doesn't exist.
    pub fn get_provider_authserv_id(
        &self,
        account: AccountId,
    ) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT provider_authserv_id FROM accounts WHERE id = ?1",
                params![account.0],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    /// The provider authserv-id of the account `message` belongs to, or
    /// `None` when it is unset or the message doesn't exist.
    pub fn provider_authserv_id_for_message(
        &self,
        message: crate::MessageId,
    ) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT a.provider_authserv_id FROM messages m                  JOIN folders f ON f.id = m.folder_id                  JOIN accounts a ON a.id = f.account_id WHERE m.id = ?1",
                params![message.0],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    /// Whether the message's account is a Gmail account (#441): signed in with
    /// Google, or on Gmail's IMAP host. Every account reaches its server over
    /// TLS (`imap_security` allows only TLS and STARTTLS), and a local-only
    /// account is never Gmail. This is the gate for trusting Gmail's own
    /// header by order (#441), not the IMAP capability, which any server can
    /// advertise.
    pub fn is_gmail_for_message(&self, message: crate::MessageId) -> Result<bool, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT a.local_only = 0 AND (COALESCE(a.oauth_provider = 'google', 0) \
                 OR lower(rtrim(a.imap_host, '.')) IN ('imap.gmail.com', 'imap.googlemail.com')) \
                 FROM messages m JOIN folders f ON f.id = m.folder_id \
                 JOIN accounts a ON a.id = f.account_id WHERE m.id = ?1",
                params![message.0],
                |r| r.get::<_, bool>(0),
            )
            .optional()?
            .unwrap_or(false))
    }

    /// Sets the account's provider authserv-id, or clears it with `None`.
    /// Returns whether the account exists. An id that isn't a valid host
    /// name (see [`is_valid_authserv_id`]) is refused and nothing changes.
    /// The OAuth provider the account signs in with (M3-02), such as
    /// `"google"`, or `None` for a password. `None` too for an account that
    /// doesn't exist.
    pub fn oauth_provider(&self, account: AccountId) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT oauth_provider FROM accounts WHERE id = ?1",
                params![account.0],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    /// Records that the account signs in with `provider` (only `"google"`
    /// so far), or with a password for `None`. Returns whether the account
    /// exists.
    pub fn set_oauth_provider(
        &self,
        account: AccountId,
        provider: Option<&str>,
    ) -> Result<bool, StoreError> {
        if provider.is_some_and(|p| p != "google") {
            return Err(StoreError::Invalid {
                field: "oauth_provider",
            });
        }
        let n = self.conn.execute(
            "UPDATE accounts SET oauth_provider = ?2 WHERE id = ?1",
            params![account.0, provider],
        )?;
        Ok(n > 0)
    }

    pub fn set_provider_authserv_id(
        &self,
        account: AccountId,
        id: Option<&str>,
    ) -> Result<bool, StoreError> {
        if id.is_some_and(|id| !is_valid_authserv_id(id)) {
            return Err(StoreError::Invalid {
                field: "provider_authserv_id",
            });
        }
        let n = self.conn.execute(
            "UPDATE accounts SET provider_authserv_id = ?2 WHERE id = ?1",
            params![account.0, id],
        )?;
        Ok(n > 0)
    }
}

/// Most people a Reply all can be set to ask at (#3020); the column's check.
pub const MAX_REPLY_ALL_THRESHOLD: u32 = 1000;

/// Longest own-domain list text kept, in bytes (#3020): room for the core's
/// 100 domains at DNS's longest name (253 bytes, RFC 1035 §2.3.4), each
/// quoted with a comma, so a list the core allows is never refused here.
pub const MAX_OWN_DOMAINS_BYTES: usize = 32 * 1024;

/// An account's recipient checks in Compose (#3020), as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipientChecksRow {
    /// The own-domain list as the JSON text the caller wrote, or `None`
    /// while the user hasn't edited it (the default comes from the address).
    pub own_domains_json: Option<String>,
    /// Whether Compose notes recipients outside those domains.
    pub outside_note: bool,
    /// Reply all to this many people or more asks first; 0 never asks.
    pub reply_all_threshold: u32,
}

impl Store {
    /// The account's recipient checks, or `None` if it doesn't exist.
    pub fn get_recipient_checks(
        &self,
        account: AccountId,
    ) -> Result<Option<RecipientChecksRow>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT own_domains, outside_note_enabled, reply_all_threshold \
                 FROM accounts WHERE id = ?1",
                params![account.0],
                |r| {
                    Ok(RecipientChecksRow {
                        own_domains_json: r.get(0)?,
                        outside_note: r.get::<_, i64>(1)? != 0,
                        // The column's check keeps it in range.
                        reply_all_threshold: u32::try_from(r.get::<_, i64>(2)?)
                            .unwrap_or(0)
                            .min(MAX_REPLY_ALL_THRESHOLD),
                    })
                },
            )
            .optional()?)
    }

    /// Saves the own-domain list's JSON text, or `None` to go back to the
    /// default. Returns whether the account exists. Text longer than
    /// [`MAX_OWN_DOMAINS_BYTES`] is refused.
    pub fn set_own_domains_json(
        &self,
        account: AccountId,
        json: Option<&str>,
    ) -> Result<bool, StoreError> {
        if json.is_some_and(|j| j.len() > MAX_OWN_DOMAINS_BYTES) {
            return Err(StoreError::Invalid {
                field: "own_domains",
            });
        }
        let n = self.conn.execute(
            "UPDATE accounts SET own_domains = ?2 WHERE id = ?1",
            params![account.0, json],
        )?;
        Ok(n > 0)
    }

    /// Turns Compose's outside-recipient note on or off. Returns whether the
    /// account exists.
    pub fn set_outside_note(&self, account: AccountId, on: bool) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE accounts SET outside_note_enabled = ?2 WHERE id = ?1",
            params![account.0, on],
        )?;
        Ok(n > 0)
    }

    /// Sets how many people a Reply all reaches before it asks; 0 never asks.
    /// Returns whether the account exists. Above
    /// [`MAX_REPLY_ALL_THRESHOLD`] is refused.
    pub fn set_reply_all_threshold(
        &self,
        account: AccountId,
        threshold: u32,
    ) -> Result<bool, StoreError> {
        if threshold > MAX_REPLY_ALL_THRESHOLD {
            return Err(StoreError::Invalid {
                field: "reply_all_threshold",
            });
        }
        let n = self.conn.execute(
            "UPDATE accounts SET reply_all_threshold = ?2 WHERE id = ?1",
            params![account.0, threshold],
        )?;
        Ok(n > 0)
    }
}
