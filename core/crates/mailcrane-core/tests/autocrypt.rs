//! Autocrypt Level 1 end to end (#528): which received headers count, the order-independent peer
//! state, the header on sent mail, the recommendation and key gossip read back as a recipient.
//! Sections are named as in <https://autocrypt.org/level1.html>. Every identity is on example.org.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::OnceLock;

use mailcrane_core::pgp::autocrypt::{
    acknowledge_key_change, gossip_intake, intake, outgoing_header, peer_keys, recommend,
    KeyChange, Recommendation,
};
use mailcrane_core::pgp::{self, ContentKind, Encryption, PgpError, Security};
use mailcrane_core::secret_at_rest::WrapPolicy;
use mailcrane_mime::autocrypt::autocrypt_fields;
use mailcrane_mime::{Address, OutgoingMessage};
use mailcrane_pgp::{
    base64_encode, format_autocrypt, parse_autocrypt, HeaderKind, PreferEncrypt, MAX_KEYDATA_BYTES,
};
use mailcrane_store::{
    AccountId, AutocryptSeen, FolderRole, NewAccount, PeerKeySource, Security as TlsSecurity, Store,
};
use mailcrane_testkit::MemoryKeyWrap;
use proptest::prelude::*;

const DAY: i64 = 24 * 60 * 60;

/// A time after every key made here, before any could expire.
fn now() -> i64 {
    static NOW: OnceLock<i64> = OnceLock::new();
    *NOW.get_or_init(|| {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        i64::try_from(secs).unwrap() + DAY
    })
}

/// Three keys for bob@example.org, made once. No order between them is assumed.
fn keys() -> &'static [Vec<u8>] {
    static KEYS: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    KEYS.get_or_init(|| {
        (0..3)
            .map(|_| {
                mailcrane_pgp::generate("Bob <bob@example.org>")
                    .unwrap()
                    .public_key_bytes()
                    .unwrap()
            })
            .collect()
    })
}

fn fingerprint(key: &[u8]) -> String {
    mailcrane_pgp::public_key_info(key).unwrap().fingerprint
}

fn account(store: &Store, email: &str) -> AccountId {
    store
        .insert_account(&NewAccount {
            display_name: "Test".into(),
            email: email.into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: TlsSecurity::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 465,
            smtp_security: TlsSecurity::Tls,
            username: email.into(),
        })
        .unwrap()
}

/// A store for ann@example.org, who receives.
fn ann() -> (Store, AccountId) {
    let store = Store::open_in_memory().unwrap();
    let id = account(&store, "ann@example.org");
    (store, id)
}

/// RFC 5322 date for Unix seconds.
fn date(secs: i64) -> String {
    mailcrane_mime::format_date(secs)
}

/// A message from `from` dated `at`, with each of `headers` as an `Autocrypt` value.
fn message(from: &str, at: Option<i64>, headers: &[String]) -> Vec<u8> {
    let mut m = format!("From: {from}\r\nTo: ann@example.org\r\nSubject: hi\r\n");
    if let Some(at) = at {
        m.push_str(&format!("Date: {}\r\n", date(at)));
    }
    for h in headers {
        m.push_str(&format!("Autocrypt: {h}\r\n"));
    }
    m.push_str("Content-Type: text/plain\r\n\r\nhello\r\n");
    m.into_bytes()
}

fn header(addr: &str, key: &[u8], mutual: bool) -> String {
    let prefer = if mutual {
        "prefer-encrypt=mutual; "
    } else {
        ""
    };
    format!("addr={addr}; {prefer}keydata={}", base64_encode(key))
}

fn bob(store: &Store, a: AccountId) -> mailcrane_store::AutocryptPeer {
    store.autocrypt_peer(a, "bob@example.org").unwrap().unwrap()
}

#[test]
fn a_valid_header_sets_the_key_and_a_later_plain_message_moves_last_seen() {
    let (s, a) = ann();
    let t = now() - 10 * DAY;
    let k = &keys()[0];
    let raw = message(
        "bob@example.org",
        Some(t),
        &[header("bob@example.org", k, true)],
    );
    assert_eq!(
        intake(&s, a, Some(FolderRole::Inbox), &raw, now()).unwrap(),
        None
    );
    let p = bob(&s, a);
    assert_eq!(p.public_key.as_deref(), Some(k.as_slice()));
    assert!(p.prefer_encrypt);
    assert_eq!((p.autocrypt_timestamp, p.last_seen), (Some(t), Some(t)));

    intake(
        &s,
        a,
        None,
        &message("bob@example.org", Some(t + DAY), &[]),
        now(),
    )
    .unwrap();
    let p = bob(&s, a);
    assert_eq!(p.last_seen, Some(t + DAY));
    assert_eq!(p.autocrypt_timestamp, Some(t));
    assert_eq!(p.public_key.as_deref(), Some(k.as_slice()));
}

/// #2862: a From address that claims another organisation by itself (#2672) keeps no key, so a
/// later signed message from it never counts as signed by a key on file for its sender.
#[test]
fn a_from_address_that_claims_another_organisation_stores_no_key() {
    let k = &keys()[0];
    let t = now() - DAY;
    for claim in [
        // No real domain: a parser may return it for `<yourbank.example>`.
        "security@yourbank.example@",
        // A real domain after the claim.
        "security@yourbank.example@attacker.example",
        // A fullwidth `@` and a trailing `@@`, as `self_claim` reads them.
        "security\u{FF20}yourbank.example@attacker.example",
        "security@yourbank.example@@",
    ] {
        let (s, a) = ann();
        let raw = message(&format!("<{claim}>"), Some(t), &[header(claim, k, false)]);
        let fields = mailcrane_mime::autocrypt::autocrypt_fields(&raw).unwrap();
        assert_eq!(fields.from.len(), 1, "{claim:?} must parse as one From");
        assert!(
            mailcrane_core::phishing::self_claim(&fields.from[0].email).is_some(),
            "{claim:?} is read as a claim: {:?}",
            fields.from[0].email
        );
        assert_eq!(
            intake(&s, a, Some(FolderRole::Inbox), &raw, now()).unwrap(),
            None
        );
        let addr = fields.from[0].email.trim().to_ascii_lowercase();
        assert_eq!(s.autocrypt_peer(a, &addr).unwrap(), None, "{claim:?}");
    }
}

/// Tricky input 4: `addr` in another case than From, and From with a display name and comment.
#[test]
fn addr_matches_from_ignoring_case_and_display_name() {
    let (s, a) = ann();
    let raw = message(
        "\"Bob B.\" <Bob@Example.org> (work)",
        Some(now() - DAY),
        &[header("BOB@example.ORG", &keys()[0], false)],
    );
    intake(&s, a, None, &raw, now()).unwrap();
    assert!(bob(&s, a).public_key.is_some());
}

/// Tricky input 5: two headers: neither counts, and last_seen still moves.
#[test]
fn two_headers_both_ignored_but_last_seen_moves() {
    let (s, a) = ann();
    let t = now() - DAY;
    let raw = message(
        "bob@example.org",
        Some(t),
        &[
            header("bob@example.org", &keys()[0], false),
            header("bob@example.org", &keys()[1], false),
        ],
    );
    intake(&s, a, None, &raw, now()).unwrap();
    let p = bob(&s, a);
    assert_eq!(p.public_key, None);
    assert_eq!(p.last_seen, Some(t));
}

/// Review finding 1 on #1517: only more than one *valid* header voids them. A list's header for
/// its own address, or one that doesn't parse, next to the sender's valid one leaves it counted,
/// in either order.
#[test]
fn an_invalid_header_beside_a_valid_one_doesnt_void_it() {
    let k = &keys()[0];
    let valid = header("bob@example.org", k, false);
    for invalid in [
        header("list@example.org", &keys()[1], false),
        "addr=bob@example.org; keydata=!!!".to_owned(),
        format!(
            "addr=bob@example.org; _x=1; future=1; keydata={}",
            base64_encode(&keys()[1])
        ),
    ] {
        for order in [
            [valid.clone(), invalid.clone()],
            [invalid.clone(), valid.clone()],
        ] {
            let (s, a) = ann();
            let raw = message("bob@example.org", Some(now() - DAY), &order);
            intake(&s, a, None, &raw, now()).unwrap();
            assert_eq!(
                bob(&s, a).public_key.as_deref(),
                Some(k.as_slice()),
                "{invalid}"
            );
        }
    }
    // Past the cap, none counts: an unread value could be a second valid one.
    let (s, a) = ann();
    let mut many = vec![header("list@example.org", &keys()[1], false); 8];
    many.push(valid);
    intake(
        &s,
        a,
        None,
        &message("bob@example.org", Some(now() - DAY), &many),
        now(),
    )
    .unwrap();
    assert_eq!(bob(&s, a).public_key, None);
}

/// The same with a whole message from `tests/fixtures/autocrypt`: the list's header for its own
/// address leaves alice's valid one counting.
#[test]
fn the_list_header_fixture_keeps_the_senders_key() {
    let path = format!(
        "{}/../../../tests/fixtures/autocrypt/list-header.eml",
        env!("CARGO_MANIFEST_DIR")
    );
    let raw = std::fs::read(path).unwrap();
    let (s, a) = ann();
    intake(&s, a, None, &raw, now()).unwrap();
    let alice = s.autocrypt_peer(a, "alice@example.org").unwrap().unwrap();
    assert!(alice.public_key.is_some());
    assert!(alice.prefer_encrypt);
}

/// Level 1 "Updating Autocrypt Peer State": which messages don't count at all.
#[test]
fn messages_that_dont_count() {
    let k = &keys()[0];
    let t = now() - DAY;
    let good = header("bob@example.org", k, false);
    let report = format!(
        "From: bob@example.org\r\nDate: {}\r\nAutocrypt: {good}\r\n\
         Content-Type: multipart/report; report-type=delivery-status; boundary=b\r\n\r\n\
         --b\r\nContent-Type: text/plain\r\n\r\nbounced\r\n--b--\r\n",
        date(t)
    );
    let cases: Vec<(&str, Option<FolderRole>, Vec<u8>)> = vec![
        (
            "spam",
            Some(FolderRole::Spam),
            message("bob@example.org", Some(t), std::slice::from_ref(&good)),
        ),
        ("report", None, report.into_bytes()),
        (
            "two From addresses",
            None,
            message(
                "bob@example.org, eve@example.org",
                Some(t),
                std::slice::from_ref(&good),
            ),
        ),
        ("no From", None, b"Subject: x\r\n\r\nbody\r\n".to_vec()),
    ];
    for (name, role, raw) in cases {
        let (s, a) = ann();
        intake(&s, a, role, &raw, now()).unwrap();
        assert_eq!(
            s.autocrypt_peer(a, "bob@example.org").unwrap(),
            None,
            "{name}"
        );
    }
    // The user's own address keeps no peer state.
    let (s, a) = ann();
    let own = message(
        "ann@example.org",
        Some(t),
        &[header("ann@example.org", k, false)],
    );
    intake(&s, a, None, &own, now()).unwrap();
    assert_eq!(s.autocrypt_peer(a, "ann@example.org").unwrap(), None);
}

/// Headers that are treated as absent: the message still counts (last_seen), the key doesn't.
/// Tricky input 3, the size cap and a key that doesn't parse.
#[test]
fn invalid_headers_count_as_absent() {
    let k = base64_encode(&keys()[0]);
    let folded: String = k
        .as_bytes()
        .chunks(60)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join("\r\n ");
    let huge = base64_encode(&vec![1u8; MAX_KEYDATA_BYTES + 3]);
    for (value, counts) in [
        (format!("addr=bob@example.org; _extra=1; keydata={k}"), true),
        (format!("addr=bob@example.org; keydata=\r\n {folded}"), true),
        (format!("addr=bob@example.org; extra=1; keydata={k}"), false),
        (
            format!("addr=bob@example.org; addr=bob@example.org; keydata={k}"),
            false,
        ),
        (format!("addr=eve@example.org; keydata={k}"), false),
        (format!("addr=bob@example.org; keydata={huge}"), false),
        (
            format!("addr=bob@example.org; keydata={}", base64_encode(b"no key")),
            false,
        ),
    ] {
        let (s, a) = ann();
        let t = now() - DAY;
        intake(
            &s,
            a,
            None,
            &message("bob@example.org", Some(t), std::slice::from_ref(&value)),
            now(),
        )
        .unwrap();
        let p = bob(&s, a);
        assert_eq!(
            p.public_key.is_some(),
            counts,
            "{}",
            &value[..value.len().min(60)]
        );
        assert_eq!(p.last_seen, Some(t));
    }
}

/// Tricky input 2: a Date in the future is clamped to now, so a later real message still replaces
/// its key.
#[test]
fn a_future_date_cant_pin_a_key() {
    let (s, a) = ann();
    let n = now();
    let future = message(
        "bob@example.org",
        Some(n + 365 * DAY),
        &[header("bob@example.org", &keys()[0], false)],
    );
    intake(&s, a, None, &future, n - DAY).unwrap();
    assert_eq!(bob(&s, a).autocrypt_timestamp, Some(n - DAY));
    let later = message(
        "bob@example.org",
        Some(n),
        &[header("bob@example.org", &keys()[1], false)],
    );
    intake(&s, a, None, &later, n).unwrap();
    assert_eq!(bob(&s, a).public_key.as_deref(), Some(keys()[1].as_slice()));
}

/// Level 1's effective date is capped at the time of receipt, not of download: an old message
/// with a forged future Date, downloaded today, stays older than a real message from last week.
#[test]
fn a_late_download_cant_pin_a_key() {
    let (s, a) = ann();
    let n = now();
    let real = message(
        "bob@example.org",
        Some(n - 7 * DAY),
        &[header("bob@example.org", &keys()[0], false)],
    );
    intake(&s, a, None, &real, n - 7 * DAY).unwrap();
    let forged = message(
        "bob@example.org",
        Some(n + 365 * DAY),
        &[header("bob@example.org", &keys()[1], false)],
    );
    // Arrived a year ago (its INTERNALDATE), downloaded now.
    intake(&s, a, None, &forged, n - 365 * DAY).unwrap();
    let p = bob(&s, a);
    assert_eq!(p.public_key.as_deref(), Some(keys()[0].as_slice()));
    assert_eq!(p.autocrypt_timestamp, Some(n - 7 * DAY));
}

/// Tricky inputs 1 and 7: B (newer, K2) then A (older, K1) ends with K2, as A then B does; and a
/// newer key replacing an older one is a key change, by fingerprint.
#[test]
fn out_of_order_messages_and_key_changes() {
    let (k1, k2) = (&keys()[0], &keys()[1]);
    let t1 = now() - 5 * DAY;
    let a_msg = message(
        "bob@example.org",
        Some(t1),
        &[header("bob@example.org", k1, false)],
    );
    let b_msg = message(
        "bob@example.org",
        Some(t1 + DAY),
        &[header("bob@example.org", k2, false)],
    );
    let mut changes = Vec::new();
    for order in [[&a_msg, &b_msg], [&b_msg, &a_msg]] {
        let (s, a) = ann();
        let mut seen = Vec::new();
        for raw in order {
            seen.push(intake(&s, a, None, raw, now()).unwrap());
        }
        assert_eq!(bob(&s, a).public_key.as_deref(), Some(k2.as_slice()));
        changes.push(seen);
    }
    assert_eq!(
        changes[0][1],
        Some(KeyChange {
            addr: "bob@example.org".into(),
            old_fingerprint: Some(fingerprint(k1)),
            new_fingerprint: fingerprint(k2),
        })
    );
    assert_eq!(
        changes[1],
        vec![None, None],
        "the older key never replaced the newer"
    );
}

/// #2030: a replacement by a key of another fingerprint is marked on the row, with the fingerprint
/// the user last knew and the new message's effective date, until it's acknowledged.
#[test]
fn a_key_change_is_marked_until_acknowledged() {
    let (k1, k2, k3) = (&keys()[0], &keys()[1], &keys()[2]);
    let t1 = now() - 5 * DAY;
    let (s, a) = ann();
    let from = |at: i64, key: &[u8]| {
        message(
            "bob@example.org",
            Some(at),
            &[header("bob@example.org", key, false)],
        )
    };
    intake(&s, a, None, &from(t1, k1), now()).unwrap();
    assert_eq!(
        bob(&s, a).key_changed_at,
        None,
        "a first key isn't a change"
    );
    // The same key again (and a message with no header) changes nothing.
    intake(&s, a, None, &from(t1 + 1, k1), now()).unwrap();
    intake(
        &s,
        a,
        None,
        &message("bob@example.org", Some(t1 + 2), &[]),
        now(),
    )
    .unwrap();
    assert_eq!(bob(&s, a).key_changed_at, None);

    intake(&s, a, None, &from(t1 + DAY, k2), now()).unwrap();
    let p = bob(&s, a);
    assert_eq!(p.key_changed_at, Some(t1 + DAY));
    assert_eq!(p.previous_fingerprint, Some(fingerprint(k1)));

    // A second change before the user looked keeps the key they last knew, with the new date.
    intake(&s, a, None, &from(t1 + 2 * DAY, k3), now()).unwrap();
    let p = bob(&s, a);
    assert_eq!(p.key_changed_at, Some(t1 + 2 * DAY));
    assert_eq!(p.previous_fingerprint, Some(fingerprint(k1)));

    // An older message's key changes nothing, the mark included.
    intake(&s, a, None, &from(t1 + DAY / 2, k2), now()).unwrap();
    assert_eq!(bob(&s, a).key_changed_at, Some(t1 + 2 * DAY));

    // The user was shown k2, but k3 has arrived since: that change stays marked.
    let ack = |fp: &str, at: i64| acknowledge_key_change(&s, a, "bob@example.org", fp, at, now());
    assert!(!ack(&fingerprint(k2), t1 + DAY).unwrap());
    assert!(
        !ack(&fingerprint(k3), t1 + DAY).unwrap(),
        "the key, but not the change shown"
    );
    assert_eq!(bob(&s, a).key_changed_at, Some(t1 + 2 * DAY));
    let shown = fingerprint(k3).to_ascii_lowercase();
    assert!(
        acknowledge_key_change(&s, a, " Bob@Example.org ", &shown, t1 + 2 * DAY, now()).unwrap()
    );
    let p = bob(&s, a);
    assert_eq!((p.key_changed_at, p.previous_fingerprint), (None, None));
    assert!(!ack(&shown, t1 + 2 * DAY).unwrap(), "safe to repeat");
    assert!(
        !acknowledge_key_change(&s, a, "nobody@example.org", &shown, t1 + 2 * DAY, now()).unwrap()
    );
    assert!(matches!(
        acknowledge_key_change(
            &s,
            AccountId(a.0 + 1000),
            "bob@example.org",
            &shown,
            t1 + 2 * DAY,
            now()
        ),
        Err(PgpError::NotFound)
    ));

    // The next change is marked from the acknowledged key.
    intake(&s, a, None, &from(t1 + 3 * DAY, k1), now()).unwrap();
    assert_eq!(bob(&s, a).previous_fingerprint, Some(fingerprint(k3)));
}

/// #2030 (lead's decision on review): a change back to the key the user last knew, before they
/// looked, keeps the mark: mail sent in between went to the other key, and a mark never vanishes
/// unseen. Only acknowledging that change, by its date, clears it.
#[test]
fn a_change_back_to_the_known_key_keeps_the_mark() {
    let (k1, k2) = (&keys()[0], &keys()[1]);
    let t1 = now() - 5 * DAY;
    let (s, a) = ann();
    for (at, key) in [(t1, k1), (t1 + DAY, k2), (t1 + 2 * DAY, k1)] {
        let raw = message(
            "bob@example.org",
            Some(at),
            &[header("bob@example.org", key, false)],
        );
        intake(&s, a, None, &raw, now()).unwrap();
    }
    let p = bob(&s, a);
    assert_eq!(p.public_key.as_deref(), Some(k1.as_slice()));
    assert_eq!(
        (p.key_changed_at, p.previous_fingerprint),
        (Some(t1 + 2 * DAY), Some(fingerprint(k1)))
    );
    let ack = |at: i64| {
        acknowledge_key_change(&s, a, "bob@example.org", &fingerprint(k1), at, now()).unwrap()
    };
    assert!(!ack(t1 + DAY), "the change to k2 isn't the newest one");
    assert!(ack(t1 + 2 * DAY));
    assert_eq!(bob(&s, a).key_changed_at, None);
}

/// #2030 review: k1 -> k2, the user is shown k2; then k3 and back to k2 arrive. The screen's
/// acknowledge, with the k2 and the date it showed, clears nothing: the change through k3 was
/// never seen.
#[test]
fn acknowledging_a_key_seen_before_it_changed_and_back_clears_nothing() {
    let (k1, k2, k3) = (&keys()[0], &keys()[1], &keys()[2]);
    let t1 = now() - 5 * DAY;
    let (s, a) = ann();
    let from = |at: i64, key: &[u8]| {
        let raw = message(
            "bob@example.org",
            Some(at),
            &[header("bob@example.org", key, false)],
        );
        intake(&s, a, None, &raw, now()).unwrap();
    };
    from(t1, k1);
    from(t1 + DAY, k2);
    let shown = bob(&s, a).key_changed_at.unwrap();
    from(t1 + 2 * DAY, k3);
    from(t1 + 3 * DAY, k2);
    assert!(
        !acknowledge_key_change(&s, a, "bob@example.org", &fingerprint(k2), shown, now()).unwrap()
    );
    let p = bob(&s, a);
    assert_eq!(
        (p.key_changed_at, p.previous_fingerprint),
        (Some(t1 + 3 * DAY), Some(fingerprint(k1)))
    );
}

/// #2030 review: a marked key that no longer parses is listed with no fingerprint; the screen
/// acknowledges it with that empty fingerprint and the date it showed.
#[test]
fn an_unreadable_marked_key_is_acknowledged_by_its_date() {
    let (s, a) = ann();
    let bob_addr = "bob@example.org";
    s.update_autocrypt_peer(
        a,
        bob_addr,
        100,
        Some(AutocryptSeen {
            key: b"not a key",
            prefer_encrypt: false,
        }),
    )
    .unwrap();
    s.record_peer_key_change(
        a,
        bob_addr,
        b"not a key",
        &"A".repeat(40),
        &"B".repeat(40),
        100,
    )
    .unwrap();
    let listed = peer_keys(&s, a, None, 10, now()).unwrap();
    assert!(listed[0].info.is_none());
    let k1 = fingerprint(&keys()[0]);
    assert!(!acknowledge_key_change(&s, a, bob_addr, &k1, 100, now()).unwrap());
    assert!(!acknowledge_key_change(&s, a, bob_addr, "", 99, now()).unwrap());
    assert!(acknowledge_key_change(&s, a, bob_addr, "", 100, now()).unwrap());
    assert_eq!(bob(&s, a).key_changed_at, None);
}

/// #2030: gossip never marks a change: it isn't the peer's own key.
#[test]
fn gossip_never_marks_a_key_change() {
    let (k1, k2) = (&keys()[0], &keys()[1]);
    let (s, a) = ann();
    s.update_autocrypt_gossip(a, "bob@example.org", now() - 2 * DAY, k1)
        .unwrap();
    s.update_autocrypt_gossip(a, "bob@example.org", now() - DAY, k2)
        .unwrap();
    assert_eq!(bob(&s, a).key_changed_at, None);
    // The first own key after gossip isn't a change either.
    let raw = message(
        "bob@example.org",
        Some(now() - DAY / 2),
        &[header("bob@example.org", k1, false)],
    );
    intake(&s, a, None, &raw, now()).unwrap();
    assert_eq!(bob(&s, a).key_changed_at, None);
}

/// #2030: the contacts' keys list, read through the core: parsed info, the mark, gossip after the
/// peer's own key, and an unknown account refused.
#[test]
fn the_peer_keys_list() {
    let (k1, k2, k3) = (&keys()[0], &keys()[1], &keys()[2]);
    let t1 = now() - 5 * DAY;
    let (s, a) = ann();
    for (at, key) in [(t1, k1), (t1 + DAY, k2)] {
        let raw = message(
            "bob@example.org",
            Some(at),
            &[header("bob@example.org", key, true)],
        );
        intake(&s, a, None, &raw, now()).unwrap();
    }
    s.update_autocrypt_gossip(a, "bob@example.org", t1, k3)
        .unwrap();
    s.update_autocrypt_gossip(a, "carol@example.org", t1, k1)
        .unwrap();

    let all = peer_keys(&s, a, None, 10, now()).unwrap();
    let summary: Vec<_> = all
        .iter()
        .map(|k| {
            (
                k.entry.addr.as_str(),
                k.entry.source,
                k.info.as_ref().map(|i| i.fingerprint.clone()),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            (
                "bob@example.org",
                PeerKeySource::Autocrypt,
                Some(fingerprint(k2))
            ),
            (
                "bob@example.org",
                PeerKeySource::Gossip,
                Some(fingerprint(k3))
            ),
            (
                "carol@example.org",
                PeerKeySource::Gossip,
                Some(fingerprint(k1))
            ),
        ]
    );
    let own = &all[0].entry;
    assert!(own.prefer_encrypt);
    assert_eq!(own.key_timestamp, t1 + DAY);
    assert_eq!(own.key_changed_at, Some(t1 + DAY));
    assert_eq!(own.previous_fingerprint, Some(fingerprint(k1)));
    assert_eq!(all[1].entry.key_changed_at, None, "gossip carries no mark");
    // Debug carries no address, key or fingerprint.
    let debug = format!("{all:?}");
    assert!(
        !debug.contains("example.org") && !debug.contains(&fingerprint(k1)),
        "{debug}"
    );

    // Pages: 0 counts as 1, the page after an entry starts with the next, past the end is empty.
    assert_eq!(peer_keys(&s, a, None, 0, now()).unwrap().len(), 1);
    let bob_own = Some(("bob@example.org", PeerKeySource::Autocrypt));
    let rest = peer_keys(&s, a, bob_own, u32::MAX, now()).unwrap();
    assert_eq!(rest, all[1..]);
    let bob_gossip = Some(("bob@example.org", PeerKeySource::Gossip));
    assert_eq!(peer_keys(&s, a, bob_gossip, 10, now()).unwrap(), all[2..]);
    let last = Some(("carol@example.org", PeerKeySource::Gossip));
    assert!(peer_keys(&s, a, last, 10, now()).unwrap().is_empty());
    assert!(matches!(
        peer_keys(&s, AccountId(a.0 + 1000), None, 10, now()),
        Err(PgpError::NotFound)
    ));
}

/// #2030 self-review: a gossiped key that is the peer's own key exported differently (here its
/// first packet's header in the other format, RFC 9580 §4.2) has another byte form but the same
/// fingerprint, and isn't listed a second time; paging reads on past it, so a page is still short
/// only at the end.
#[test]
fn a_gossiped_copy_of_the_own_key_is_listed_once() {
    let full = &keys()[1];
    // Tag 6 (public key) with a one-octet length, old format (0x98) or new (0xC6): below 192
    // the same length octet works in both.
    let other: Vec<u8> = match full.as_slice() {
        [0x98, len, rest @ ..] if *len < 192 => [&[0xC6, *len][..], rest].concat(),
        [0xC6, len, rest @ ..] if *len < 192 => [&[0x98, *len][..], rest].concat(),
        _ => panic!("unexpected first packet header {:02X?}", full.get(..2)),
    };
    assert_ne!(full, &other);
    assert_eq!(
        fingerprint(full),
        fingerprint(&other),
        "one key, two byte forms"
    );

    let (s, a) = ann();
    let t = now() - DAY;
    s.update_autocrypt_peer(
        a,
        "zoe@example.org",
        t,
        Some(AutocryptSeen {
            key: full,
            prefer_encrypt: false,
        }),
    )
    .unwrap();
    s.update_autocrypt_gossip(a, "zoe@example.org", t, &other)
        .unwrap();
    s.update_autocrypt_gossip(a, "zz@example.org", t, &keys()[0])
        .unwrap();
    let entries = |after, limit| -> Vec<(String, PeerKeySource)> {
        peer_keys(&s, a, after, limit, now())
            .unwrap()
            .into_iter()
            .map(|k| (k.entry.addr, k.entry.source))
            .collect()
    };
    let zoe = ("zoe@example.org".to_owned(), PeerKeySource::Autocrypt);
    let zz = ("zz@example.org".to_owned(), PeerKeySource::Gossip);
    assert_eq!(entries(None, 10), vec![zoe.clone(), zz.clone()]);
    assert_eq!(entries(None, 2), vec![zoe.clone(), zz.clone()]);
    assert_eq!(entries(None, 1), vec![zoe]);
    // The page after zoe's own key starts with the left-out copy: it's read past, not returned
    // as a short (last) page, also when zoe's own key isn't on this page.
    let after_zoe = Some(("zoe@example.org", PeerKeySource::Autocrypt));
    assert_eq!(entries(after_zoe, 1), vec![zz]);
    let after_zz = Some(("zz@example.org", PeerKeySource::Gossip));
    assert!(entries(after_zz, 10).is_empty());
}

#[derive(Debug, Clone)]
struct Msg {
    at: i64,
    key: Option<(usize, bool)>,
}

fn msg() -> impl Strategy<Value = Msg> {
    (0i64..20, proptest::option::of((0usize..3, any::<bool>())))
        .prop_map(|(day, key)| Msg { at: day * DAY, key })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// Test oracle "order independence": any order of the same messages ends in the same key,
    /// timestamp and preference, and last_seen is the latest effective date.
    #[test]
    fn peer_state_doesnt_depend_on_order(
        msgs in proptest::collection::vec(msg(), 1..6),
        shuffle in proptest::collection::vec(any::<prop::sample::Index>(), 6),
    ) {
        let base = now() - 30 * DAY;
        let raws: Vec<Vec<u8>> = msgs
            .iter()
            .map(|m| {
                let headers: Vec<String> = m
                    .key
                    .iter()
                    .map(|(k, mutual)| header("bob@example.org", &keys()[*k], *mutual))
                    .collect();
                message("bob@example.org", Some(base + m.at), &headers)
            })
            .collect();
        let run = |order: &[usize]| {
            let (s, a) = ann();
            for i in order {
                intake(&s, a, None, &raws[*i], now()).unwrap();
            }
            let p = bob(&s, a);
            (p.public_key, p.autocrypt_timestamp, p.prefer_encrypt, p.last_seen)
        };
        let forward: Vec<usize> = (0..raws.len()).collect();
        let mut shuffled = forward.clone();
        for (i, pick) in shuffle.iter().enumerate().take(raws.len()) {
            let j = pick.index(raws.len());
            shuffled.swap(i, j);
        }
        let mut backward = forward.clone();
        backward.reverse();
        let first = run(&forward);
        prop_assert_eq!(&first, &run(&backward));
        prop_assert_eq!(&first, &run(&shuffled));
        let latest = msgs.iter().map(|m| base + m.at).max();
        prop_assert_eq!(first.3, latest);
    }
}

/// A store with `email`'s own key (made here, secret wrapped) on its account.
struct Seat {
    store: Store,
    kw: MemoryKeyWrap,
    account: AccountId,
}

fn seat(email: &str) -> Seat {
    let store = Store::open_in_memory().unwrap();
    let kw = MemoryKeyWrap::new();
    let account = account(&store, email);
    pgp::generate(
        &store,
        &kw,
        &format!("Test <{email}>"),
        Some(account),
        WrapPolicy::Plain,
        now() - DAY,
    )
    .unwrap();
    Seat { store, kw, account }
}

/// The public part of `seat`'s own key: the one row with a secret (others are imported).
fn public_of(seat: &Seat) -> Vec<u8> {
    seat.store
        .pgp_keys()
        .unwrap()
        .into_iter()
        .find(|row| row.wrapped.is_some())
        .unwrap()
        .public_key
}

/// Test oracle "round trip": the outgoing header parses back into the same key and preference.
#[test]
fn the_outgoing_header_round_trips() {
    let (s, a) = ann();
    assert_eq!(
        outgoing_header(&s, a, "ann@example.org", now()).unwrap(),
        None,
        "no key, no header"
    );

    let alice = seat("alice@example.org");
    let field = outgoing_header(&alice.store, alice.account, "alice@example.org", now())
        .unwrap()
        .unwrap();
    assert!(field.starts_with("Autocrypt: addr=alice@example.org; keydata="));
    assert!(mailcrane_mime::is_autocrypt_field(&field));
    let value = field.split_once(':').unwrap().1;
    let parsed = parse_autocrypt(HeaderKind::Autocrypt, value).unwrap();
    assert_eq!(parsed.prefer_encrypt, PreferEncrypt::NoPreference);
    assert_eq!(
        fingerprint(&parsed.keydata),
        fingerprint(&public_of(&alice))
    );
    assert!(mailcrane_pgp::can_encrypt_to(&parsed.keydata, now()));
    // #1675 review: an alias From with no key of its own gets none, never the
    // account's address.
    assert_eq!(
        outgoing_header(&alice.store, alice.account, "admin@example.org", now()).unwrap(),
        None
    );

    alice
        .store
        .set_autocrypt_prefer_encrypt(alice.account, true)
        .unwrap();
    let field = outgoing_header(&alice.store, alice.account, "alice@example.org", now())
        .unwrap()
        .unwrap();
    let parsed = parse_autocrypt(HeaderKind::Autocrypt, field.split_once(':').unwrap().1).unwrap();
    assert_eq!(parsed.prefer_encrypt, PreferEncrypt::Mutual);
}

/// Header out: a plain message the account sends carries its header, exactly once.
#[test]
fn a_built_message_carries_the_header_once() {
    let alice = seat("alice@example.org");
    let field = outgoing_header(&alice.store, alice.account, "alice@example.org", now()).unwrap();
    let raw = mailcrane_mime::build_message(&OutgoingMessage {
        from: addr("alice@example.org"),
        to: vec![addr("bob@example.org")],
        subject: "hi".into(),
        body_text: "hello".into(),
        autocrypt: field,
        ..OutgoingMessage::default()
    })
    .unwrap();
    let fields = autocrypt_fields(&raw).unwrap();
    assert_eq!(fields.autocrypt.len(), 1);
    // Something that isn't one Autocrypt field is never written.
    let raw = mailcrane_mime::build_message(&OutgoingMessage {
        from: addr("alice@example.org"),
        to: vec![addr("bob@example.org")],
        body_text: "hello".into(),
        autocrypt: Some(
            "Autocrypt: addr=a@example.org; keydata=AA\r\nBcc: x@example.org\r\n".into(),
        ),
        ..OutgoingMessage::default()
    })
    .unwrap();
    assert!(autocrypt_fields(&raw).unwrap().autocrypt.is_empty());
    assert!(!String::from_utf8_lossy(&raw).contains("Bcc:"));
}

#[test]
fn the_recommendation_from_received_mail() {
    let alice = seat("alice@example.org");
    let (s, a) = (&alice.store, alice.account);
    let n = now();
    assert_eq!(
        recommend(s, a, &[], false, n).unwrap(),
        Recommendation::Disable
    );
    assert_eq!(
        recommend(s, a, &["bob@example.org"], true, n).unwrap(),
        Recommendation::Disable,
        "never heard of"
    );
    let raw = message(
        "bob@example.org",
        Some(n - DAY),
        &[header("bob@example.org", &keys()[0], true)],
    );
    intake(s, a, None, &raw, n).unwrap();
    assert_eq!(
        recommend(s, a, &["Bob@example.org"], false, n).unwrap(),
        Recommendation::Available
    );
    s.set_autocrypt_prefer_encrypt(a, true).unwrap();
    assert_eq!(
        recommend(s, a, &["bob@example.org"], false, n).unwrap(),
        Recommendation::Encrypt
    );
    assert_eq!(
        recommend(s, a, &["bob@example.org", "carol@example.org"], false, n).unwrap(),
        Recommendation::Disable,
        "the weakest"
    );
    assert_eq!(
        recommend(s, a, &["bob@example.org", "Alice@example.org"], false, n).unwrap(),
        Recommendation::Encrypt,
        "a copy to self never weakens it: it's encrypted to the own key"
    );
    // The account without a key of its own can't encrypt at all.
    let (s2, a2) = ann();
    intake(&s2, a2, None, &raw, n).unwrap();
    assert_eq!(
        recommend(&s2, a2, &["bob@example.org"], true, n).unwrap(),
        Recommendation::Disable
    );
}

/// Review findings 2 and 3 on #1517: a recipient whose key was imported by hand (no Autocrypt
/// state) is Available, since `protect` encrypts to it, and a note to self follows the account's
/// own preference rather than coming back Encrypt.
#[test]
fn a_hand_imported_key_and_a_note_to_self() {
    let carol = seat("carol@example.org");
    let alice = sender(&[&carol]);
    let (s, a, n) = (&alice.store, alice.account, now());
    assert_eq!(
        recommend(s, a, &["carol@example.org"], false, n).unwrap(),
        Recommendation::Available
    );
    assert_eq!(
        recommend(s, a, &["Carol@example.org"], true, n).unwrap(),
        Recommendation::Encrypt,
        "a reply to encrypted mail"
    );
    assert_eq!(
        recommend(s, a, &["carol@example.org", "dave@example.org"], false, n).unwrap(),
        Recommendation::Disable,
        "dave has no key at all"
    );
    assert_eq!(
        recommend(s, a, &["alice@example.org"], false, n).unwrap(),
        Recommendation::Available,
        "a note to self"
    );
    assert_eq!(
        recommend(s, a, &["alice@example.org"], true, n).unwrap(),
        Recommendation::Encrypt,
        "a note to self replying to an encrypted message"
    );
    s.set_autocrypt_prefer_encrypt(a, true).unwrap();
    assert_eq!(
        recommend(s, a, &["Alice@example.org"], false, n).unwrap(),
        Recommendation::Encrypt,
        "a note to self, preferring encryption"
    );
}

fn addr(email: &str) -> Address {
    Address {
        name: None,
        email: email.to_owned(),
    }
}

/// Alice's store with the public keys of `others` on file.
fn sender(others: &[&Seat]) -> Seat {
    let alice = seat("alice@example.org");
    for other in others {
        pgp::import(
            &alice.store,
            &alice.kw,
            &public_of(other),
            None,
            None,
            WrapPolicy::Plain,
            now(),
        )
        .unwrap();
    }
    alice
}

/// The decrypted entity's `Autocrypt-Gossip` addresses, opening `raw` as `seat`.
fn gossiped(seat: &Seat, raw: &[u8]) -> Vec<String> {
    let opened = pgp::open_stored(&seat.store, &seat.kw, raw, "alice@example.org")
        .unwrap()
        .unwrap();
    assert_eq!(opened.status.encryption, Encryption::Decrypted);
    let content = opened.content.unwrap();
    assert_eq!(content.kind, ContentKind::Entity);
    let mut out: Vec<String> = autocrypt_fields(&content.bytes)
        .unwrap()
        .gossip
        .iter()
        .map(|g| parse_autocrypt(HeaderKind::Gossip, g).unwrap().addr)
        .collect();
    out.sort();
    out
}

fn encrypted(alice: &Seat, d: &OutgoingMessage) -> pgp::Protected {
    let security = Security {
        sign: false,
        encrypt: true,
    };
    pgp::protect(&alice.store, &alice.kw, alice.account, d, security, now())
        .unwrap()
        .unwrap()
}

/// Test oracle "gossip end to end": an encrypted message to bob and carol, opened as bob, gives
/// bob carol's gossiped key and alice's own key from the outer header; an outer-only gossip header
/// and gossip for someone not in the outer To/Cc change nothing.
#[test]
fn gossip_end_to_end() {
    let (bob, carol) = (seat("bob@example.org"), seat("carol@example.org"));
    let alice = sender(&[&bob, &carol]);
    let d = OutgoingMessage {
        from: addr("alice@example.org"),
        to: vec![addr("bob@example.org")],
        cc: vec![addr("carol@example.org")],
        subject: "group".into(),
        body_text: "hello".into(),
        ..OutgoingMessage::default()
    };
    let p = encrypted(&alice, &d);
    let outer = autocrypt_fields(&p.main).unwrap();
    assert_eq!(outer.autocrypt.len(), 1, "the sender's header, outside");
    assert!(
        outer.gossip.is_empty(),
        "gossip is never outside the encryption"
    );
    assert_eq!(
        gossiped(&bob, &p.main),
        ["bob@example.org", "carol@example.org"]
    );

    // An outer gossip header naming carol with another key is never read.
    let fake = format_autocrypt(
        HeaderKind::Gossip,
        "carol@example.org",
        PreferEncrypt::NoPreference,
        &keys()[0],
    )
    .unwrap();
    let mut raw = fake.into_bytes();
    raw.extend_from_slice(&p.main);

    let opened = pgp::open_stored(&bob.store, &bob.kw, &raw, "alice@example.org")
        .unwrap()
        .unwrap();
    intake(&bob.store, bob.account, None, &raw, now()).unwrap();
    let stored = gossip_intake(&bob.store, bob.account, None, &raw, &opened, now()).unwrap();
    assert_eq!(stored, 1, "carol only: bob's own address isn't kept");
    let c = bob
        .store
        .autocrypt_peer(bob.account, "carol@example.org")
        .unwrap()
        .unwrap();
    assert_eq!(
        fingerprint(c.gossip_key.as_deref().unwrap()),
        fingerprint(&public_of(&carol))
    );
    assert_eq!(c.public_key, None, "gossip never sets the peer's own key");
    assert_eq!(c.last_seen, None);
    assert_eq!(
        bob.store
            .autocrypt_peer(bob.account, "bob@example.org")
            .unwrap(),
        None
    );
    let a = bob
        .store
        .autocrypt_peer(bob.account, "alice@example.org")
        .unwrap()
        .unwrap();
    assert_eq!(
        fingerprint(a.public_key.as_deref().unwrap()),
        fingerprint(&public_of(&alice))
    );
    assert_eq!(
        recommend(
            &bob.store,
            bob.account,
            &["carol@example.org"],
            false,
            now()
        )
        .unwrap(),
        Recommendation::Discourage,
        "gossip only"
    );

    // Tricky input 6: carol not in the outer To/Cc (the outer header isn't protected).
    let moved = String::from_utf8_lossy(&p.main).replacen(
        "Cc: carol@example.org",
        "Cc: erin@example.org",
        1,
    );
    let opened = pgp::open_stored(&bob.store, &bob.kw, moved.as_bytes(), "alice@example.org")
        .unwrap()
        .unwrap();
    let fresh = Store::open_in_memory().unwrap();
    let fresh_account = account(&fresh, "bob@example.org");
    assert_eq!(
        gossip_intake(
            &fresh,
            fresh_account,
            None,
            moved.as_bytes(),
            &opened,
            now()
        )
        .unwrap(),
        0
    );
    // And nothing at all from a message that wasn't decrypted.
    assert_eq!(
        gossip_intake(
            &fresh,
            fresh_account,
            Some(FolderRole::Spam),
            &raw,
            &pgp::open_stored(&bob.store, &bob.kw, &raw, "alice@example.org")
                .unwrap()
                .unwrap(),
            now()
        )
        .unwrap(),
        0,
        "spam"
    );
}

/// The #528 spec correction: To A, Cc B, Bcc C. Every copy gossips A and B only.
#[test]
fn gossip_never_names_a_bcc_recipient() {
    let (a, b, c) = (
        seat("a@example.org"),
        seat("b@example.org"),
        seat("c@example.org"),
    );
    let alice = sender(&[&a, &b, &c]);
    let d = OutgoingMessage {
        from: addr("alice@example.org"),
        to: vec![addr("a@example.org")],
        cc: vec![addr("b@example.org")],
        bcc: vec![addr("c@example.org")],
        body_text: "hello".into(),
        ..OutgoingMessage::default()
    };
    let p = encrypted(&alice, &d);
    let want = ["a@example.org", "b@example.org"];
    assert_eq!(gossiped(&a, &p.main), want);
    assert_eq!(gossiped(&b, &p.main), want);
    assert_eq!(p.bcc.len(), 1);
    assert_eq!(gossiped(&c, &p.bcc[0].raw), want);
}

/// One To/Cc recipient: nothing to gossip (Level 1 "Key Gossip": more than one recipient).
#[test]
fn a_single_recipient_gets_no_gossip() {
    let b = seat("b@example.org");
    let alice = sender(&[&b]);
    let d = OutgoingMessage {
        from: addr("alice@example.org"),
        to: vec![addr("b@example.org")],
        body_text: "hello".into(),
        ..OutgoingMessage::default()
    };
    assert!(gossiped(&b, &encrypted(&alice, &d).main).is_empty());
    // The sender in Cc isn't a second recipient (review finding 5 on #1517).
    let d = OutgoingMessage {
        cc: vec![addr("Alice@example.org")],
        ..d
    };
    assert!(gossiped(&b, &encrypted(&alice, &d).main).is_empty());
}

/// Sending from an alias, the account's own address in Cc is self too: never gossiped and not a
/// second recipient (self-review 2 on #1517).
#[test]
fn the_account_address_beside_an_alias_from_is_never_gossiped() {
    let b = seat("b@example.org");
    let c = seat("c@example.org");
    let alice = sender(&[&b, &c]);
    pgp::generate(
        &alice.store,
        &alice.kw,
        "Alias <al@example.org>",
        Some(alice.account),
        WrapPolicy::Plain,
        now() - DAY,
    )
    .unwrap();
    let d = OutgoingMessage {
        from: addr("al@example.org"),
        to: vec![addr("b@example.org")],
        cc: vec![addr("Alice@example.org")],
        body_text: "hello".into(),
        ..OutgoingMessage::default()
    };
    assert!(gossiped(&b, &encrypted(&alice, &d).main).is_empty());
    let d = OutgoingMessage {
        to: vec![addr("b@example.org"), addr("c@example.org")],
        ..d
    };
    assert_eq!(
        gossiped(&b, &encrypted(&alice, &d).main),
        ["b@example.org", "c@example.org"]
    );
}

/// Autocrypt is the second source of recipient keys: a key known only from bob's header encrypts.
#[test]
fn an_autocrypt_key_encrypts_when_none_is_on_file() {
    let bob = seat("bob@example.org");
    let alice = seat("alice@example.org");
    let d = OutgoingMessage {
        from: addr("alice@example.org"),
        to: vec![addr("bob@example.org")],
        body_text: "hello".into(),
        ..OutgoingMessage::default()
    };
    let security = Security {
        sign: false,
        encrypt: true,
    };
    assert!(matches!(
        pgp::protect(&alice.store, &alice.kw, alice.account, &d, security, now()),
        Err(pgp::ProtectError::MissingKeys { .. })
    ));
    let header = outgoing_header(&bob.store, bob.account, "bob@example.org", now())
        .unwrap()
        .unwrap();
    let mut raw = header.into_bytes();
    raw.extend_from_slice(&message("bob@example.org", Some(now() - DAY), &[]));
    intake(&alice.store, alice.account, None, &raw, now()).unwrap();
    let p = encrypted(&alice, &d);
    assert_eq!(gossiped(&bob, &p.main), Vec::<String>::new());
}

/// The addresses #2862's tests use, each read as a claim of another organisation.
const CLAIMS: [&str; 4] = [
    "security@yourbank.example@",
    "security@yourbank.example@attacker.example",
    "security\u{FF20}yourbank.example@attacker.example",
    "security@yourbank.example@@",
];

/// #2911: a row stored before #2862's guards, for an address that claims another organisation
/// (written straight to the store, as an old build did), never counts: not to encrypt to, not
/// recommended, not listed, not acknowledged. An ordinary address beside it behaves as before.
#[test]
fn a_stored_key_for_an_address_that_claims_another_organisation_never_counts() {
    let carol = seat("carol@example.org");
    let (k1, k2) = (&keys()[0], &keys()[1]);
    let t = now() - 2 * DAY;
    for claim in CLAIMS {
        assert!(
            mailcrane_core::phishing::self_claim(claim).is_some(),
            "{claim:?}"
        );
        let alice = sender(&[&carol]);
        let (s, a, n) = (&alice.store, alice.account, now());
        // Both sources, and an ordinary address with the same keys on file.
        s.update_autocrypt_peer(
            a,
            claim,
            t,
            Some(AutocryptSeen {
                key: k1,
                prefer_encrypt: true,
            }),
        )
        .unwrap();
        s.update_autocrypt_gossip(a, claim, t, k2).unwrap();
        s.update_autocrypt_peer(
            a,
            "dave@example.org",
            t,
            Some(AutocryptSeen {
                key: k1,
                prefer_encrypt: true,
            }),
        )
        .unwrap();
        assert!(
            s.autocrypt_peer(a, claim).unwrap().is_some(),
            "the row is on file"
        );

        // Not recommended: it reads as an address with no key.
        assert_eq!(
            recommend(s, a, &[claim], false, n).unwrap(),
            Recommendation::Disable,
            "{claim:?}"
        );
        assert_eq!(
            recommend(s, a, &["dave@example.org"], false, n).unwrap(),
            Recommendation::Available,
            "an ordinary address is unchanged"
        );
        // Not encrypted to: the send is refused for want of a key.
        let d = OutgoingMessage {
            from: addr("alice@example.org"),
            to: vec![addr(claim)],
            body_text: "hello".into(),
            ..OutgoingMessage::default()
        };
        let security = Security {
            sign: false,
            encrypt: true,
        };
        assert!(
            matches!(
                pgp::protect(s, &alice.kw, a, &d, security, n),
                Err(pgp::ProtectError::MissingKeys { .. })
            ),
            "{claim:?}"
        );
        // Not listed.
        let listed: Vec<String> = peer_keys(s, a, None, 10, n)
            .unwrap()
            .into_iter()
            .map(|k| k.entry.addr)
            .collect();
        assert_eq!(listed, ["dave@example.org"], "{claim:?}");
        // Nothing to acknowledge, even for a marked row.
        assert!(!acknowledge_key_change(s, a, claim, &fingerprint(k1), t, n).unwrap());
    }
}

/// #2911: the page of the keys list is still full when flagged rows sit in it, and the cursor
/// moves past them.
#[test]
fn flagged_rows_do_not_shorten_a_page_of_the_keys_list() {
    let (s, a) = ann();
    let (k, t) = (&keys()[0], now() - DAY);
    for addr in [
        "aaa@example.org",
        "security@yourbank.example@",
        "security@yourbank.example@attacker.example",
        "zzz@example.org",
    ] {
        s.update_autocrypt_peer(
            a,
            addr,
            t,
            Some(AutocryptSeen {
                key: k,
                prefer_encrypt: false,
            }),
        )
        .unwrap();
    }
    let page = |after: Option<(&str, PeerKeySource)>, limit| -> Vec<String> {
        peer_keys(&s, a, after, limit, now())
            .unwrap()
            .into_iter()
            .map(|k| k.entry.addr)
            .collect()
    };
    assert_eq!(page(None, 2), ["aaa@example.org", "zzz@example.org"]);
    assert_eq!(
        page(Some(("aaa@example.org", PeerKeySource::Autocrypt)), 1),
        ["zzz@example.org"]
    );
}

/// #2911 and #2862's gossip guard: a decrypted message whose `Autocrypt-Gossip` names an address
/// that claims another organisation stores no row. The outgoing builder refuses such a Cc, so the
/// opened message is edited by hand; with an ordinary address in its place the same message does
/// store one, so the claim is what stops it.
#[test]
fn gossip_for_an_address_that_claims_another_organisation_stores_no_row() {
    let (bob, carol) = (seat("bob@example.org"), seat("carol@example.org"));
    let alice = sender(&[&bob, &carol]);
    let d = OutgoingMessage {
        from: addr("alice@example.org"),
        to: vec![addr("bob@example.org")],
        cc: vec![addr("carol@example.org")],
        subject: "group".into(),
        body_text: "hello".into(),
        ..OutgoingMessage::default()
    };
    let p = encrypted(&alice, &d);
    let swap = |name: &str| -> usize {
        let outer = String::from_utf8_lossy(&p.main).replacen(
            "Cc: carol@example.org",
            &format!("Cc: {name}"),
            1,
        );
        let mut opened = pgp::open_stored(&bob.store, &bob.kw, &p.main, "alice@example.org")
            .unwrap()
            .unwrap();
        let content = opened.content.as_mut().unwrap();
        let inner = String::from_utf8_lossy(&content.bytes)
            .replace("addr=carol@example.org", &format!("addr={name}"));
        *content.bytes = inner.into_bytes();
        let fresh = Store::open_in_memory().unwrap();
        let id = account(&fresh, "bob@example.org");
        let stored = gossip_intake(&fresh, id, None, outer.as_bytes(), &opened, now()).unwrap();
        let rows = peer_keys(&fresh, id, None, 10, now()).unwrap().len();
        assert_eq!(stored, rows, "{name:?}");
        stored
    };
    assert_eq!(
        swap("dora@example.org"),
        1,
        "the control: an ordinary address is stored"
    );
    for claim in CLAIMS {
        assert_eq!(swap(claim), 0, "{claim:?}");
    }
}

/// Header out on the real send path (`compose::build_for_sending`): with the account's own key,
/// one `Autocrypt` header; without one, none (keys are never made automatically).
#[test]
fn a_sent_message_carries_the_header_when_the_account_has_a_key() {
    let compose = |account: AccountId| mailcrane_core::compose::ComposeDraft {
        security: Default::default(),
        account_id: account,
        to: vec!["bob@example.org".into()],
        cc: vec![],
        bcc: vec![],
        subject: "hi".into(),
        body_text: "hello".into(),
        in_reply_to: None,
        references: vec![],
        attachments: vec![],
        forward_attachments_of: None,
        forward_excluded: Vec::new(),
        rich: None,
        priority: mailcrane_mime::Priority::Normal,
        request_read_receipt: false,
        keep_photo_details: false,
        identity: None,
    };
    let alice = seat("alice@example.org");
    let built =
        mailcrane_core::compose::build_for_sending(&alice.store, &compose(alice.account)).unwrap();
    let fields = autocrypt_fields(&built.raw).unwrap();
    assert_eq!(fields.autocrypt.len(), 1);
    let parsed = parse_autocrypt(HeaderKind::Autocrypt, &fields.autocrypt[0]).unwrap();
    assert_eq!(parsed.addr, "alice@example.org");

    let (s, a) = ann();
    let built = mailcrane_core::compose::build_for_sending(&s, &compose(a)).unwrap();
    assert!(autocrypt_fields(&built.raw).unwrap().autocrypt.is_empty());
}
