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

const FP1: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const FP2: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
const FP3: &str = "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC";

#[test]
fn a_key_change_mark_keeps_the_known_key_and_needs_the_current_one() -> R {
    // #2030: the mark is set only while the given key is still the stored one, keeps the
    // fingerprint from before the first unacknowledged change, and stays on a change back
    // (lead's decision on review: a mark never vanishes unseen).
    let (s, a) = store()?;
    s.update_autocrypt_peer(a, BOB, 100, seen(b"k2", false))?;
    assert!(
        !s.record_peer_key_change(a, BOB, b"k1", FP1, FP2, 100)?,
        "not the stored key"
    );
    assert!(!s.record_peer_key_change(a, "carol@example.org", b"k2", FP1, FP2, 100)?);
    assert_eq!(s.autocrypt_peer(a, BOB)?.ok_or("row")?.key_changed_at, None);

    assert!(s.record_peer_key_change(a, BOB, b"k2", FP1, FP2, 100)?);
    s.update_autocrypt_peer(a, BOB, 200, seen(b"k3", false))?;
    assert!(s.record_peer_key_change(a, BOB, b"k3", FP2, FP3, 200)?);
    let peer = s.autocrypt_peer(a, BOB)?.ok_or("row")?;
    assert_eq!(peer.key_changed_at, Some(200));
    assert_eq!(peer.previous_fingerprint.as_deref(), Some(FP1));
    let debug = format!("{peer:?}");
    assert!(!debug.contains(FP1) && !debug.contains("bob"), "{debug}");

    s.update_autocrypt_peer(a, BOB, 300, seen(b"k1", false))?;
    assert!(s.record_peer_key_change(a, BOB, b"k1", FP3, FP1, 300)?);
    let peer = s.autocrypt_peer(a, BOB)?.ok_or("row")?;
    assert_eq!(
        (peer.key_changed_at, peer.previous_fingerprint.as_deref()),
        (Some(300), Some(FP1)),
        "a change back stays marked"
    );

    assert!(
        !s.record_peer_key_change(a, BOB, b"k1", FP1, FP1, 400)?,
        "the same fingerprint isn't a change"
    );
    assert_eq!(
        s.autocrypt_peer(a, BOB)?.ok_or("row")?.key_changed_at,
        Some(300)
    );
    assert!(s
        .record_peer_key_change(a, BOB, b"k1", FP3, FP1, 300)
        .is_ok());
    assert!(s
        .record_peer_key_change(a, BOB, b"k1", "short", FP1, 300)
        .is_err());
    assert!(s
        .record_peer_key_change(a, BOB, b"k1", FP3, &"A".repeat(65), 300)
        .is_err());
    Ok(())
}

#[test]
fn clearing_the_mark_says_whether_there_was_one() -> R {
    let (s, a) = store()?;
    s.update_autocrypt_peer(a, BOB, 100, seen(b"k2", false))?;
    assert!(!s.clear_peer_key_change(a, BOB, b"k2", 100)?);
    s.record_peer_key_change(a, BOB, b"k2", FP1, FP2, 100)?;
    assert!(
        !s.clear_peer_key_change(a, BOB, b"k1", 100)?,
        "a key the user wasn't shown clears nothing"
    );
    assert!(
        !s.clear_peer_key_change(a, BOB, b"k2", 99)?,
        "a change the user wasn't shown clears nothing"
    );
    assert!(s
        .autocrypt_peer(a, BOB)?
        .ok_or("row")?
        .key_changed_at
        .is_some());
    assert!(s.clear_peer_key_change(a, BOB, b"k2", 100)?);
    assert!(!s.clear_peer_key_change(a, BOB, b"k2", 100)?);
    let peer = s.autocrypt_peer(a, BOB)?.ok_or("row")?;
    assert_eq!(
        (peer.key_changed_at, peer.previous_fingerprint),
        (None, None)
    );
    assert_eq!(
        peer.public_key.as_deref(),
        Some(&b"k2"[..]),
        "the key stays"
    );
    Ok(())
}

/// (address, gossip?) of each entry of a page.
fn keys_of(page: &[AutocryptPeerKey]) -> Vec<(String, PeerKeySource)> {
    page.iter().map(|k| (k.addr.clone(), k.source)).collect()
}

#[test]
fn the_peer_keys_page_lists_own_then_gossip_by_address() -> R {
    // #2030: one entry per key, the peer's own before a gossiped one; a gossiped key equal to
    // the own one is listed once; a peer with no key at all isn't listed.
    let (s, a) = store()?;
    s.update_autocrypt_peer(a, BOB, 100, seen(b"bob-own", true))?;
    s.update_autocrypt_gossip(a, BOB, 90, b"bob-gossip")?;
    s.update_autocrypt_gossip(a, "carol@example.org", 80, b"carol-gossip")?;
    s.update_autocrypt_peer(a, "dave@example.org", 70, seen(b"dave", false))?;
    s.update_autocrypt_gossip(a, "dave@example.org", 75, b"dave")?;
    s.update_autocrypt_peer(a, "eve@example.org", 60, None)?;
    s.record_peer_key_change(a, BOB, b"bob-own", FP1, FP2, 100)?;
    let page = s.autocrypt_peer_keys_page(a, None, 50)?;
    assert_eq!(
        keys_of(&page),
        vec![
            (BOB.into(), PeerKeySource::Autocrypt),
            (BOB.into(), PeerKeySource::Gossip),
            ("carol@example.org".into(), PeerKeySource::Gossip),
            ("dave@example.org".into(), PeerKeySource::Autocrypt),
        ]
    );
    let own = page.first().ok_or("own")?;
    assert_eq!(own.key, b"bob-own");
    assert_eq!(own.key_timestamp, 100);
    assert_eq!(own.last_seen, Some(100));
    assert!(own.prefer_encrypt);
    assert_eq!(own.key_changed_at, Some(100));
    assert_eq!(own.previous_fingerprint.as_deref(), Some(FP1));
    let gossip = page.get(1).ok_or("gossip")?;
    assert_eq!(gossip.key, b"bob-gossip");
    assert_eq!(gossip.key_timestamp, 90);
    assert!(!gossip.prefer_encrypt);
    assert_eq!(
        (gossip.key_changed_at, gossip.previous_fingerprint.clone()),
        (None, None)
    );
    let carol = page.get(2).ok_or("carol")?;
    assert_eq!(carol.last_seen, None, "known only from gossip");
    let debug = format!("{page:?}");
    assert!(
        !debug.contains("example.org") && !debug.contains(FP1),
        "{debug}"
    );

    // Other accounts' peers aren't listed.
    let other = s.insert_account(&NewAccount {
        display_name: "Zed".into(),
        email: "zed@example.org".into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: "zed".into(),
    })?;
    assert!(s.autocrypt_peer_keys_page(other, None, 50)?.is_empty());
    Ok(())
}

#[test]
fn the_peer_keys_page_pages_without_gaps_or_repeats() -> R {
    // #2030: 10,000 peers, each with an own and a gossiped key, read page by page: every entry
    // once, in order, even with peers added before the current page between reads (review:
    // paging by the last entry, not a count); limits past the cap are capped, 0 gives
    // nothing, past the end is empty.
    let (s, a) = store()?;
    let n = 10_000u32;
    for i in 0..n {
        let addr = format!("p{:05}@example.org", 2 * i + 1);
        s.update_autocrypt_peer(a, &addr, 100, seen(b"own", false))?;
        s.update_autocrypt_gossip(a, &addr, 100, b"gossip")?;
    }
    let mut seen_keys: Vec<(String, PeerKeySource)> = Vec::new();
    let mut added = 0u32;
    loop {
        let after = seen_keys
            .last()
            .map(|(addr, source)| (addr.as_str(), *source));
        let page = s.autocrypt_peer_keys_page(a, after, u32::MAX)?;
        assert!(page.len() <= MAX_PEER_KEYS_PAGE as usize);
        if page.is_empty() {
            break;
        }
        seen_keys.extend(keys_of(&page));
        // Sync adds a peer that sorts before the page just read: an offset would now repeat
        // an entry.
        s.update_autocrypt_peer(
            a,
            &format!("p{:05}@example.org", 2 * added),
            100,
            seen(b"own", false),
        )?;
        added += 1;
    }
    assert_eq!(seen_keys.len(), 2 * n as usize);
    let mut sorted = seen_keys.clone();
    sorted.sort_by(|x, y| {
        (x.0.as_str(), x.1 == PeerKeySource::Gossip)
            .cmp(&(y.0.as_str(), y.1 == PeerKeySource::Gossip))
    });
    sorted.dedup();
    assert_eq!(sorted, seen_keys, "in order, none twice");
    assert!(s.autocrypt_peer_keys_page(a, None, 0)?.is_empty());
    let last_own = format!("p{:05}@example.org", 2 * n - 1);
    let after_own = Some((last_own.as_str(), PeerKeySource::Autocrypt));
    assert_eq!(
        keys_of(&s.autocrypt_peer_keys_page(a, after_own, 10)?),
        vec![(last_own.clone(), PeerKeySource::Gossip)]
    );
    let after_all = Some((last_own.as_str(), PeerKeySource::Gossip));
    assert!(s.autocrypt_peer_keys_page(a, after_all, 10)?.is_empty());
    Ok(())
}

/// #2030: the mark is written with the key, in one transaction, so a key is never replaced
/// unmarked; a fingerprint the store refuses replaces nothing.
#[test]
fn a_marked_update_replaces_the_key_and_marks_it_together() -> R {
    let (s, a) = store()?;
    let fp = |key: &[u8]| match key {
        b"k1" => Some(FP1.to_owned()),
        b"k2" => Some(FP2.to_owned()),
        b"k3" => Some("short".to_owned()),
        b"k4" => Some(FP1.to_owned()),
        _ => None,
    };
    let first = s.update_autocrypt_peer_marking(a, BOB, 100, seen(b"k1", false), &fp)?;
    assert!(!first.marked, "a first key isn't a change");
    let change = s.update_autocrypt_peer_marking(a, BOB, 200, seen(b"k2", false), &fp)?;
    assert!(change.marked);
    let peer = s.autocrypt_peer(a, BOB)?.ok_or("row")?;
    assert_eq!(
        (peer.key_changed_at, peer.previous_fingerprint.as_deref()),
        (Some(200), Some(FP1))
    );

    assert!(s
        .update_autocrypt_peer_marking(a, BOB, 300, seen(b"k3", false), &fp)
        .is_err());
    let peer = s.autocrypt_peer(a, BOB)?.ok_or("row")?;
    assert_eq!(peer.public_key.as_deref(), Some(&b"k2"[..]), "rolled back");
    assert_eq!(peer.autocrypt_timestamp, Some(200));

    // Unreadable keys set no mark; the same fingerprint re-armored neither.
    let unread = s.update_autocrypt_peer_marking(a, BOB, 400, seen(b"k9", false), &fp)?;
    assert!(unread.replaced.is_some() && !unread.marked);
    assert!(
        s.clear_peer_key_change(a, BOB, b"k9", 200)?,
        "the mark stayed"
    );
    s.update_autocrypt_peer_marking(a, BOB, 500, seen(b"k1", false), &fp)?;
    let same = s.update_autocrypt_peer_marking(a, BOB, 600, seen(b"k4", false), &fp)?;
    assert!(same.replaced.is_some() && !same.marked);
    assert_eq!(s.autocrypt_peer(a, BOB)?.ok_or("row")?.key_changed_at, None);

    // The plain update never marks.
    let plain = s.update_autocrypt_peer(a, BOB, 700, seen(b"k2", false))?;
    assert!(plain.replaced.is_some() && !plain.marked);
    assert_eq!(s.autocrypt_peer(a, BOB)?.ok_or("row")?.key_changed_at, None);
    Ok(())
}

/// #2030 review: the fingerprints are read before the write transaction (key parsing never holds
/// the write lock), and a key replaced by another writer in between is read again, so the mark
/// names the key that was really replaced.
#[test]
fn a_marked_update_reads_fingerprints_outside_the_transaction_and_again_after_a_race() -> R {
    let (s, a) = store()?;
    s.update_autocrypt_peer(a, BOB, 100, seen(b"k1", false))?;
    let raced = std::cell::Cell::new(false);
    let fp = |key: &[u8]| {
        if key == b"k1" && !raced.replace(true) {
            // Another writer, while this one parses: a write here would fail inside a
            // transaction on the same connection.
            assert!(
                s.update_autocrypt_peer(a, BOB, 150, seen(b"k3", false))
                    .is_ok(),
                "no transaction is open while keys are parsed"
            );
        }
        match key {
            b"k1" => Some(FP1.to_owned()),
            b"k2" => Some(FP2.to_owned()),
            b"k3" => Some(FP3.to_owned()),
            _ => None,
        }
    };
    let update = s.update_autocrypt_peer_marking(a, BOB, 200, seen(b"k2", false), &fp)?;
    assert!(update.marked);
    assert_eq!(update.replaced.as_deref(), Some(&b"k3"[..]));
    let peer = s.autocrypt_peer(a, BOB)?.ok_or("row")?;
    assert_eq!(peer.public_key.as_deref(), Some(&b"k2"[..]));
    assert_eq!(
        (peer.key_changed_at, peer.previous_fingerprint.as_deref()),
        (Some(200), Some(FP3))
    );

    Ok(())
}

/// #2030 self-review: a stored key that keeps changing under the fingerprinting doesn't make the
/// message's update fail; the last try reads the replaced key inside the transaction, so
/// `last_seen` and the key are kept and the mark names the key really replaced.
#[test]
fn a_marked_update_after_repeated_races_still_applies_and_marks() -> R {
    const FP4: &str = "DDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDD";
    let (s, a) = store()?;
    s.update_autocrypt_peer(a, BOB, 100, seen(b"k2", false))?;
    let races = std::cell::Cell::new(0);
    let busy = |key: &[u8]| {
        if key != b"k9" && races.get() < 2 {
            races.set(races.get() + 1);
            // Another writer replaces the key each time it's parsed outside the transaction.
            let next: &[u8] = if key == b"k1" { b"k3" } else { b"k1" };
            let at = s.autocrypt_peer(a, BOB).ok()??.autocrypt_timestamp? + 1;
            assert!(
                s.update_autocrypt_peer(a, BOB, at, seen(next, false))
                    .is_ok(),
                "no transaction is open while keys are parsed"
            );
        }
        match key {
            b"k1" => Some(FP1.to_owned()),
            b"k2" => Some(FP2.to_owned()),
            b"k3" => Some(FP3.to_owned()),
            b"k9" => Some(FP4.to_owned()),
            _ => None,
        }
    };
    let update = s.update_autocrypt_peer_marking(a, BOB, 10_000, seen(b"k9", false), &busy)?;
    assert_eq!(races.get(), 2, "two tries lost a race");
    assert!(update.key_stored && update.marked);
    assert_eq!(update.replaced.as_deref(), Some(&b"k3"[..]));
    let peer = s.autocrypt_peer(a, BOB)?.ok_or("row")?;
    assert_eq!(peer.public_key.as_deref(), Some(&b"k9"[..]));
    assert_eq!(peer.last_seen, Some(10_000));
    assert_eq!(
        (peer.key_changed_at, peer.previous_fingerprint.as_deref()),
        (Some(10_000), Some(FP3))
    );

    // A header key that can't be read can't mark: one try, whatever is stored is replaced.
    let calls = std::cell::Cell::new(0);
    let unread = |_: &[u8]| {
        calls.set(calls.get() + 1);
        None
    };
    let update = s.update_autocrypt_peer_marking(a, BOB, 20_000, seen(b"k8", false), &unread)?;
    assert_eq!(calls.get(), 1, "only the header key is parsed");
    assert!(update.key_stored && !update.marked);
    assert_eq!(update.replaced.as_deref(), Some(&b"k9"[..]));
    Ok(())
}
