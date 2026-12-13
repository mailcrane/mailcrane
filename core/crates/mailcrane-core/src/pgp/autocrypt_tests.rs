//! The Level 1 recommendation table and the small rules (#528). Every address is on example.org.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use Recommendation::{Available, Disable, Discourage, Encrypt};

const DAY: i64 = 24 * 60 * 60;

/// A key that can be encrypted to, and the time to judge it at.
fn key() -> (Vec<u8>, i64) {
    let secret = mailcrane_pgp::generate("Bob <bob@example.org>").unwrap();
    (
        secret.public_key_bytes().unwrap(),
        secret.info().created_at + 100 * DAY,
    )
}

fn peer(
    public_key: Option<&[u8]>,
    prefer_encrypt: bool,
    autocrypt_timestamp: Option<i64>,
    last_seen: Option<i64>,
    gossip_key: Option<&[u8]>,
) -> AutocryptPeer {
    AutocryptPeer {
        addr: "bob@example.org".into(),
        last_seen,
        autocrypt_timestamp,
        public_key: public_key.map(<[u8]>::to_vec),
        prefer_encrypt,
        gossip_timestamp: gossip_key.map(|_| 1),
        gossip_key: gossip_key.map(<[u8]>::to_vec),
        key_changed_at: None,
        previous_fingerprint: None,
    }
}

/// Level 1 "Provide a recommendation", each row a case from its steps: (peer, own mutual, reply to
/// an encrypted message, expected).
#[test]
fn the_level_1_recommendation_table() {
    let (k, now) = key();
    let t = now - 10 * DAY;
    let k = Some(k.as_slice());
    let unusable = Some(&b"not a key"[..]);
    let rows: Vec<(Option<AutocryptPeer>, bool, bool, Recommendation)> = vec![
        // No peer state at all: disable.
        (None, true, false, Disable),
        (None, true, true, Disable),
        // A row from a message without a header: no key, disable.
        (
            Some(peer(None, false, None, Some(t), None)),
            true,
            true,
            Disable,
        ),
        // A key that can't be encrypted to: disable, even for a reply.
        (
            Some(peer(unusable, true, Some(t), Some(t), None)),
            true,
            true,
            Disable,
        ),
        // A fresh key: available; encrypt when both sides say mutual.
        (
            Some(peer(k, false, Some(t), Some(t), None)),
            true,
            false,
            Available,
        ),
        (
            Some(peer(k, true, Some(t), Some(t), None)),
            false,
            false,
            Available,
        ),
        (
            Some(peer(k, true, Some(t), Some(t), None)),
            true,
            false,
            Encrypt,
        ),
        // A reply to an encrypted message: encrypt.
        (
            Some(peer(k, false, Some(t), Some(t), None)),
            false,
            true,
            Encrypt,
        ),
        // Stale: last_seen more than 35 days after the header's message: discourage, even mutual.
        (
            Some(peer(k, true, Some(t - 36 * DAY), Some(t), None)),
            true,
            false,
            Discourage,
        ),
        // Exactly 35 days isn't more than 35.
        (
            Some(peer(k, false, Some(t - 35 * DAY), Some(t), None)),
            false,
            false,
            Available,
        ),
        // Stale, but a reply to an encrypted message: encrypt.
        (
            Some(peer(k, false, Some(t - 36 * DAY), Some(t), None)),
            false,
            true,
            Encrypt,
        ),
        // Gossip only: discourage; a reply makes it encrypt.
        (
            Some(peer(None, false, None, None, k)),
            true,
            false,
            Discourage,
        ),
        (Some(peer(None, false, None, None, k)), true, true, Encrypt),
        // An unusable gossiped key: disable.
        (
            Some(peer(None, false, None, None, unusable)),
            true,
            true,
            Disable,
        ),
        // The peer's own key wins over gossip, so an unusable own key is disable.
        (
            Some(peer(unusable, false, Some(t), Some(t), k)),
            true,
            false,
            Disable,
        ),
    ];
    for (i, (p, own_mutual, reply, want)) in rows.into_iter().enumerate() {
        assert_eq!(
            for_peer(p.as_ref(), false, own_mutual, reply, now),
            want,
            "row {i}"
        );
    }
}

/// A key imported by hand makes encryption possible whatever the Autocrypt state: never Disable
/// (review finding 2 on #1517). The reply and mutual rules still apply on top.
#[test]
fn a_key_on_file_is_at_least_available() {
    let (k, now) = key();
    let t = now - 10 * DAY;
    let k = Some(k.as_slice());
    let rows: Vec<(Option<AutocryptPeer>, bool, bool, Recommendation)> = vec![
        (None, false, false, Available),
        (None, true, false, Available),
        (None, false, true, Encrypt),
        (
            Some(peer(None, false, None, Some(t), None)),
            true,
            false,
            Available,
        ),
        // Gossip only would be Discourage; the key on file lifts it.
        (
            Some(peer(None, false, None, None, k)),
            false,
            false,
            Available,
        ),
        // A mutual peer with its own key still gives Encrypt.
        (
            Some(peer(k, true, Some(t), Some(t), None)),
            true,
            false,
            Encrypt,
        ),
        // A stale mutual peer is Discourage; the key on file lifts it to Available, not Encrypt.
        (
            Some(peer(k, true, Some(now - 100 * DAY), Some(now), None)),
            true,
            false,
            Available,
        ),
    ];
    for (i, (p, own_mutual, reply, want)) in rows.into_iter().enumerate() {
        assert_eq!(
            for_peer(p.as_ref(), true, own_mutual, reply, now),
            want,
            "row {i}"
        );
    }
}

#[test]
fn the_overall_result_is_the_weakest() {
    // Level 1 "Recommendations for messages to multiple addresses".
    for (each, want) in [
        (vec![Encrypt, Encrypt], Encrypt),
        (vec![Encrypt, Available], Available),
        (vec![Encrypt, Discourage, Available], Discourage),
        (vec![Encrypt, Disable, Discourage], Disable),
    ] {
        assert_eq!(each.into_iter().fold(Encrypt, Ord::min), want);
    }
}

#[test]
fn a_future_date_is_clamped_to_now() {
    // Tricky input 2.
    assert_eq!(effective_date(Some(5_000), 1_000), 1_000);
    assert_eq!(effective_date(Some(500), 1_000), 500);
    assert_eq!(effective_date(None, 1_000), 1_000);
}

#[test]
fn spam_sent_drafts_and_reports_are_skipped() {
    let plain = AutocryptFields::default();
    for role in [FolderRole::Spam, FolderRole::Sent, FolderRole::Drafts] {
        assert!(skipped(Some(role), &plain), "{role:?}");
    }
    for role in [None, Some(FolderRole::Inbox), Some(FolderRole::Archive)] {
        assert!(!skipped(role, &plain));
    }
    let report = AutocryptFields {
        is_report: true,
        ..AutocryptFields::default()
    };
    assert!(skipped(Some(FolderRole::Inbox), &report));
}
