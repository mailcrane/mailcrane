//! Which scheme protects a message (#668): one compose control serves OpenPGP and S/MIME.
//!
//! The rule: S/MIME when the account has a usable certificate of its own that signs for the
//! sender's address (with its key in the keystore) **and**, when encrypting, an own RSA one to
//! encrypt the sender's copy to (From's, else the account's) and a usable one for every
//! recipient; otherwise OpenPGP when the Autocrypt recommendation (#528) allows encrypting;
//! otherwise none, with the reason. Signing only needs the own signing certificate. A scheme the user set by hand is never
//! replaced here: the send then fails with that scheme's error, never as plaintext.

use mailcrane_smime::SmimeKeyOps;
use mailcrane_store::{AccountId, Store, StoreError};

use super::send::{own_encryption, own_signer, recipient_for, same_address};
use crate::compose::Scheme;
use crate::pgp::autocrypt::Recommendation;

/// What [`choose_scheme`] picked, and why S/MIME was or wasn't.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemeChoice {
    /// The scheme to use; `None` when neither can protect the message as asked.
    pub scheme: Option<Scheme>,
    /// Why.
    pub reason: ChoiceReason,
}

/// Why [`choose_scheme`] chose as it did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChoiceReason {
    /// S/MIME: an own certificate and, when encrypting, one for every recipient.
    SmimeReady,
    /// Not S/MIME: every recipient has a certificate, but the account has none of its own for
    /// the sender's address (or the keystore lost its key).
    NoOwnCertificate,
    /// Not S/MIME: the account has its own, but these recipients (as given, each once) have no
    /// usable certificate.
    RecipientsMissing {
        /// The recipients without one.
        addresses: Vec<String>,
    },
    /// Not S/MIME: neither the account nor every recipient has a certificate.
    NoCommonScheme,
}

/// Chooses the scheme for a message from `from` to `recipients` (To, Cc and Bcc together) that
/// should be signed and, with `encrypt`, encrypted. `autocrypt` is OpenPGP's recommendation for
/// the same recipients (`crate::pgp::autocrypt::recommend`): it allows encrypting unless it is
/// [`Recommendation::Disable`]. A sign-only message with no own S/MIME certificate gets OpenPGP,
/// whose send reports a missing key of its own.
#[allow(clippy::too_many_arguments)]
pub fn choose_scheme(
    store: &Store,
    key_ops: &dyn SmimeKeyOps,
    account: AccountId,
    from: &str,
    recipients: &[&str],
    encrypt: bool,
    autocrypt: Recommendation,
    now: i64,
) -> Result<SchemeChoice, StoreError> {
    // The message is signed either way; encrypting also needs a certificate of its own to encrypt
    // the sender's copy to, From's or the account's, as `protect` picks it.
    let signer = own_signer(store, key_ops, account, from, now)?.is_some();
    let own = signer && (!encrypt || own_encryption(store, key_ops, account, from, now)?.is_some());
    if !encrypt {
        return Ok(if own {
            SchemeChoice {
                scheme: Some(Scheme::Smime),
                reason: ChoiceReason::SmimeReady,
            }
        } else {
            SchemeChoice {
                scheme: Some(Scheme::OpenPgp),
                reason: ChoiceReason::NoOwnCertificate,
            }
        });
    }
    let mut missing: Vec<String> = Vec::new();
    for address in recipients {
        if missing.iter().any(|have| same_address(have, address)) {
            continue;
        }
        if recipient_for(store, account, address, now)?.is_none() {
            missing.push((*address).to_owned());
        }
    }
    let reason = match (own, missing.is_empty()) {
        (true, true) => {
            return Ok(SchemeChoice {
                scheme: Some(Scheme::Smime),
                reason: ChoiceReason::SmimeReady,
            })
        }
        (true, false) => ChoiceReason::RecipientsMissing { addresses: missing },
        (false, true) => ChoiceReason::NoOwnCertificate,
        (false, false) => ChoiceReason::NoCommonScheme,
    };
    let scheme = (autocrypt != Recommendation::Disable).then_some(Scheme::OpenPgp);
    Ok(SchemeChoice { scheme, reason })
}
