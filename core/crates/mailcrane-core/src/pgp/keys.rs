//! Managing the user's own keys (#2030): the account's screen-lock setting and its re-wrap, the
//! locked secret export, the dry run of [`super::remove_unusable_secret_keys`], and generating a key
//! for one of the account's addresses.

use std::collections::BTreeMap;

use mailcrane_pgp::{ParsedKey, SecretKeyMaterial};
use mailcrane_store::{AccountId, Store, StoreError, WrappedPrivate};
use zeroize::Zeroizing;

use super::{PgpError, SECRET_LABEL};
use crate::compose::identity::identity_covers;
use crate::secret_at_rest::{self, KeyState, KeyWrap, WrapError, WrapPolicy, Wrapped};

/// The longest display name [`generate_for_address`] puts in a user id, in characters.
pub const MAX_KEY_NAME_CHARS: usize = 100;

/// The policy the account's secret keys are wrapped under: [`WrapPolicy::ScreenLock`] when its
/// setting is on. [`PgpError::NotFound`] for an unknown account.
pub fn policy_for(store: &Store, account: AccountId) -> Result<WrapPolicy, PgpError> {
    match store.pgp_require_screen_lock(account)? {
        Some(true) => Ok(WrapPolicy::ScreenLock),
        Some(false) => Ok(WrapPolicy::Plain),
        None => Err(PgpError::NotFound),
    }
}

/// Turns the account's screen-lock setting on or off, re-wrapping its secret keys under the new
/// policy. All or nothing: every key is unwrapped, wrapped again and checked first, then the new
/// blobs and the setting are written in one transaction, so any error (the user cancelled the
/// screen-lock prompt, a platform failure, a damaged row) leaves every blob and the setting as they
/// were. Safe to repeat. With no key to re-wrap it only saves the setting and asks the platform
/// nothing, so it never raises a prompt.
///
/// Keys whose account was removed and other accounts' keys are never touched. The old policy's
/// platform key isn't deleted: another account may use it, and deleting can't be undone.
pub fn set_screen_lock(
    store: &Store,
    kw: &dyn KeyWrap,
    account: AccountId,
    require: bool,
) -> Result<(), PgpError> {
    // Unknown account: NotFound before anything else.
    policy_for(store, account)?;
    let target = if require {
        WrapPolicy::ScreenLock
    } else {
        WrapPolicy::Plain
    };
    for _ in 0..super::RACE_ATTEMPTS {
        if try_set_screen_lock(store, kw, account, require, target)? {
            return Ok(());
        }
    }
    Err(super::raced())
}

/// One attempt of [`set_screen_lock`]: `false` when a key of the account was added, changed or
/// had its secret cleared while it worked (an import, a generate or the removal running at the
/// same time), with nothing written; [`PgpError::NotFound`] when the account was removed meanwhile.
fn try_set_screen_lock(
    store: &Store,
    kw: &dyn KeyWrap,
    account: AccountId,
    require: bool,
    target: WrapPolicy,
) -> Result<bool, PgpError> {
    let mut rows = Vec::new();
    for row in store.pgp_wrapped_keys_of(account)? {
        let Some(wrapped) = row.wrapped else {
            continue;
        };
        // An unknown code is damage: refuse before the platform is asked anything.
        let policy = WrapPolicy::from_code(wrapped.policy).ok_or(PgpError::SecretDamaged)?;
        if policy != target {
            rows.push((row.fingerprint, policy, wrapped));
        }
    }
    let wrapped_rows_exist = rows.is_empty() || store.pgp_wrapped_under(target.code())?;
    // Each re-wrapped key: the blob it replaces, and the new one.
    let mut rewrapped = BTreeMap::new();
    for (fingerprint, policy, wrapped) in rows {
        let id = fingerprint.as_bytes();
        let old = Wrapped {
            nonce: wrapped.nonce.clone(),
            ciphertext: wrapped.ciphertext.clone(),
        };
        // One plaintext at a time, zeroed at the end of each iteration.
        let plain = secret_at_rest::unwrap_secret(kw, policy, SECRET_LABEL, id, &old)?;
        let new =
            secret_at_rest::wrap_secret(kw, target, SECRET_LABEL, id, &plain, wrapped_rows_exist)?;
        drop(plain);
        // A wrapper that returned garbage mustn't replace a good blob.
        let check = secret_at_rest::unwrap_secret(kw, target, SECRET_LABEL, id, &new)?;
        let check = SecretKeyMaterial::from_unwrapped(check).map_err(|_| PgpError::Platform)?;
        if check.info().fingerprint != fingerprint {
            return Err(PgpError::Platform);
        }
        let new = WrappedPrivate {
            ciphertext: new.ciphertext,
            nonce: new.nonce,
            policy: target.code(),
        };
        rewrapped.insert(fingerprint, (wrapped, new));
    }
    let outcome = store.in_transaction(|tx| {
        if tx.pgp_require_screen_lock(account)?.is_none() {
            // Removed meanwhile: its keys have no account now, and nothing is written.
            return Ok(Commit::Gone);
        }
        // Each re-wrapped key still holds the blob it was made from, under this account: a secret
        // cleared meanwhile ("Remove unusable secret keys") or a key that changed hands must not
        // be written back (#2030 review).
        for (fingerprint, (old, _)) in &rewrapped {
            let still = tx.pgp_key(fingerprint)?.is_some_and(|row| {
                row.account == Some(account) && row.wrapped.as_ref() == Some(old)
            });
            if !still {
                return Ok(Commit::Raced);
            }
        }
        // Every other key of the account is already under the target; otherwise one arrived or
        // changed meanwhile: start again.
        for row in tx.pgp_wrapped_keys_of(account)? {
            let Some(stored) = row.wrapped else {
                continue;
            };
            if !rewrapped.contains_key(&row.fingerprint) && stored.policy != target.code() {
                return Ok(Commit::Raced);
            }
        }
        // Checked above in this transaction, so a `false` here is a lost race all the same: the
        // error rolls back what was written before it.
        for (fingerprint, (_, new)) in &rewrapped {
            if !tx.set_pgp_wrapped_private(fingerprint, new)? {
                return Err(lost_race());
            }
        }
        if !tx.set_pgp_require_screen_lock(account, require)? {
            return Err(lost_race());
        }
        Ok(Commit::Done)
    });
    match outcome {
        Ok(Commit::Done) => Ok(true),
        Ok(Commit::Raced) => Ok(false),
        Ok(Commit::Gone) => Err(PgpError::NotFound),
        Err(StoreError::Invalid { field }) if field == LOST_RACE => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// How the commit of [`try_set_screen_lock`] ended.
enum Commit {
    /// Written.
    Done,
    /// A key changed meanwhile; nothing written.
    Raced,
    /// The account was removed meanwhile; nothing written.
    Gone,
}

/// The `field` of the error that rolls back a commit which lost its race half-way.
const LOST_RACE: &str = "pgp_rewrap_lost_race";

fn lost_race() -> StoreError {
    StoreError::Invalid { field: LOST_RACE }
}

/// The user's secret key, locked with `passphrase` and ASCII-armored, for a backup or another
/// device. The key is unwrapped in memory only (so a key under the screen-lock policy needs the
/// user present: [`PgpError::AuthenticationRequired`]). [`PgpError::NotFound`] for a key with no
/// secret part. The passphrase is checked (empty, under 8 or over 1024 bytes are refused) before
/// the key is unwrapped.
pub fn export_secret(
    store: &Store,
    kw: &dyn KeyWrap,
    fingerprint: &str,
    passphrase: &[u8],
) -> Result<Zeroizing<Vec<u8>>, PgpError> {
    mailcrane_pgp::check_new_passphrase(passphrase)?;
    let secret = super::secret_key(store, kw, fingerprint)?;
    Ok(mailcrane_pgp::export_secret_locked(&secret, passphrase)?)
}

/// How many secret keys [`super::remove_unusable_secret_keys`] would clear now: the same question to
/// the platform, once per policy, and no unwrap, so no screen-lock prompt.
pub fn unusable_secret_key_count(store: &Store, kw: &dyn KeyWrap) -> Result<usize, PgpError> {
    let mut gone: BTreeMap<i64, bool> = BTreeMap::new();
    let mut count = 0;
    for row in store.pgp_keys()? {
        let Some(wrapped) = &row.wrapped else {
            continue;
        };
        // An unknown code: damage the removal clears too, without asking the platform.
        let unusable = match WrapPolicy::from_code(wrapped.policy) {
            Some(policy) => *gone
                .entry(wrapped.policy)
                .or_insert_with(|| policy_unusable(kw, policy)),
            None => true,
        };
        if unusable {
            count += 1;
        }
    }
    Ok(count)
}

/// Every key in `input` (armored or binary, a keyring is fine), parsed and checked but not stored,
/// so the user sees what an import would add. Secret parts are not unlocked: what is shown comes
/// from the public part, so no passphrase is needed.
pub fn preview(input: &[u8]) -> Result<Vec<ParsedKey>, PgpError> {
    Ok(mailcrane_pgp::parse_keys(input)?)
}

/// Whether the policy's platform key is missing or invalidated, so what it wrapped is lost.
pub fn policy_unusable(kw: &dyn KeyWrap, policy: WrapPolicy) -> bool {
    matches!(
        kw.key_state(policy),
        Ok(KeyState::Missing) | Err(WrapError::Invalidated)
    )
}

/// Makes a key for `address`, which must be the account's own address or one its identities may
/// send from (ignoring case; [`PgpError::UnknownAddress`] otherwise), wrapped under the account's
/// policy. The user id is built here, never taken from the app: `Name <address>`, the name without
/// control characters, invisible characters or angle brackets and cut to [`MAX_KEY_NAME_CHARS`];
/// the bare address when no name is left. Returns the fingerprint.
pub fn generate_for_address(
    store: &Store,
    kw: &dyn KeyWrap,
    account: AccountId,
    address: &str,
    display_name: &str,
    now: i64,
) -> Result<String, PgpError> {
    let own = store
        .get_account(account)?
        .ok_or(PgpError::NotFound)?
        .details
        .email;
    let policy = policy_for(store, account)?;
    let address = account_address(store, account, &own, address)?;
    let user_id = user_id_for(display_name, &address);
    super::generate(store, kw, &user_id, Some(account), policy, now)
}

/// The account's spelling of `address` when it is the account's own or an identity's exact
/// address; the address as given (trimmed) when a wildcard identity covers it and it holds one
/// `@`, no `@` lookalike and no invisible character or line or paragraph separator.
fn account_address(
    store: &Store,
    account: AccountId,
    own: &str,
    address: &str,
) -> Result<String, PgpError> {
    // Exact: no trimming, so stray whitespace or a newline from the app is refused, not mended.
    if address.is_empty()
        || address
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '<' || c == '>')
    {
        return Err(PgpError::UnknownAddress);
    }
    if own.eq_ignore_ascii_case(address) {
        return Ok(own.to_string());
    }
    let identities = store.jmap_identities(account)?;
    if let Some(exact) = identities
        .iter()
        .find(|i| i.email.eq_ignore_ascii_case(address))
    {
        return Ok(exact.email.clone());
    }
    // A wildcard keeps the app's spelling, so its local part must be one the person sees: no
    // invisible character, no line or paragraph separator, no second `@` and no `@` lookalike
    // (fullwidth U+FF20, small U+FE6B) (#2487).
    let hidden = address.chars().any(|c| {
        mailcrane_mime::is_invisible(c)
            || matches!(c, '\u{2028}' | '\u{2029}' | '\u{fe6b}' | '\u{ff20}')
    });
    if !hidden
        && address.matches('@').count() == 1
        && identities
            .iter()
            .any(|i| identity_covers(&i.email, address))
    {
        return Ok(address.to_string());
    }
    Err(PgpError::UnknownAddress)
}

/// `Name <address>`, or the bare address when the cleaned name is empty. The name drops control
/// characters, angle brackets and everything the core calls invisible
/// ([`mailcrane_mime::is_invisible`], the one shared list, #2387): zero-width characters, variation
/// selectors, tag characters, blank letters and the bidi controls (U+061C, U+200E/200F,
/// U+202A..202E, U+2066..2069, all default-ignorable). It also drops the line and paragraph
/// separators U+2028/2029, which that list leaves out. A name holding them could show another name
/// than the one stored (a spoofing aid). The filter runs in one pass over the original, before
/// the trim and the cut at [`MAX_KEY_NAME_CHARS`], so the cut counts the characters kept.
fn user_id_for(display_name: &str, address: &str) -> String {
    let cleaned: String = display_name
        .chars()
        .filter(|&c| {
            !c.is_control()
                && !mailcrane_mime::is_invisible(c)
                && c != '\u{2028}'
                && c != '\u{2029}'
                && c != '<'
                && c != '>'
        })
        .collect();
    let name: String = cleaned.trim().chars().take(MAX_KEY_NAME_CHARS).collect();
    let name = name.trim_end();
    if name.is_empty() {
        address.to_string()
    } else {
        format!("{name} <{address}>")
    }
}

/// The lower-case address a user id names (inside its last `<…>`, or the whole user id when it is
/// a bare address), as the key lookup for sending matches it; `None` without one.
pub fn user_id_address(user_id: &[u8]) -> Option<String> {
    super::open::user_id_address(user_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_user_id_is_name_and_address_or_the_bare_address() {
        assert_eq!(
            user_id_for("Ann Example", "ann@example.org"),
            "Ann Example <ann@example.org>"
        );
        assert_eq!(user_id_for("", "ann@example.org"), "ann@example.org");
        assert_eq!(
            user_id_for(
                "An\u{202E}n\u{200B}\u{2066} Ex\u{2028}ample\u{FEFF}",
                "ann@example.org"
            ),
            "Ann Example <ann@example.org>"
        );
        assert_eq!(
            user_id_for("\u{200F}\u{202A}", "ann@example.org"),
            "ann@example.org"
        );
        assert_eq!(user_id_for("  \n\0 ", "ann@example.org"), "ann@example.org");
        assert_eq!(user_id_for("<>", "ann@example.org"), "ann@example.org");
    }

    #[test]
    fn a_name_loses_brackets_and_control_characters() {
        assert_eq!(
            user_id_for("Eve <eve@example.net>\nX\0Y", "ann@example.org"),
            "Eve eve@example.netXY <ann@example.org>"
        );
    }

    #[test]
    fn a_long_name_is_cut_by_characters_not_bytes() {
        let long = "é".repeat(10_000);
        let uid = user_id_for(&long, "ann@example.org");
        assert_eq!(
            uid,
            format!("{} <ann@example.org>", "é".repeat(MAX_KEY_NAME_CHARS))
        );
        assert_eq!(
            user_id_for("Zoë Ünal", "ann@example.org"),
            "Zoë Ünal <ann@example.org>"
        );
    }

    /// One character of each invisible class (#2387): variation selectors, tags, the Hangul and
    /// Braille blanks, U+034F, U+17B4, Mongolian selectors, unassigned default-ignorables, musical
    /// format controls, interlinear annotation, the line and paragraph separators and the bidi
    /// controls the old list held.
    const INVISIBLE: &[char] = &[
        '\u{FE0F}',
        '\u{FE00}',
        '\u{E0001}',
        '\u{E0020}',
        '\u{E0100}',
        '\u{034F}',
        '\u{17B4}',
        '\u{115F}',
        '\u{3164}',
        '\u{FFA0}',
        '\u{180B}',
        '\u{180E}',
        '\u{2065}',
        '\u{FFF0}',
        '\u{1D173}',
        '\u{FFFA}',
        '\u{2800}',
        '\u{2028}',
        '\u{2029}',
        '\u{00AD}',
        '\u{200B}',
        '\u{200C}',
        '\u{200D}',
        '\u{200E}',
        '\u{200F}',
        '\u{202A}',
        '\u{202B}',
        '\u{202C}',
        '\u{202D}',
        '\u{202E}',
        '\u{2066}',
        '\u{2067}',
        '\u{2068}',
        '\u{2069}',
        '\u{FEFF}',
        '\u{061C}',
    ];

    #[test]
    fn every_invisible_class_is_dropped_from_the_name() {
        for &c in INVISIBLE {
            for name in [
                format!("{c}Ann Example"),
                format!("An{c}n Example"),
                format!("Ann{c} Example"),
                format!("Ann Example{c}"),
            ] {
                assert_eq!(
                    user_id_for(&name, "ann@example.org"),
                    "Ann Example <ann@example.org>",
                    "U+{:04X}",
                    c as u32
                );
            }
        }
        let only: String = INVISIBLE.iter().collect();
        assert_eq!(user_id_for(&only, "ann@example.org"), "ann@example.org");
        assert_eq!(
            user_id_for("Ann \u{200B}", "ann@example.org"),
            "Ann <ann@example.org>"
        );
        // One pass over the original: a hidden character between brackets can't rebuild one.
        assert_eq!(
            user_id_for("Eve <\u{200B}evil@x\u{E0020}>", "ann@example.org"),
            "Eve evil@x <ann@example.org>"
        );
    }

    #[test]
    fn visible_text_is_kept() {
        for name in [
            "Zoë Ünal",
            "山田 太郎",
            "שרה כהן",
            "سارة أحمد",
            "Zoe\u{0301} Example",
        ] {
            assert_eq!(
                user_id_for(name, "ann@example.org"),
                format!("{name} <ann@example.org>")
            );
        }
        // The joiner inside an emoji sequence is dropped, as the old list did; an emoji's own
        // variation selector too: a user id is compared byte for byte, not only shown.
        assert_eq!(
            user_id_for("Ann \u{1F469}\u{200D}\u{1F4BB}", "ann@example.org"),
            "Ann \u{1F469}\u{1F4BB} <ann@example.org>"
        );
        assert_eq!(
            user_id_for("Ann \u{2764}\u{FE0F}", "ann@example.org"),
            "Ann \u{2764} <ann@example.org>"
        );
    }

    #[test]
    fn the_cut_counts_characters_left_after_the_filter() {
        let name = format!("{}Ann", "\u{200B}".repeat(10_000));
        assert_eq!(
            user_id_for(&name, "ann@example.org"),
            "Ann <ann@example.org>"
        );
    }

    /// Guard against a second list drifting from the shared one: across every code point, the
    /// name drops exactly what `mailcrane_mime::is_invisible` calls invisible, plus the line and
    /// paragraph separators, control characters and angle brackets.
    #[test]
    fn the_user_id_drops_exactly_the_shared_invisible_set() {
        for c in (0..=0x10FFFF_u32).filter_map(char::from_u32) {
            let dropped = mailcrane_mime::is_invisible(c)
                || c == '\u{2028}'
                || c == '\u{2029}'
                || c.is_control()
                || c == '<'
                || c == '>';
            let expected = if dropped {
                "AB <ann@example.org>".to_string()
            } else {
                format!("A{c}B <ann@example.org>")
            };
            assert_eq!(
                user_id_for(&format!("A{c}B"), "ann@example.org"),
                expected,
                "U+{:04X}",
                c as u32
            );
        }
    }
}
