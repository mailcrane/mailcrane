//! Per-account settings for the apps: the signature (M2-10) and the
//! marker colour (M4-20).

use mailcrane_core::account::display_name::{self, DisplayNameError};
use mailcrane_core::compose::recipient_check::{self, OwnDomainsError, RecipientChecks};
use mailcrane_core::compose::signature;
use mailcrane_store::{
    is_valid_authserv_id, AccountId, SaveSentCopy, SignatureSetting, Store, ACCOUNT_COLOR_COUNT,
    MAX_SIGNATURE_BYTES,
};

/// An account's signature, as the settings screen edits it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AccountSignature {
    /// Plain text; may be empty.
    pub text: String,
    /// Whether it's added to new messages, replies and forwards.
    pub enabled: bool,
}

/// Why a setting couldn't be read or saved.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum SettingsFailure {
    /// The account doesn't exist.
    #[error("account not found")]
    NotFound,
    /// The signature is longer than the limit (10 KiB).
    #[error("signature too long")]
    TooLong,
    /// The local database failed.
    #[error("storage failure")]
    Storage,
    /// The colour is not one of the 8 marker colours.
    #[error("no such colour")]
    InvalidColor,
    /// The provider's authentication server name isn't a host name.
    #[error("not a server name")]
    InvalidAuthservId,
    /// The sender name has a line break or another control character
    /// (#1284), or a bidi override, embedding or isolate, or RLM or ALM in a
    /// name with no right-to-left letter (#1775).
    #[error("the name has control or bidi override characters")]
    InvalidName,
    /// The sender name is longer than 256 characters (#1284).
    #[error("the name is too long")]
    NameTooLong,
    /// An own domain isn't a domain name (#3020).
    #[error("not a domain name")]
    InvalidDomain,
    /// More own domains than the limit (100, #3020).
    #[error("too many domains")]
    TooManyDomains,
}

/// Whether to save sent messages to the Sent folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SaveSentSetting {
    /// Yes, unless the server does it itself (Gmail, Microsoft).
    Automatic,
    /// Always.
    On,
    /// Never.
    Off,
}

/// The account's "Save sent messages to the Sent folder" setting.
#[uniffi::export]
pub fn get_save_sent(db_path: String, account_id: i64) -> Result<SaveSentSetting, SettingsFailure> {
    let value = open(&db_path)?
        .save_sent_copy(AccountId(account_id))
        .map_err(|_| SettingsFailure::Storage)?
        .ok_or(SettingsFailure::NotFound)?;
    Ok(match value {
        SaveSentCopy::Auto => SaveSentSetting::Automatic,
        SaveSentCopy::Always => SaveSentSetting::On,
        SaveSentCopy::Never => SaveSentSetting::Off,
    })
}

/// Changes the account's "Save sent messages to the Sent folder" setting.
#[uniffi::export]
pub fn set_save_sent(
    db_path: String,
    account_id: i64,
    setting: SaveSentSetting,
) -> Result<(), SettingsFailure> {
    let value = match setting {
        SaveSentSetting::Automatic => SaveSentCopy::Auto,
        SaveSentSetting::On => SaveSentCopy::Always,
        SaveSentSetting::Off => SaveSentCopy::Never,
    };
    if open(&db_path)?
        .set_save_sent_copy(AccountId(account_id), value)
        .map_err(|_| SettingsFailure::Storage)?
    {
        Ok(())
    } else {
        Err(SettingsFailure::NotFound)
    }
}

/// What kind of draft a signature goes into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DraftKind {
    /// A new message: at the end.
    New,
    /// A reply: below the cursor, above the quote.
    Reply,
    /// A forward: above the forwarded message.
    Forward,
}

impl From<DraftKind> for signature::DraftKind {
    fn from(kind: DraftKind) -> Self {
        match kind {
            DraftKind::New => Self::New,
            DraftKind::Reply => Self::Reply,
            DraftKind::Forward => Self::Forward,
        }
    }
}

fn open(db_path: &str) -> Result<Store, SettingsFailure> {
    Store::open(db_path).map_err(|_| SettingsFailure::Storage)
}

/// The account's signature setting.
#[uniffi::export]
pub fn get_signature(
    db_path: String,
    account_id: i64,
) -> Result<AccountSignature, SettingsFailure> {
    let setting = open(&db_path)?
        .get_signature(AccountId(account_id))
        .map_err(|_| SettingsFailure::Storage)?
        .ok_or(SettingsFailure::NotFound)?;
    Ok(AccountSignature {
        text: setting.text,
        enabled: setting.enabled,
    })
}

/// Saves the account's signature setting.
#[uniffi::export]
pub fn set_signature(
    db_path: String,
    account_id: i64,
    signature: AccountSignature,
) -> Result<(), SettingsFailure> {
    if signature.text.len() > MAX_SIGNATURE_BYTES {
        return Err(SettingsFailure::TooLong);
    }
    let saved = open(&db_path)?
        .set_signature(
            AccountId(account_id),
            &SignatureSetting {
                text: signature.text,
                enabled: signature.enabled,
            },
        )
        .map_err(|_| SettingsFailure::Storage)?;
    if saved {
        Ok(())
    } else {
        Err(SettingsFailure::NotFound)
    }
}

/// The signature to put into a draft from this account: its text when it's
/// turned on and not empty, otherwise `None`. A missing account or a
/// database failure also gives `None`; a draft without a signature is fine.
#[uniffi::export]
pub fn signature_for_draft(db_path: String, account_id: i64) -> Option<String> {
    let setting = open(&db_path)
        .ok()?
        .get_signature(AccountId(account_id))
        .ok()??;
    (setting.enabled && !setting.text.trim().is_empty()).then_some(setting.text)
}

/// Adds `signature` to `body` (see the core's `apply_signature`): at the end
/// of a new message, between the cursor line and the quote of a reply or
/// forward. `None` or empty adds nothing.
#[uniffi::export]
pub fn apply_signature(body: String, signature: Option<String>, kind: DraftKind) -> String {
    signature::apply_signature(&body, signature.as_deref(), kind.into())
}

/// Swaps an unedited `old` signature in `body` for `new`, for a change of
/// From account. An edited signature is left alone.
#[uniffi::export]
pub fn swap_signature(
    body: String,
    old: Option<String>,
    new: Option<String>,
    quote_header: Option<String>,
    kind: Option<DraftKind>,
) -> String {
    signature::swap_signature(
        &body,
        old.as_deref(),
        new.as_deref(),
        quote_header.as_deref(),
        kind.map(Into::into),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailcrane_store::{NewAccount, Security};

    fn account(path: &str) -> i64 {
        Store::open(path)
            .expect("store")
            .insert_account(&NewAccount {
                display_name: "Ann".into(),
                email: "ann@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "ann".into(),
            })
            .expect("account")
            .0
    }

    #[test]
    fn signature_round_trips_and_feeds_drafts() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("s.db").to_string_lossy().into_owned();
        let id = account(&path);
        assert_eq!(
            signature_for_draft(path.clone(), id),
            None,
            "empty by default"
        );

        let sig = AccountSignature {
            text: "Ann".into(),
            enabled: true,
        };
        assert_eq!(set_signature(path.clone(), id, sig.clone()), Ok(()));
        assert_eq!(get_signature(path.clone(), id), Ok(sig));
        assert_eq!(
            signature_for_draft(path.clone(), id).as_deref(),
            Some("Ann")
        );

        let off = AccountSignature {
            text: "Ann".into(),
            enabled: false,
        };
        assert_eq!(set_signature(path.clone(), id, off), Ok(()));
        assert_eq!(signature_for_draft(path.clone(), id), None, "turned off");

        assert_eq!(
            get_signature(path.clone(), 99),
            Err(SettingsFailure::NotFound)
        );
        assert_eq!(
            set_signature(
                path.clone(),
                id,
                AccountSignature {
                    text: "x".repeat(MAX_SIGNATURE_BYTES + 1),
                    enabled: true
                }
            ),
            Err(SettingsFailure::TooLong)
        );
        assert_eq!(
            set_signature(
                path,
                99,
                AccountSignature {
                    text: String::new(),
                    enabled: true
                }
            ),
            Err(SettingsFailure::NotFound)
        );
    }

    #[test]
    fn save_sent_setting_round_trips() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("s.db").to_string_lossy().into_owned();
        let id = account(&path);
        assert_eq!(
            get_save_sent(path.clone(), id),
            Ok(SaveSentSetting::Automatic)
        );
        for setting in [
            SaveSentSetting::Off,
            SaveSentSetting::On,
            SaveSentSetting::Automatic,
        ] {
            assert_eq!(set_save_sent(path.clone(), id, setting), Ok(()));
            assert_eq!(get_save_sent(path.clone(), id), Ok(setting));
        }
        assert_eq!(
            get_save_sent(path.clone(), 99),
            Err(SettingsFailure::NotFound)
        );
        assert_eq!(
            set_save_sent(path, 99, SaveSentSetting::On),
            Err(SettingsFailure::NotFound)
        );
    }

    #[test]
    fn apply_and_swap_delegate_to_the_core() {
        let body = apply_signature("Hi".into(), Some("Ann".into()), DraftKind::New);
        assert_eq!(body, "Hi\n\n-- \nAnn");
        assert_eq!(
            swap_signature(body, Some("Ann".into()), Some("Bob".into()), None, None),
            "Hi\n\n-- \nBob"
        );
    }
}

/// The colour the user chose for the account's marker (0–7), or `None` when
/// it is automatic (see [`crate::messages::account_color`]).
#[uniffi::export]
pub fn get_account_color(db_path: String, account_id: i64) -> Result<Option<u32>, SettingsFailure> {
    let store = open(&db_path)?;
    let id = AccountId(account_id);
    if store
        .get_account(id)
        .map_err(|_| SettingsFailure::Storage)?
        .is_none()
    {
        return Err(SettingsFailure::NotFound);
    }
    store
        .get_account_color(id)
        .map_err(|_| SettingsFailure::Storage)
}

/// Chooses the account's marker colour (0–7), or `None` to go back to the
/// automatic one. Anything else is refused and nothing changes.
#[uniffi::export]
pub fn set_account_color(
    db_path: String,
    account_id: i64,
    color: Option<u32>,
) -> Result<(), SettingsFailure> {
    if color.is_some_and(|c| c >= ACCOUNT_COLOR_COUNT) {
        return Err(SettingsFailure::InvalidColor);
    }
    let saved = open(&db_path)?
        .set_account_color(AccountId(account_id), color)
        .map_err(|_| SettingsFailure::Storage)?;
    if saved {
        Ok(())
    } else {
        Err(SettingsFailure::NotFound)
    }
}

/// The authentication server name the user said their provider writes
/// (M5-08), or `None` when it is unset.
#[uniffi::export]
pub fn get_provider_authserv_id(
    db_path: String,
    account_id: i64,
) -> Result<Option<String>, SettingsFailure> {
    let store = open(&db_path)?;
    let id = AccountId(account_id);
    if store
        .get_account(id)
        .map_err(|_| SettingsFailure::Storage)?
        .is_none()
    {
        return Err(SettingsFailure::NotFound);
    }
    store
        .get_provider_authserv_id(id)
        .map_err(|_| SettingsFailure::Storage)
}

/// Saves the provider's authentication server name as the user typed it.
/// Surrounding spaces and a trailing dot are dropped and it is lowercased;
/// empty clears the setting. Anything that isn't a host name with a dot is
/// refused with `InvalidAuthservId` and nothing changes. Returns the value
/// saved, to show back.
#[uniffi::export]
pub fn set_provider_authserv_id(
    db_path: String,
    account_id: i64,
    value: String,
) -> Result<Option<String>, SettingsFailure> {
    let cleaned = value.trim().trim_end_matches('.').to_ascii_lowercase();
    let cleaned = (!cleaned.is_empty()).then_some(cleaned);
    if cleaned.as_deref().is_some_and(|c| !is_valid_authserv_id(c)) {
        return Err(SettingsFailure::InvalidAuthservId);
    }
    let saved = open(&db_path)?
        .set_provider_authserv_id(AccountId(account_id), cleaned.as_deref())
        .map_err(|_| SettingsFailure::Storage)?;
    if saved {
        Ok(cleaned)
    } else {
        Err(SettingsFailure::NotFound)
    }
}

/// An account's recipient checks in Compose (#3020), as Settings shows them.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RecipientCheckSettings {
    /// The account's own domains, as the user reads them (`bücher.example`,
    /// not its A-labels). Empty: the outside note is off for the account.
    pub own_domains: Vec<String>,
    /// True while the user hasn't edited the list: it is then the address's
    /// domain, or none for a free-mail address.
    pub own_domains_default: bool,
    /// Whether Compose notes recipients outside the own domains.
    pub outside_note: bool,
    /// Reply all to this many people or more asks first; 0 never asks.
    pub reply_all_threshold: u32,
}

impl From<RecipientChecks> for RecipientCheckSettings {
    fn from(c: RecipientChecks) -> Self {
        Self {
            own_domains: c
                .own_domains
                .iter()
                .map(|d| display_own_domain(d))
                .collect(),
            own_domains_default: c.own_domains_default,
            outside_note: c.outside_note,
            reply_all_threshold: c.reply_all_threshold,
        }
    }
}

/// An own domain as the user reads it: its U-labels, but only when they
/// clean back to the same stored A-labels. The app sends the list back on
/// every add or remove, so a form that doesn't round-trip (a ZWJ after a
/// virama is valid IDNA but refused as invisible when typed) would make every
/// later edit fail; such a domain is shown as its A-labels instead.
fn display_own_domain(stored: &str) -> String {
    let unicode = url::quirks::domain_to_unicode(stored);
    if recipient_check::normalize_own_domain(&unicode).as_deref() == Some(stored) {
        unicode
    } else {
        stored.to_owned()
    }
}

/// The account's recipient checks (#3020).
#[uniffi::export]
pub fn get_recipient_checks(
    db_path: String,
    account_id: i64,
) -> Result<RecipientCheckSettings, SettingsFailure> {
    recipient_check::recipient_checks(&open(&db_path)?, AccountId(account_id))
        .map_err(|_| SettingsFailure::Storage)?
        .map(Into::into)
        .ok_or(SettingsFailure::NotFound)
}

/// A domain as the user typed it for the own-domain list, cleaned (a leading
/// `@` or `*.` and a trailing dot dropped, lower case), as the user reads it;
/// `None` when it isn't a domain name. For the add field, before saving.
#[uniffi::export]
pub fn clean_own_domain(input: String) -> Option<String> {
    recipient_check::normalize_own_domain(&input).map(|d| display_own_domain(&d))
}

/// Saves the account's own-domain list, each entry cleaned and duplicates
/// dropped; `None` goes back to the default. Refused with `InvalidDomain`
/// or `TooManyDomains`, changing nothing. Returns the settings as saved.
#[uniffi::export]
pub fn set_own_domains(
    db_path: String,
    account_id: i64,
    domains: Option<Vec<String>>,
) -> Result<RecipientCheckSettings, SettingsFailure> {
    recipient_check::set_own_domains(&open(&db_path)?, AccountId(account_id), domains.as_deref())
        .map(Into::into)
        .map_err(|e| match e {
            OwnDomainsError::NotADomain(_) => SettingsFailure::InvalidDomain,
            OwnDomainsError::TooMany => SettingsFailure::TooManyDomains,
            OwnDomainsError::NotFound => SettingsFailure::NotFound,
            OwnDomainsError::Storage => SettingsFailure::Storage,
        })
}

/// Turns Compose's outside-recipient note on or off for the account.
#[uniffi::export]
pub fn set_outside_note(db_path: String, account_id: i64, on: bool) -> Result<(), SettingsFailure> {
    open(&db_path)?
        .set_outside_note(AccountId(account_id), on)
        .map_err(|_| SettingsFailure::Storage)?
        .then_some(())
        .ok_or(SettingsFailure::NotFound)
}

/// Sets how many people a Reply all reaches before it asks; 0 never asks.
/// Above 1,000 is saved as 1,000.
#[uniffi::export]
pub fn set_reply_all_threshold(
    db_path: String,
    account_id: i64,
    threshold: u32,
) -> Result<(), SettingsFailure> {
    open(&db_path)?
        .set_reply_all_threshold(
            AccountId(account_id),
            threshold.min(mailcrane_store::MAX_REPLY_ALL_THRESHOLD),
        )
        .map_err(|_| SettingsFailure::Storage)?
        .then_some(())
        .ok_or(SettingsFailure::NotFound)
}

#[cfg(test)]
mod recipient_check_tests {
    use super::*;
    use mailcrane_store::{NewAccount, Security};

    fn account(path: &str, email: &str) -> i64 {
        Store::open(path)
            .expect("store")
            .insert_account(&NewAccount {
                display_name: "Ann".into(),
                email: email.into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "ann".into(),
            })
            .expect("account")
            .0
    }

    #[test]
    fn recipient_checks_read_save_and_refuse() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("s.db").to_string_lossy().into_owned();
        let id = account(&path, "ann@corp.example");
        assert_eq!(
            get_recipient_checks(path.clone(), id),
            Ok(RecipientCheckSettings {
                own_domains: vec!["corp.example".into()],
                own_domains_default: true,
                outside_note: true,
                reply_all_threshold: 10,
            })
        );
        let saved = set_own_domains(
            path.clone(),
            id,
            Some(vec!["corp.example".into(), "xn--bcher-kva.example".into()]),
        )
        .expect("saved");
        // Shown as the user reads it.
        assert_eq!(saved.own_domains, ["corp.example", "bücher.example"]);
        assert!(!saved.own_domains_default);
        assert_eq!(
            set_own_domains(path.clone(), id, Some(vec!["a b".into()])),
            Err(SettingsFailure::InvalidDomain)
        );
        let many = (0..=100).map(|i| format!("d{i}.example")).collect();
        assert_eq!(
            set_own_domains(path.clone(), id, Some(many)),
            Err(SettingsFailure::TooManyDomains)
        );
        assert_eq!(set_outside_note(path.clone(), id, false), Ok(()));
        assert_eq!(set_reply_all_threshold(path.clone(), id, 5000), Ok(()));
        let now = get_recipient_checks(path.clone(), id).expect("read");
        assert_eq!(now.own_domains, ["corp.example", "bücher.example"]);
        assert!(!now.outside_note);
        assert_eq!(now.reply_all_threshold, 1000);
        assert_eq!(
            set_own_domains(path.clone(), id, None).map(|s| s.own_domains_default),
            Ok(true)
        );
        assert_eq!(
            get_recipient_checks(path.clone(), 999),
            Err(SettingsFailure::NotFound)
        );
        assert_eq!(
            set_outside_note(path.clone(), 999, true),
            Err(SettingsFailure::NotFound)
        );
        assert_eq!(
            set_reply_all_threshold(path, 999, 1),
            Err(SettingsFailure::NotFound)
        );
        assert_eq!(
            clean_own_domain(" @Bücher.Example. ".into()).as_deref(),
            Some("bücher.example")
        );
        assert_eq!(clean_own_domain("ann@corp.example".into()), None);
    }

    /// A ZWJ after a virama is a valid IDN label, but typed as U-labels it is
    /// refused as invisible. Shown that way, the list the app sends back on the
    /// next edit would fail every save (#3130 review), so it stays an A-label.
    #[test]
    fn a_domain_whose_u_labels_do_not_clean_back_is_shown_as_its_a_label() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("s.db").to_string_lossy().into_owned();
        let id = account(&path, "ann@corp.example");
        // क्\u{200d}ष.example
        let joiner = "xn--11b2ezcw70k.example";
        assert_eq!(clean_own_domain(joiner.into()).as_deref(), Some(joiner));
        let saved = set_own_domains(path.clone(), id, Some(vec![joiner.into()])).expect("saves");
        assert_eq!(saved.own_domains, [joiner]);
        // The next edit sends the shown list back, plus one more.
        let mut next = saved.own_domains.clone();
        next.push("corp.example".into());
        let again = set_own_domains(path, id, Some(next)).expect("still saves");
        assert_eq!(again.own_domains, [joiner, "corp.example"]);
    }

    /// Compose passes the list as Settings shows it (U-labels); the check
    /// compares A-labels, so both forms match.
    #[test]
    fn compose_takes_the_shown_domains() {
        use crate::compose::compose_outside_recipients;
        let own = vec!["bücher.example".to_owned(), "not a domain".to_owned()];
        assert_eq!(
            compose_outside_recipients(
                own.clone(),
                vec!["a@xn--bcher-kva.example".into(), "b@other.example".into()],
                vec!["c@BÜCHER.example".into()],
            ),
            ["b@other.example"]
        );
        assert!(
            compose_outside_recipients(vec![], vec!["b@other.example".into()], vec![]).is_empty()
        );
    }
}

#[cfg(test)]
mod authserv_tests {
    use super::*;
    use mailcrane_store::{NewAccount, Security};

    #[test]
    fn provider_authserv_id_is_cleaned_validated_and_cleared() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("s.db").to_string_lossy().into_owned();
        let id = Store::open(&path)
            .expect("store")
            .insert_account(&NewAccount {
                display_name: "Ann".into(),
                email: "ann@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "ann".into(),
            })
            .expect("account")
            .0;
        assert_eq!(get_provider_authserv_id(path.clone(), id), Ok(None));
        assert_eq!(
            set_provider_authserv_id(path.clone(), id, "  MX2.Example.ORG. ".into()),
            Ok(Some("mx2.example.org".into()))
        );
        assert_eq!(
            get_provider_authserv_id(path.clone(), id),
            Ok(Some("mx2.example.org".into()))
        );
        for bad in ["localhost", "mx 2.example.org", "mx2.example.org;", "a..b"] {
            assert_eq!(
                set_provider_authserv_id(path.clone(), id, bad.into()),
                Err(SettingsFailure::InvalidAuthservId),
                "{bad}"
            );
        }
        assert_eq!(
            get_provider_authserv_id(path.clone(), id),
            Ok(Some("mx2.example.org".into()))
        );
        assert_eq!(
            set_provider_authserv_id(path.clone(), id, "  ".into()),
            Ok(None)
        );
        assert_eq!(get_provider_authserv_id(path.clone(), id), Ok(None));
        assert_eq!(
            set_provider_authserv_id(path.clone(), 999, "mx.example.org".into()),
            Err(SettingsFailure::NotFound)
        );
        assert_eq!(
            get_provider_authserv_id(path, 999),
            Err(SettingsFailure::NotFound)
        );
    }
}

/// Changes the account's sender name, the name in From (#1284): trimmed,
/// and empty sends from the address alone. Returns the name as saved, to
/// show back. Mail already in the outbox keeps the name it was built with.
#[uniffi::export]
pub fn set_account_display_name(
    db_path: String,
    account_id: i64,
    name: String,
) -> Result<String, SettingsFailure> {
    let store = open(&db_path)?;
    display_name::set_display_name(&store, AccountId(account_id), &name).map_err(|e| match e {
        DisplayNameError::InvalidCharacters => SettingsFailure::InvalidName,
        DisplayNameError::TooLong => SettingsFailure::NameTooLong,
        DisplayNameError::NoSuchAccount => SettingsFailure::NotFound,
        DisplayNameError::Storage => SettingsFailure::Storage,
    })
}

#[cfg(test)]
mod display_name_tests {
    use super::*;
    use mailcrane_store::{NewAccount, Security};

    #[test]
    fn the_sender_name_is_saved_trimmed_and_listed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("s.db").to_string_lossy().into_owned();
        let id = Store::open(&path)
            .expect("store")
            .insert_account(&NewAccount {
                display_name: "Ann".into(),
                email: "ann@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "ann".into(),
            })
            .expect("account")
            .0;
        assert_eq!(
            set_account_display_name(path.clone(), id, "  Ann Example ".into()),
            Ok("Ann Example".into())
        );
        let listed = crate::compose::list_accounts(path.clone()).expect("accounts");
        assert_eq!(listed[0].display_name, "Ann Example");

        assert_eq!(
            set_account_display_name(path.clone(), id, "Ann\r\nBcc: x@example.net".into()),
            Err(SettingsFailure::InvalidName)
        );
        assert_eq!(
            set_account_display_name(path.clone(), id, "a".repeat(257)),
            Err(SettingsFailure::NameTooLong)
        );
        assert_eq!(
            set_account_display_name(path.clone(), 999, "Nobody".into()),
            Err(SettingsFailure::NotFound)
        );
        // Refused names changed nothing.
        let listed = crate::compose::list_accounts(path.clone()).expect("accounts");
        assert_eq!(listed[0].display_name, "Ann Example");
        assert_eq!(
            set_account_display_name(path, id, " ".into()),
            Ok(String::new())
        );
    }

    /// #1831: a name stored before #1775 with a bidi override is listed as
    /// From sends it, for the From picker, settings search and Your name, and
    /// the stored row is left as it was.
    #[test]
    fn a_name_stored_with_a_bidi_override_is_listed_without_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("s.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let id = store
            .insert_account(&NewAccount {
                display_name: "Ann".into(),
                email: "ann@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "ann".into(),
            })
            .expect("account");
        let stored = |name: &str| {
            store
                .set_account_display_name(id, name)
                .expect("stored as an older build did");
        };
        let raw = || -> String {
            rusqlite::Connection::open(&path)
                .expect("open")
                .query_row(
                    "SELECT display_name FROM accounts WHERE id = ?1",
                    [id.0],
                    |row| row.get(0),
                )
                .expect("row")
        };
        let listed = || {
            crate::compose::list_accounts(path.clone()).expect("accounts")[0]
                .display_name
                .clone()
        };

        stored("Ann \u{202E}moc");
        assert_eq!(listed(), "Ann moc");
        assert_eq!(raw(), "Ann \u{202E}moc", "no write on read");

        // Nothing visible left: no name, so the address shows alone.
        stored("\u{200F}\u{2066}");
        assert_eq!(listed(), "");
        stored("\u{202E}");
        assert_eq!(listed(), "");

        // A Hebrew name keeps its RLM.
        stored("\u{05E9}\u{05DC}\u{05D5}\u{05DD}\u{200F}");
        assert_eq!(listed(), "\u{05E9}\u{05DC}\u{05D5}\u{05DD}\u{200F}");
    }
}
