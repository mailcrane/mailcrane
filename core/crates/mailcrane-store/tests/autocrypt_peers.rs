//! Autocrypt peer state (#528): the Level 1 update rules as the store applies them.

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

const BOB: &str = "bob@example.org";

fn store() -> Result<(Store, AccountId), StoreError> {
    let store = Store::open_in_memory()?;
    let id = store.insert_account(&NewAccount {
        display_name: "Ann".into(),
        email: "ann@example.org".into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: "ann".into(),
    })?;
    Ok((store, id))
}

fn seen(key: &[u8], prefer_encrypt: bool) -> Option<AutocryptSeen<'_>> {
    Some(AutocryptSeen {
        key,
        prefer_encrypt,
    })
}

#[test]
fn a_header_sets_the_key_and_a_later_message_without_one_only_moves_last_seen() -> R {
    let (s, a) = store()?;
    let first = s.update_autocrypt_peer(a, BOB, 100, seen(b"k1", true))?;
    assert!(first.key_stored);
    assert_eq!(first.replaced, None);
    s.update_autocrypt_peer(a, BOB, 200, None)?;
    let peer = s.autocrypt_peer(a, BOB)?.ok_or("row")?;
    assert_eq!(peer.last_seen, Some(200));
    assert_eq!(peer.autocrypt_timestamp, Some(100));
    assert_eq!(peer.public_key.as_deref(), Some(&b"k1"[..]));
    assert!(peer.prefer_encrypt);
    Ok(())
}

#[test]
fn a_message_older_than_the_stored_header_changes_nothing() -> R {
    let (s, a) = store()?;
    s.update_autocrypt_peer(a, BOB, 100, seen(b"new", false))?;
    let old = s.update_autocrypt_peer(a, BOB, 50, seen(b"old", true))?;
    assert!(!old.key_stored);
    let peer = s.autocrypt_peer(a, BOB)?.ok_or("row")?;
    assert_eq!(peer.public_key.as_deref(), Some(&b"new"[..]));
    assert_eq!(peer.last_seen, Some(100));
    Ok(())
}

#[test]
fn a_newer_key_replaces_the_old_and_says_which() -> R {
    let (s, a) = store()?;
    s.update_autocrypt_peer(a, BOB, 100, seen(b"k1", false))?;
    let change = s.update_autocrypt_peer(a, BOB, 150, seen(b"k2", false))?;
    assert_eq!(change.replaced.as_deref(), Some(&b"k1"[..]));
    let same = s.update_autocrypt_peer(a, BOB, 160, seen(b"k2", true))?;
    assert!(same.key_stored);
    assert_eq!(same.replaced, None, "the same key isn't a change");
    Ok(())
}

#[test]
fn equal_dates_keep_the_same_key_whatever_the_order() -> R {
    for order in [[&b"aa"[..], &b"bb"[..]], [&b"bb"[..], &b"aa"[..]]] {
        let (s, a) = store()?;
        for key in order {
            s.update_autocrypt_peer(a, BOB, 100, seen(key, false))?;
        }
        let peer = s.autocrypt_peer(a, BOB)?.ok_or("row")?;
        assert_eq!(peer.public_key.as_deref(), Some(&b"bb"[..]));
    }
    Ok(())
}

#[test]
fn gossip_never_touches_the_peers_own_key() -> R {
    let (s, a) = store()?;
    s.update_autocrypt_gossip(a, BOB, 100, b"gossiped")?;
    let peer = s.autocrypt_peer(a, BOB)?.ok_or("row")?;
    assert_eq!(peer.last_seen, None, "known from gossip only");
    assert_eq!(peer.public_key, None);
    assert_eq!(peer.gossip_key.as_deref(), Some(&b"gossiped"[..]));
    s.update_autocrypt_peer(a, BOB, 120, seen(b"own", false))?;
    let older = s.update_autocrypt_gossip(a, BOB, 90, b"older")?;
    assert!(!older.key_stored);
    let peer = s.autocrypt_peer(a, BOB)?.ok_or("row")?;
    assert_eq!(peer.public_key.as_deref(), Some(&b"own"[..]));
    assert_eq!(peer.gossip_key.as_deref(), Some(&b"gossiped"[..]));
    assert_eq!(peer.gossip_timestamp, Some(100));
    Ok(())
}

#[test]
fn bad_input_is_refused_and_rows_go_with_their_account() -> R {
    let (s, a) = store()?;
    assert!(s.update_autocrypt_peer(a, "x", 1, None).is_err());
    let huge = vec![0u8; MAX_AUTOCRYPT_KEY_BYTES + 1];
    assert!(s
        .update_autocrypt_peer(a, BOB, 1, seen(&huge, false))
        .is_err());
    assert!(s.update_autocrypt_gossip(a, BOB, 1, b"").is_err());
    s.update_autocrypt_peer(a, BOB, 1, None)?;
    assert!(s.delete_account(a)?);
    assert_eq!(s.autocrypt_peer(a, BOB)?, None);
    Ok(())
}

#[test]
fn prefer_encrypt_is_off_by_default_and_saves() -> R {
    let (s, a) = store()?;
    assert_eq!(s.autocrypt_prefer_encrypt(a)?, Some(false));
    assert!(s.set_autocrypt_prefer_encrypt(a, true)?);
    assert_eq!(s.autocrypt_prefer_encrypt(a)?, Some(true));
    assert!(!s.set_autocrypt_prefer_encrypt(AccountId(999), true)?);
    assert_eq!(s.autocrypt_prefer_encrypt(AccountId(999))?, None);
    Ok(())
}
