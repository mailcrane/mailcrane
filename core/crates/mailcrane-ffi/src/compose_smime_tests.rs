//! Sending with S/MIME through the FFI (#668, part B): the scheme crosses the bridge both ways,
//! the outbox and scheduled sends use the platform's keys through `ForeignSmimeKeys` (#666's fake
//! platform here), a keystore that can't answer is `KeyUnavailable` and never a plaintext send,
//! and `choose_scheme` is exported. Every identity is on example.org; the fixtures are
//! `tests/fixtures/smime/`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use mailcrane_core::pgp::{Encryption, Signature};
use mailcrane_smime::SmimeKeyStore;
use mailcrane_store::{NewAccount, OutboxId, Security};
use mailcrane_testkit::MemoryKeyWrap;

use super::*;
use crate::outbox::{enqueue_protected_core, schedule_protected_core, send_key_wrap, NoKeyWrap};
use crate::smime_keys::tests::{bridge, fixture, not_installed, FakePlatformSmimeKeys};
use crate::smime_keys::SmimeKeysError;

const PASSWORD: &[u8] = b"fixture-password";
const NOW: i64 = 1_800_000_000;
const ALICE: &str = "alice@example.org";
const OSCAR: &str = "oscar@example.org";
const CANARY: &str = "CANARY-668b-ffi-plaintext";

fn account(email: &str) -> NewAccount {
    NewAccount {
        display_name: "Example".into(),
        email: email.into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: email.into(),
    }
}

struct World {
    _dir: tempfile::TempDir,
    db: String,
    store: Store,
    fake: Arc<FakePlatformSmimeKeys>,
    keys: ForeignSmimeKeys,
    account: AccountId,
}

/// alice's account with her own certificate and key (imported through the FFI into the fake
/// platform) and oscar's certificate; the validator trusts the fixtures' CA.
fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("m.db").to_string_lossy().into_owned();
    let store = Store::open(&db).unwrap();
    let account = store.insert_account(&account(ALICE)).unwrap();
    let fake = FakePlatformSmimeKeys::new(vec![fixture("ca.der")]);
    let keys = bridge(&fake);
    crate::smime_certs::import_with(
        &db,
        &keys,
        account.0,
        &fixture("alice-pbes2-aes.p12"),
        PASSWORD,
        true,
        NOW,
    )
    .unwrap();
    mailcrane_core::smime::add_peer_certificate(
        &store,
        account,
        &fixture("oscar-9999.der"),
        None,
        NOW,
    )
    .unwrap();
    World {
        _dir: dir,
        db,
        store,
        fake,
        keys,
        account,
    }
}

fn security(sign: bool, encrypt: bool) -> ComposeSecurity {
    ComposeSecurity {
        sign,
        encrypt,
        allow_unencrypted: false,
        scheme: Some(SecurityScheme::Smime),
    }
}

fn draft(w: &World, to: &[&str], security: ComposeSecurity) -> core::ComposeDraft {
    ComposeDraft {
        account_id: w.account.0,
        to: to.iter().map(|a| (*a).to_owned()).collect(),
        cc: vec![],
        bcc: vec![],
        subject: "Plans".into(),
        body_text: format!("Hello,\n{CANARY}\nFrom Alice\n"),
        in_reply_to: None,
        references: vec![],
        attachments: Vec::new(),
        forward_attachments_of: None,
        forward_excluded: Vec::new(),
        rich: None,
        priority: Default::default(),
        request_read_receipt: false,
        keep_photo_details: false,
        security: Some(security),
        identity: None,
    }
    .into()
}

fn enqueue(
    w: &World,
    keys: &ForeignSmimeKeys,
    d: &core::ComposeDraft,
) -> Result<OutboxId, SendFailure> {
    let kw = MemoryKeyWrap::new();
    enqueue_protected_core(&w.store, &kw, keys, d, None, NOW, NOW).map_err(SendFailure::from)
}

fn raw(w: &World, id: OutboxId) -> Vec<u8> {
    w.store.get_outbox(id).unwrap().unwrap().raw
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|w| w == needle.as_bytes())
}

fn queued(w: &World) -> usize {
    w.store.list_outbox(w.account).unwrap().len()
}

#[test]
fn the_scheme_crosses_the_bridge_both_ways_and_none_is_openpgp() {
    for scheme in [SecurityScheme::OpenPgp, SecurityScheme::Smime] {
        let ffi = ComposeSecurity {
            sign: true,
            encrypt: false,
            allow_unencrypted: true,
            scheme: Some(scheme),
        };
        let inner: core::ComposeSecurity = ffi.into();
        assert_eq!(SecurityScheme::from(inner.scheme), scheme);
        assert!(inner.sign && !inner.encrypt && inner.allow_unencrypted);
        assert_eq!(ComposeSecurity::from(inner), ffi);
    }
    // A caller written before S/MIME (Kotlin leaves the field out): OpenPGP, as before.
    let old = ComposeSecurity {
        sign: true,
        encrypt: true,
        allow_unencrypted: false,
        scheme: None,
    };
    assert_eq!(
        core::ComposeSecurity::from(old).scheme,
        core::Scheme::OpenPgp
    );
    assert_eq!(ComposeSecurity::default().scheme, None);
}

#[test]
fn an_smime_draft_keeps_its_scheme_when_saved_and_read_back() {
    let w = world();
    let d: ComposeDraft = draft(&w, &[OSCAR], security(true, true)).into();
    let id = crate::drafts::save_draft(w.db.clone(), None, d).unwrap();
    let back = crate::drafts::get_draft(w.db.clone(), id).unwrap();
    assert_eq!(back.security, Some(security(true, true)));
}

#[test]
fn a_draft_keeps_no_choice_and_a_chosen_off_apart_when_saved_and_read_back() {
    // #2492: both are a draft with neither Sign nor Encrypt on.
    let w = world();
    for chosen in [None, Some(security(false, false))] {
        let mut d: ComposeDraft = draft(&w, &[OSCAR], security(false, false)).into();
        d.security = chosen;
        let id = crate::drafts::save_draft(w.db.clone(), None, d).unwrap();
        let back = crate::drafts::get_draft(w.db.clone(), id).unwrap();
        assert_eq!(back.security, chosen);
    }
}

#[test]
fn a_signed_smime_message_is_queued_signed_with_the_platform_key() {
    let w = world();
    let id = enqueue(&w, &w.keys, &draft(&w, &[OSCAR], security(true, false))).unwrap();
    let raw = raw(&w, id);
    assert!(contains(&raw, "multipart/signed"));
    assert!(contains(&raw, "application/pkcs7-signature"));
    assert!(w.fake.calls.lock().unwrap().contains(&"sign"));
}

#[test]
fn an_encrypted_smime_message_has_no_plaintext_at_rest_and_opens_for_the_sender() {
    let w = world();
    let id = enqueue(&w, &w.keys, &draft(&w, &[OSCAR], security(true, true))).unwrap();
    let raw = raw(&w, id);
    assert!(contains(&raw, "application/pkcs7-mime"));
    assert!(!contains(&raw, CANARY), "the outbox holds the plaintext");
    // The sender's own copy opens with the same platform key, and its signature verifies.
    let opened = mailcrane_core::smime::open::open_stored(
        &w.store, w.account, &w.keys, &w.keys, &raw, ALICE, NOW,
    )
    .unwrap()
    .expect("S/MIME");
    assert_eq!(opened.status.encryption, Encryption::Decrypted);
    assert!(
        matches!(opened.status.signature, Signature::Valid { .. }),
        "{:?}",
        opened.status.signature
    );
    let content = opened.content.expect("content");
    assert!(contains(&content.bytes, CANARY));
}

#[test]
fn a_scheduled_smime_message_is_protected_the_same_way() {
    let w = world();
    let kw = MemoryKeyWrap::new();
    let d = draft(&w, &[OSCAR], security(true, true));
    let id = schedule_protected_core(&w.store, &kw, &w.keys, &d, NOW + 3_600, NOW).unwrap();
    let raw = raw(&w, id);
    assert!(contains(&raw, "application/pkcs7-mime"));
    assert!(!contains(&raw, CANARY));
}

#[test]
fn no_keys_installed_is_key_unavailable_and_nothing_is_queued() {
    let w = world();
    for wanted in [
        security(true, false),
        security(true, true),
        security(false, true),
    ] {
        assert_eq!(
            enqueue(&w, &not_installed(), &draft(&w, &[OSCAR], wanted)),
            Err(SendFailure::KeyUnavailable),
            "{wanted:?}"
        );
        // Confirmed unencrypted still never sends it plain.
        let mut allowed = wanted;
        allowed.allow_unencrypted = true;
        assert_eq!(
            enqueue(&w, &not_installed(), &draft(&w, &[OSCAR], allowed)),
            Err(SendFailure::KeyUnavailable),
            "{allowed:?}"
        );
    }
    assert_eq!(queued(&w), 0);
}

#[test]
fn a_keystore_that_refuses_is_key_unavailable_and_nothing_is_queued() {
    // `Invalidated` is no key, not a keystore that refused (#2452): see
    // `an_invalidated_key_is_no_own_key_and_never_sent_unprotected`.
    for err in [
        SmimeKeysError::AuthenticationRequired,
        SmimeKeysError::Failed {
            reason: "keystore".into(),
        },
    ] {
        let w = world();
        w.fake.fail_with(Some(err.clone()));
        for wanted in [security(true, false), security(true, true)] {
            assert_eq!(
                enqueue(&w, &w.keys, &draft(&w, &[OSCAR], wanted)),
                Err(SendFailure::KeyUnavailable),
                "{err:?} {wanted:?}"
            );
        }
        assert_eq!(queued(&w), 0, "{err:?}");
    }
}

#[test]
fn an_account_without_a_certificate_is_no_own_key() {
    let w = world();
    let other = w.store.insert_account(&account("bob@example.org")).unwrap();
    let mut d = draft(&w, &[OSCAR], security(true, false));
    d.account_id = other;
    assert_eq!(enqueue(&w, &w.keys, &d), Err(SendFailure::NoOwnKey));
    assert_eq!(queued(&w), 0);
}

#[test]
fn a_recipient_without_a_certificate_is_missing_keys_never_openpgp() {
    let w = world();
    let d = draft(&w, &["bob@example.org"], security(true, true));
    assert_eq!(
        enqueue(&w, &w.keys, &d),
        Err(SendFailure::MissingKeys {
            addresses: vec!["bob@example.org".into()]
        })
    );
    let mut allowed = d.clone();
    allowed.security.as_mut().unwrap().allow_unencrypted = true;
    let raw = raw(&w, enqueue(&w, &w.keys, &allowed).unwrap());
    assert!(contains(&raw, "application/pkcs7-signature"));
    assert!(!contains(&raw, "application/pgp-signature"));
}

#[test]
fn choose_scheme_is_exported_with_its_reasons() {
    let w = world();
    let choose = |keys: &ForeignSmimeKeys, account: i64, to: &[&str], encrypt: bool| {
        let to: Vec<String> = to.iter().map(|a| (*a).to_owned()).collect();
        choose_scheme_with(
            &w.db,
            keys,
            account,
            ALICE,
            &to,
            encrypt,
            AutocryptRecommendation::Disable,
            NOW,
        )
    };
    assert_eq!(
        choose(&w.keys, w.account.0, &[OSCAR], true),
        Ok(SchemeChoice {
            scheme: Some(SecurityScheme::Smime),
            reason: SchemeChoiceReason::SmimeReady,
        })
    );
    let missing = choose(&w.keys, w.account.0, &[OSCAR, "bob@example.org"], true).unwrap();
    assert_eq!(missing.scheme, None);
    assert_eq!(
        missing.reason,
        SchemeChoiceReason::RecipientsMissing {
            addresses: vec!["bob@example.org".into()]
        }
    );
    // Nothing installed: not S/MIME, and the keystore is what's missing, not a certificate.
    let none = choose(&not_installed(), w.account.0, &[OSCAR], true).unwrap();
    assert_eq!(none.scheme, None);
    assert_eq!(none.reason, SchemeChoiceReason::KeystoreUnavailable);
    w.fake
        .fail_with(Some(SmimeKeysError::AuthenticationRequired));
    let refused = choose(&w.keys, w.account.0, &[OSCAR], true).unwrap();
    assert_eq!(refused.reason, SchemeChoiceReason::KeystoreUnavailable);
    // Not OpenPGP in its place either, even where Autocrypt could sign or encrypt.
    for encrypt in [false, true] {
        let refused = choose_scheme_with(
            &w.db,
            &w.keys,
            w.account.0,
            ALICE,
            &[OSCAR.to_owned()],
            encrypt,
            AutocryptRecommendation::Encrypt,
            NOW,
        )
        .unwrap();
        assert_eq!(
            refused,
            SchemeChoice {
                scheme: None,
                reason: SchemeChoiceReason::KeystoreUnavailable,
            },
            "encrypt {encrypt}"
        );
    }
    w.fake.fail_with(None);
    // An account with no certificates at all is still told so.
    let other = w.store.insert_account(&account("bob@example.org")).unwrap();
    let bare = choose(&w.keys, other.0, &[OSCAR], true).unwrap();
    assert_eq!(bare.reason, SchemeChoiceReason::NoCommonScheme);
    // With oscar's certificate on that account too, only its own is missing.
    mailcrane_core::smime::add_peer_certificate(
        &w.store,
        other,
        &fixture("oscar-9999.der"),
        None,
        NOW,
    )
    .unwrap();
    let own = choose(&w.keys, other.0, &[OSCAR], true).unwrap();
    assert_eq!(own.reason, SchemeChoiceReason::NoOwnCertificate);
    // OpenPGP when Autocrypt can encrypt and S/MIME can't (bob's account has no certificate).
    let pgp = choose_scheme_with(
        &w.db,
        &w.keys,
        other.0,
        ALICE,
        &[OSCAR.to_owned()],
        true,
        AutocryptRecommendation::Encrypt,
        NOW,
    )
    .unwrap();
    assert_eq!(pgp.scheme, Some(SecurityScheme::OpenPgp));
    assert_eq!(
        choose(&w.keys, 9_999, &[OSCAR], true),
        Err(SettingsFailure::NotFound)
    );
}

#[test]
fn an_smime_send_needs_no_key_wrap_but_an_openpgp_one_does() {
    // The global key wrap is never installed in a test.
    assert!(send_key_wrap(core::Scheme::Smime).is_ok());
    assert_eq!(
        send_key_wrap(core::Scheme::OpenPgp).err(),
        Some(core::SendError::KeyUnavailable)
    );
    let w = world();
    let d = draft(&w, &[OSCAR], security(true, true));
    let id = enqueue_protected_core(&w.store, &NoKeyWrap, &w.keys, &d, None, NOW, NOW).unwrap();
    assert!(contains(&raw(&w, id), "application/pkcs7-mime"));
}

#[test]
fn after_one_keystore_failure_no_other_key_is_reported_present() {
    let w = world();
    let alias = w.fake.keys.aliases().unwrap().pop().expect("alice's alias");
    let ops = SendKeys::new(&w.keys);
    assert!(ops.has_key(&alias));
    w.fake.fail_with(Some(SmimeKeysError::Failed {
        reason: "keystore".into(),
    }));
    assert!(!ops.has_key(&alias));
    // The keystore answers again, but this send already failed to reach it: core must not
    // fall back to another certificate (the account's, for an alias From) in its place.
    w.fake.fail_with(None);
    assert!(!ops.has_key(&alias));
    assert!(SendKeys::new(&w.keys).has_key(&alias));
}

/// #2430: a send reads the signer's stored chain through the bridge, and a keystore that
/// can't give it never marks the keystore unreachable (signing may still work).
#[test]
fn a_send_reads_the_stored_chain_and_a_failed_read_leaves_the_key_usable() {
    let w = world();
    let alias = alice_alias(&w);
    let ops = SendKeys::new(&w.keys);
    assert_eq!(
        ops.certificate_chain(&alias),
        w.fake.keys.certificate_chain(&alias)
    );
    w.fake.fail_with(Some(SmimeKeysError::Failed {
        reason: "keystore".into(),
    }));
    assert!(ops.certificate_chain(&alias).is_err());
    w.fake.fail_with(None);
    assert!(ops.has_key(&alias));
}

/// Review of #2451: a keystore that can't answer withholds no OpenPGP suggestion for a message
/// S/MIME couldn't encrypt anyway (a recipient without a certificate).
#[test]
fn an_unreachable_keystore_keeps_openpgp_when_a_recipient_has_no_certificate() {
    let w = world();
    for keys in [not_installed(), bridge(&w.fake)] {
        w.fake.fail_with(Some(SmimeKeysError::Failed {
            reason: "keystore".into(),
        }));
        let chosen = choose_scheme_with(
            &w.db,
            &keys,
            w.account.0,
            ALICE,
            &["bob@example.org".to_owned()],
            true,
            AutocryptRecommendation::Encrypt,
            NOW,
        )
        .unwrap();
        assert_eq!(chosen.scheme, Some(SecurityScheme::OpenPgp));
        assert_eq!(chosen.reason, SchemeChoiceReason::NoCommonScheme);
    }
}

/// alice's only key alias (the one `world` imported).
fn alice_alias(w: &World) -> String {
    let aliases = w.fake.keys.aliases().unwrap();
    assert_eq!(aliases.len(), 1);
    aliases[0].clone()
}

fn choose(w: &World, encrypt: bool) -> SchemeChoice {
    choose_scheme_with(
        &w.db,
        &w.keys,
        w.account.0,
        ALICE,
        &[OSCAR.to_owned()],
        encrypt,
        AutocryptRecommendation::Disable,
        NOW,
    )
    .unwrap()
}

/// The SHA-256 fingerprint OpenSSL gave for a fixture certificate: the oracle for who signed.
fn oracle_fingerprint(name: &str) -> String {
    let text = String::from_utf8(fixture(&format!("{name}.expected"))).unwrap();
    text.lines()
        .find_map(|l| l.strip_prefix("sha256 Fingerprint="))
        .unwrap()
        .replace(':', "")
}

/// #2452: a key the platform invalidated keeps its alias, but it is no key: S/MIME isn't ready,
/// a send is `NoOwnKey` (not `KeyUnavailable` after Send), and nothing goes out unprotected.
#[test]
fn an_invalidated_key_is_no_own_key_and_never_sent_unprotected() {
    let w = world();
    let alias = alice_alias(&w);
    w.fake.invalidate(&alias);
    for encrypt in [false, true] {
        let chosen = choose(&w, encrypt);
        assert_ne!(
            chosen.scheme,
            Some(SecurityScheme::Smime),
            "encrypt {encrypt}"
        );
        assert_eq!(
            chosen.reason,
            SchemeChoiceReason::NoOwnCertificate,
            "encrypt {encrypt}"
        );
    }
    for wanted in [
        security(true, false),
        security(true, true),
        security(false, true),
    ] {
        let mut allowed = wanted;
        allowed.allow_unencrypted = true;
        for asked in [wanted, allowed] {
            assert_eq!(
                enqueue(&w, &w.keys, &draft(&w, &[OSCAR], asked)),
                Err(SendFailure::NoOwnKey),
                "{asked:?}"
            );
        }
    }
    assert_eq!(queued(&w), 0);
    assert!(
        !w.fake.calls.lock().unwrap().contains(&"sign"),
        "an invalidated key was tried"
    );
}

/// #2452: a keystore that can't answer `key_usable` (`Failed`) is still `KeyUnavailable`, never
/// "no key": the two outcomes differ.
#[test]
fn a_keystore_that_cannot_say_is_not_the_same_as_an_invalidated_key() {
    let w = world();
    let alias = alice_alias(&w);
    let d = draft(&w, &[OSCAR], security(true, true));
    w.fake.fail_usable_with(Some(SmimeKeysError::Failed {
        reason: "keystore".into(),
    }));
    assert_eq!(enqueue(&w, &w.keys, &d), Err(SendFailure::KeyUnavailable));
    assert_eq!(
        choose(&w, true).reason,
        SchemeChoiceReason::KeystoreUnavailable
    );
    w.fake.fail_usable_with(None);
    w.fake.invalidate(&alias);
    assert_eq!(enqueue(&w, &w.keys, &d), Err(SendFailure::NoOwnKey));
    assert_eq!(
        choose(&w, true).reason,
        SchemeChoiceReason::NoOwnCertificate
    );
    assert_eq!(queued(&w), 0);
}

/// #2452: two own certificates for alice, the newer one's key invalidated. The send signs and
/// encrypts to herself with the older one, and the message verifies against it. Mail encrypted
/// to the invalidated key reports its key unavailable; mail encrypted to the working one opens.
#[test]
fn an_invalidated_newer_key_falls_back_to_the_older_certificate() {
    let w = world();
    let older = oracle_fingerprint("alice");
    let newer = crate::smime_certs::import_with(
        &w.db,
        &w.keys,
        w.account.0,
        &fixture("alice-renewed.p12"),
        PASSWORD,
        true,
        NOW,
    )
    .unwrap()
    .fingerprint;
    assert_ne!(newer, older);
    let open = |raw: &[u8]| {
        mailcrane_core::smime::open::open_stored(
            &w.store, w.account, &w.keys, &w.keys, raw, ALICE, NOW,
        )
        .unwrap()
        .expect("S/MIME")
    };
    let both = draft(&w, &[OSCAR], security(true, true));
    // Both usable: the newer one is used (the store's order), and its copy opens.
    let to_newer = raw(&w, enqueue(&w, &w.keys, &both).unwrap());
    assert_eq!(open(&to_newer).status.encryption, Encryption::Decrypted);

    w.fake
        .invalidate(&mailcrane_core::smime::key_alias(w.account, &newer));
    assert_eq!(
        choose(&w, true),
        SchemeChoice {
            scheme: Some(SecurityScheme::Smime),
            reason: SchemeChoiceReason::SmimeReady,
        }
    );
    // Signed only, then signed and encrypted: both by the older certificate.
    let signed = raw(
        &w,
        enqueue(&w, &w.keys, &draft(&w, &[OSCAR], security(true, false))).unwrap(),
    );
    let to_older = raw(&w, enqueue(&w, &w.keys, &both).unwrap());
    for raw in [&signed, &to_older] {
        let opened = open(raw);
        assert!(
            matches!(
                &opened.status.signature,
                Signature::Valid { fingerprint, .. } if *fingerprint == older
            ),
            "{:?}",
            opened.status.signature
        );
    }
    let opened = open(&to_older);
    assert_eq!(opened.status.encryption, Encryption::Decrypted);
    assert!(contains(&opened.content.expect("content").bytes, CANARY));
    // The copy encrypted to the newer key no longer opens: its key is unavailable, as a missing
    // one would be.
    assert_eq!(
        open(&to_newer).status.encryption,
        Encryption::CannotDecrypt(mailcrane_core::pgp::CannotDecrypt::KeysUnavailable)
    );
}
