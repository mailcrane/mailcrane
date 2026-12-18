//! S/MIME copies of a message for a draft, a reply or a forward (#2433, #2443): the server copy
//! of a draft (`crate::smime::encrypt_to_self`), a queued message taken back by Undo send or Edit,
//! and a message replied to. They open with `crate::smime::open::open_stored`, never with the
//! OpenPGP keys, and only a message that `protected::protection` reads as S/MIME is tried here.
//!
//! Its decrypted content stays in memory: it goes into the draft (as a draft typed on this device
//! does) and nowhere else, never into a snippet, search text or error.

use mailcrane_mime::parse_message;
use mailcrane_mime::protected::{protection, Protection};
use mailcrane_smime::{ChainValidator, SmimeKeyOps};
use mailcrane_store::{AccountId, DraftFields, SecurityScheme, Store};

use super::{apply_content, fields_of, DraftError};
use crate::pgp::{wipe, CannotDecrypt, Content, Encryption};
use crate::secret_at_rest::KeyWrap;

/// The platform's S/MIME keys (#666): its keystore operations and its certificate path validator.
#[derive(Clone, Copy)]
pub struct SmimeAccess<'a> {
    /// The keystore's private-key operations: decrypting with the account's own key.
    pub ops: &'a dyn SmimeKeyOps,
    /// The certificate path validator, for a signature inside.
    pub validator: &'a dyn ChainValidator,
}

/// The user's own keys, for opening a protected message as a draft, a reply or a forward: the
/// OpenPGP key wrap (#527) and the platform's S/MIME keys (#2433). Either may be missing: a
/// message of that scheme then doesn't open, and is never tried with the other one's keys.
#[derive(Clone, Copy, Default)]
pub struct OwnKeys<'a> {
    /// Unlocks the OpenPGP secret keys.
    pub pgp: Option<&'a dyn KeyWrap>,
    /// The S/MIME keystore and validator.
    pub smime: Option<SmimeAccess<'a>>,
}

impl<'a> OwnKeys<'a> {
    /// The OpenPGP key wrap only, as the `*_protected` calls had it.
    pub fn pgp(kw: &'a dyn KeyWrap) -> Self {
        Self {
            pgp: Some(kw),
            smime: None,
        }
    }
}

/// What an S/MIME message holds for a draft.
pub(crate) enum SmimeOpen {
    /// It isn't S/MIME: OpenPGP or plain.
    NotSmime,
    /// It opened: its content (`None` when it decrypted to nothing), and whether it was
    /// encrypted (a signed-only one wasn't).
    Opened {
        content: Option<Content>,
        encrypted: bool,
    },
    /// It didn't open. `transient`: it may with the user's keys later (none were given, the
    /// keystore lost the key or failed, the screen lock is needed, or the store failed);
    /// otherwise it never will here (encrypted to another certificate, an algorithm this device
    /// doesn't do, or over the size limit).
    Closed { encrypted: bool, transient: bool },
}

/// Whether `raw` is S/MIME, and if so whether it's encrypted (enveloped or authEnveloped data;
/// an untyped `pkcs7-mime` counts as encrypted until it's opened). `None` for OpenPGP or plain.
fn smime_kind(raw: &[u8]) -> Option<bool> {
    if !mailcrane_mime::mentions_smime(raw) {
        return None;
    }
    let found = protection(raw).ok()?;
    let kind = match &found {
        Protection::SmimeEnveloped(_) => Some(true),
        Protection::SmimeSigned(_) | Protection::SmimeOpaque(_) => Some(false),
        _ => None,
    };
    wipe(found);
    kind
}

/// Opens `raw`, sent by `from` (the address only), if it's S/MIME, with `account`'s own
/// certificates and the platform keys in `keys`.
pub(crate) fn open_smime(
    store: &Store,
    account: AccountId,
    keys: Option<SmimeAccess<'_>>,
    raw: &[u8],
    from: &str,
    now: i64,
) -> SmimeOpen {
    let Some(enveloped) = smime_kind(raw) else {
        return SmimeOpen::NotSmime;
    };
    let Some(keys) = keys else {
        return SmimeOpen::Closed {
            encrypted: enveloped,
            transient: true,
        };
    };
    let opened = match crate::smime::open::open_stored(
        store,
        account,
        keys.ops,
        keys.validator,
        raw,
        from,
        now,
    ) {
        Ok(Some(opened)) => opened,
        Ok(None) => return SmimeOpen::NotSmime,
        Err(e) => {
            tracing::warn!(error = %e, "S/MIME certificates unreadable; the message stays closed");
            return SmimeOpen::Closed {
                encrypted: enveloped,
                transient: true,
            };
        }
    };
    match (opened.status.encryption, opened.content) {
        // Only what this device can never decrypt is final: not one of its recipients, an
        // algorithm it doesn't do, or too big. A keystore that fails once ends as a content
        // failure (a random key, RFC 3218), so `Malformed` and `NotIntegrityProtected` may open
        // later and count as transient (#2433 review), as do the lost key and the screen lock.
        (Encryption::CannotDecrypt(reason), _) => SmimeOpen::Closed {
            encrypted: true,
            transient: !matches!(
                reason,
                CannotDecrypt::NoSecretKey | CannotDecrypt::Unsupported | CannotDecrypt::OverLimit
            ),
        },
        (Encryption::Decrypted, content) => SmimeOpen::Opened {
            content,
            encrypted: true,
        },
        (Encryption::None, Some(content)) => SmimeOpen::Opened {
            content: Some(content),
            encrypted: false,
        },
        (Encryption::None, None) => SmimeOpen::Closed {
            encrypted: false,
            transient: false,
        },
    }
}

/// The compose fields of an S/MIME copy of a message of `account` sent by `from`: a draft's
/// server copy or a queued message's (#2433, #2443). `Ok(None)` when it isn't S/MIME.
///
/// One that opens gives its own text, files and headers (protected headers win over the outer
/// ones, as for OpenPGP), and an encrypted one stays encrypted with S/MIME. One that can't be
/// opened now (no keys given, the keystore lost the key or failed, the screen lock is needed, or
/// it decrypted to nothing readable) is [`DraftError::Locked`]: an empty draft in its place could
/// replace the real one. One that never can be here (another client's draft, encrypted to a
/// certificate this account doesn't have, an algorithm it doesn't do, or over the size limit)
/// opens as it is, with its `smime.p7m` attached and encryption off.
pub(crate) fn fields_from_smime_copy(
    store: &Store,
    account: AccountId,
    keys: Option<SmimeAccess<'_>>,
    raw: &[u8],
    from: &str,
    now: i64,
) -> Result<Option<DraftFields>, DraftError> {
    match open_smime(store, account, keys, raw, from, now) {
        SmimeOpen::NotSmime => Ok(None),
        // Decrypted to nothing readable (an inner layer that doesn't parse): an empty draft must
        // never replace the real message (#2433 review), so it stays as it is.
        SmimeOpen::Opened {
            content: None,
            encrypted: true,
        } => Err(DraftError::Locked),
        SmimeOpen::Opened { content, encrypted } => {
            let mut fields = fields_of(raw);
            if let Some(content) = content {
                apply_content(&mut fields, &content);
            }
            if encrypted {
                fields.security.encrypt = true;
                fields.security.scheme = SecurityScheme::Smime;
            }
            Ok(Some(fields))
        }
        SmimeOpen::Closed {
            encrypted: true,
            transient: true,
        } => Err(DraftError::Locked),
        SmimeOpen::Closed { .. } => Ok(Some(fields_of(raw))),
    }
}

/// The address of `raw`'s first From, or empty.
pub(crate) fn from_address(raw: &[u8]) -> String {
    parse_message(raw)
        .ok()
        .and_then(|p| p.from.into_iter().next())
        .map(|a| a.email)
        .unwrap_or_default()
}
