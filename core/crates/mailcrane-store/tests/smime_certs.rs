//! S/MIME certificates in the store (#665, ADR 0015): public data only, per account.

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

fn account(email: &str) -> NewAccount {
    NewAccount {
        display_name: "Ann".into(),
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

/// A fingerprint made from `n`: 64 upper-case hex characters.
fn fpr(n: u32) -> String {
    format!("{n:064X}")
}

fn cert(account: AccountId, n: u32, source: SmimeCertSource, address: &str) -> SmimeCertRow {
    SmimeCertRow {
        account,
        fingerprint: fpr(n),
        source,
        der: vec![0x30, 0x03, 0x02, 0x01, 0x01],
        subject: format!("CN=Cert {n}"),
        not_before: 1_700_000_000,
        not_after: 2_000_000_000,
        can_sign: true,
        can_encrypt: true,
        capabilities: None,
        added_at: 1_800_000_000,
        addresses: vec![address.into()],
    }
}

fn open() -> Result<(tempfile::TempDir, Store), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path().join("m.db"))?;
    Ok((dir, store))
}

#[test]
fn a_certificate_round_trips_with_lower_cased_addresses() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let store = Store::open(&path)?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let mut row = cert(a, 1, SmimeCertSource::Own, "Alice.Second@Example.org");
    row.addresses.push("alice@example.org".into());
    row.capabilities = Some(vec![0x30, 0x00]);
    store.add_smime_cert(&row)?;
    drop(store);
    let store = Store::open(&path)?;
    let got = store.smime_cert(a, &fpr(1))?.ok_or("missing")?;
    assert_eq!(
        got.addresses,
        ["alice.second@example.org", "alice@example.org"]
    );
    assert_eq!(
        SmimeCertRow {
            addresses: vec![],
            ..got
        },
        SmimeCertRow {
            addresses: vec![],
            ..row
        }
    );
    Ok(())
}

#[test]
fn adding_the_same_peer_twice_keeps_one_row_and_newer_capabilities() -> R {
    let (_dir, store) = open()?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let mut row = cert(a, 2, SmimeCertSource::Peer, "bob@example.org");
    row.capabilities = Some(vec![1]);
    store.add_smime_cert(&row)?;
    // Seen again later, with no capabilities this time: the stored ones stay.
    row.capabilities = None;
    row.added_at += 10;
    store.add_smime_cert(&row)?;
    let all = store.smime_certs(a)?;
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].capabilities, Some(vec![1]));
    assert_eq!(all[0].added_at, 1_800_000_010);
    // An older replay doesn't move added_at back.
    row.added_at = 1;
    row.capabilities = Some(vec![2]);
    store.add_smime_cert(&row)?;
    let got = store.smime_cert(a, &fpr(2))?.ok_or("missing")?;
    assert_eq!(got.added_at, 1_800_000_010);
    assert_eq!(got.capabilities, Some(vec![2]));
    Ok(())
}

#[test]
fn an_own_certificate_is_never_demoted_and_a_peer_one_is_promoted() -> R {
    let (_dir, store) = open()?;
    let a = store.insert_account(&account("alice@example.org"))?;
    store.add_smime_cert(&cert(a, 3, SmimeCertSource::Own, "alice@example.org"))?;
    store.add_smime_cert(&cert(a, 3, SmimeCertSource::Peer, "alice@example.org"))?;
    assert_eq!(
        store.smime_cert(a, &fpr(3))?.ok_or("missing")?.source,
        SmimeCertSource::Own
    );
    store.add_smime_cert(&cert(a, 4, SmimeCertSource::Peer, "bob@example.org"))?;
    store.add_smime_cert(&cert(a, 4, SmimeCertSource::Own, "bob@example.org"))?;
    assert_eq!(
        store.smime_cert(a, &fpr(4))?.ok_or("missing")?.source,
        SmimeCertSource::Own
    );
    Ok(())
}

#[test]
fn a_peer_certificate_for_the_own_address_is_a_row_of_its_own() -> R {
    let (_dir, store) = open()?;
    let a = store.insert_account(&account("alice@example.org"))?;
    store.add_smime_cert(&cert(a, 5, SmimeCertSource::Own, "alice@example.org"))?;
    store.add_smime_cert(&cert(a, 6, SmimeCertSource::Peer, "ALICE@example.org"))?;
    let found = store.smime_certs_for_address(a, "Alice@Example.org", 1_900_000_000)?;
    assert_eq!(found.len(), 2);
    assert!(found
        .iter()
        .any(|c| c.fingerprint == fpr(5) && c.source == SmimeCertSource::Own));
    // Own first in the list.
    assert_eq!(store.smime_certs(a)?[0].source, SmimeCertSource::Own);
    Ok(())
}

#[test]
fn the_same_certificate_in_two_accounts_is_two_rows() -> R {
    let (_dir, store) = open()?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let b = store.insert_account(&account("ann@example.net"))?;
    store.add_smime_cert(&cert(a, 7, SmimeCertSource::Peer, "bob@example.org"))?;
    store.add_smime_cert(&cert(b, 7, SmimeCertSource::Peer, "bob@example.org"))?;
    assert!(store.delete_smime_cert(a, &fpr(7))?);
    assert!(!store.delete_smime_cert(a, &fpr(7))?);
    assert!(store
        .smime_certs_for_address(a, "bob@example.org", 0)?
        .is_empty());
    assert_eq!(
        store
            .smime_certs_for_address(b, "bob@example.org", 0)?
            .len(),
        1
    );
    Ok(())
}

#[test]
fn lookup_puts_newest_first_and_expired_or_not_yet_valid_last() -> R {
    let (_dir, store) = open()?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let now = 1_900_000_000;
    let mut old = cert(a, 10, SmimeCertSource::Peer, "bob@example.org");
    old.not_before = 1_600_000_000;
    let mut newer = cert(a, 11, SmimeCertSource::Peer, "bob@example.org");
    newer.not_before = 1_750_000_000;
    // The newest of all, but expired: last.
    let mut expired = cert(a, 12, SmimeCertSource::Peer, "bob@example.org");
    expired.not_before = 1_800_000_000;
    expired.not_after = now - 1;
    // Valid only from tomorrow: newer than all, but not usable yet, so after the valid ones.
    let mut future = cert(a, 13, SmimeCertSource::Peer, "bob@example.org");
    future.not_before = now + 86_400;
    // A stale certificate added later doesn't displace a newer one.
    old.added_at = 1_850_000_000;
    for c in [&future, &expired, &old, &newer] {
        store.add_smime_cert(c)?;
    }
    let order: Vec<String> = store
        .smime_certs_for_address(a, "bob@example.org", now)?
        .into_iter()
        .map(|c| c.fingerprint)
        .collect();
    assert_eq!(order, [fpr(11), fpr(10), fpr(13), fpr(12)]);
    Ok(())
}

#[test]
fn peers_past_the_cap_evict_the_oldest_but_never_own_or_the_new_one() -> R {
    let (_dir, store) = open()?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let b = store.insert_account(&account("ann@example.net"))?;
    let mut own = cert(a, 100_000, SmimeCertSource::Own, "alice@example.org");
    own.added_at = 0;
    store.add_smime_cert(&own)?;
    store.add_smime_cert(&cert(b, 1, SmimeCertSource::Peer, "x@example.org"))?;
    let cap = u32::try_from(MAX_SMIME_PEER_CERTS)?;
    for n in 1..=cap {
        let mut c = cert(a, n, SmimeCertSource::Peer, "bob@example.org");
        c.added_at = i64::from(n) + 1_000;
        store.add_smime_cert(&c)?;
    }
    assert_eq!(store.smime_certs(a)?.len(), MAX_SMIME_PEER_CERTS + 1);
    // One more evicts the oldest peer (n = 1), even when its own clock says it is older still.
    let mut late = cert(a, cap + 1, SmimeCertSource::Peer, "bob@example.org");
    late.added_at = 5;
    store.add_smime_cert(&late)?;
    let all = store.smime_certs(a)?;
    assert_eq!(all.len(), MAX_SMIME_PEER_CERTS + 1);
    assert!(store.smime_cert(a, &fpr(1))?.is_none());
    assert!(store.smime_cert(a, &fpr(cap + 1))?.is_some());
    assert!(store.smime_cert(a, &fpr(100_000))?.is_some());
    // Its addresses went with it, and the other account is untouched.
    assert!(!store
        .smime_certs_for_address(a, "bob@example.org", 0)?
        .iter()
        .any(|c| c.fingerprint == fpr(1)));
    assert!(store.smime_cert(b, &fpr(1))?.is_some());
    Ok(())
}

#[test]
fn deleting_the_account_deletes_its_certificates() -> R {
    let (_dir, store) = open()?;
    let a = store.insert_account(&account("alice@example.org"))?;
    store.add_smime_cert(&cert(a, 20, SmimeCertSource::Own, "alice@example.org"))?;
    store.add_smime_cert(&cert(a, 21, SmimeCertSource::Peer, "bob@example.org"))?;
    assert!(store.delete_account(a)?);
    assert!(store.smime_certs(a)?.is_empty());
    assert!(store
        .smime_certs_for_address(a, "bob@example.org", 0)?
        .is_empty());
    Ok(())
}

#[test]
fn bad_values_are_refused_before_anything_is_written() -> R {
    let (_dir, store) = open()?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let mut lower = cert(a, 30, SmimeCertSource::Peer, "bob@example.org");
    lower.fingerprint = lower.fingerprint.to_ascii_lowercase().replace('0', "a");
    assert!(matches!(
        store.add_smime_cert(&lower),
        Err(StoreError::Invalid {
            field: "fingerprint"
        })
    ));
    let mut empty = cert(a, 31, SmimeCertSource::Peer, "bob@example.org");
    empty.der.clear();
    assert!(store.add_smime_cert(&empty).is_err());
    let mut big = cert(a, 32, SmimeCertSource::Peer, "bob@example.org");
    big.der = vec![0; MAX_SMIME_CERT_DER_BYTES + 1];
    assert!(store.add_smime_cert(&big).is_err());
    let mut caps = cert(a, 33, SmimeCertSource::Peer, "bob@example.org");
    caps.capabilities = Some(vec![0; MAX_SMIME_CAPABILITIES_BYTES + 1]);
    assert!(store.add_smime_cert(&caps).is_err());
    // An unknown account is a foreign-key failure, and nothing is kept.
    assert!(store
        .add_smime_cert(&cert(
            AccountId(9_999),
            34,
            SmimeCertSource::Peer,
            "b@example.org"
        ))
        .is_err());
    assert!(store.smime_certs(a)?.is_empty());
    Ok(())
}
