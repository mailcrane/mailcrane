//! Secrets at rest (#525, ADR 0010): wrap and unwrap through `KeyWrap`, with the in-memory testkit key.

use mailcrane_core::secret_at_rest::{
    unwrap_secret, wrap_secret, KeyState, KeyWrap, WrapError, WrapPolicy, Wrapped,
};
use mailcrane_testkit::MemoryKeyWrap;
use proptest::prelude::*;

const LABEL: &str = "mailcrane/pgp-secret";
const FPR: &[u8] = b"871EDE03CA920CBC6F966CF52D4ABA30C34B5E64";
const SECRET: &[u8] = b"not a real key, only test bytes";

#[test]
fn a_secret_round_trips_and_the_first_wrap_makes_one_key() {
    let kw = MemoryKeyWrap::new();
    let w = wrap_secret(&kw, WrapPolicy::Plain, LABEL, FPR, SECRET, false).unwrap();
    assert_ne!(w.ciphertext, SECRET);
    assert!(!w.ciphertext.windows(SECRET.len()).any(|c| c == SECRET));
    let back = unwrap_secret(&kw, WrapPolicy::Plain, LABEL, FPR, &w).unwrap();
    assert_eq!(back.as_slice(), SECRET);
    // A second wrap reuses the key.
    wrap_secret(&kw, WrapPolicy::Plain, LABEL, b"other", SECRET, true).unwrap();
    assert_eq!(kw.creates(), 1);
}

#[test]
fn each_wrap_gets_a_fresh_nonce() {
    let kw = MemoryKeyWrap::new();
    let a = wrap_secret(&kw, WrapPolicy::Plain, LABEL, FPR, SECRET, false).unwrap();
    let b = wrap_secret(&kw, WrapPolicy::Plain, LABEL, FPR, SECRET, true).unwrap();
    assert_ne!(a.nonce, b.nonce);
    assert_ne!(a.ciphertext, b.ciphertext);
}

#[test]
fn a_blob_copied_to_another_id_label_or_policy_does_not_unwrap() {
    let kw = MemoryKeyWrap::new();
    let w = wrap_secret(&kw, WrapPolicy::Plain, LABEL, FPR, SECRET, false).unwrap();
    wrap_secret(&kw, WrapPolicy::ScreenLock, LABEL, FPR, SECRET, false).unwrap();
    assert_eq!(
        unwrap_secret(
            &kw,
            WrapPolicy::Plain,
            LABEL,
            b"56361740B51AF2B1EF36825E502E6DDB3964C45A",
            &w
        ),
        Err(WrapError::Mismatch)
    );
    assert_eq!(
        unwrap_secret(&kw, WrapPolicy::Plain, "mailcrane/smime-key", FPR, &w),
        Err(WrapError::Mismatch)
    );
    assert_eq!(
        unwrap_secret(&kw, WrapPolicy::ScreenLock, LABEL, FPR, &w),
        Err(WrapError::Mismatch)
    );
}

#[test]
fn a_missing_key_with_wrapped_rows_is_invalidated_never_remade() {
    let kw = MemoryKeyWrap::new();
    let w = wrap_secret(&kw, WrapPolicy::Plain, LABEL, FPR, SECRET, false).unwrap();
    kw.remove_key(WrapPolicy::Plain);
    assert_eq!(
        unwrap_secret(&kw, WrapPolicy::Plain, LABEL, FPR, &w),
        Err(WrapError::Invalidated)
    );
    assert_eq!(
        wrap_secret(&kw, WrapPolicy::Plain, LABEL, FPR, SECRET, true),
        Err(WrapError::Invalidated)
    );
    assert_eq!(kw.key_state(WrapPolicy::Plain), Ok(KeyState::Missing));
    assert_eq!(kw.creates(), 1);
}

#[test]
fn an_invalidated_key_is_reported_as_such() {
    let kw = MemoryKeyWrap::new();
    let w = wrap_secret(&kw, WrapPolicy::ScreenLock, LABEL, FPR, SECRET, false).unwrap();
    kw.invalidate(WrapPolicy::ScreenLock);
    assert_eq!(
        unwrap_secret(&kw, WrapPolicy::ScreenLock, LABEL, FPR, &w),
        Err(WrapError::Invalidated)
    );
    // The other policy's key is untouched.
    let p = wrap_secret(&kw, WrapPolicy::Plain, LABEL, FPR, SECRET, false).unwrap();
    assert!(unwrap_secret(&kw, WrapPolicy::Plain, LABEL, FPR, &p).is_ok());
}

proptest! {
    /// Any change to the nonce or the ciphertext is caught by the tag.
    #[test]
    fn any_tampering_is_a_mismatch(pos in any::<prop::sample::Index>(), bit in 0u8..8, in_nonce in any::<bool>()) {
        let kw = MemoryKeyWrap::new();
        let w = wrap_secret(&kw, WrapPolicy::Plain, LABEL, FPR, SECRET, false).unwrap();
        let mut t: Wrapped = w.clone();
        let field = if in_nonce { &mut t.nonce } else { &mut t.ciphertext };
        let i = pos.index(field.len());
        field[i] ^= 1 << bit;
        prop_assert_eq!(unwrap_secret(&kw, WrapPolicy::Plain, LABEL, FPR, &t), Err(WrapError::Mismatch));
    }

    /// A blob only ever unwraps for the id it was wrapped for.
    #[test]
    fn a_blob_unwraps_only_for_its_own_id(a in prop::collection::vec(any::<u8>(), 0..64), b in prop::collection::vec(any::<u8>(), 0..64)) {
        prop_assume!(a != b);
        let kw = MemoryKeyWrap::new();
        let w = wrap_secret(&kw, WrapPolicy::Plain, LABEL, &a, SECRET, false).unwrap();
        prop_assert_eq!(unwrap_secret(&kw, WrapPolicy::Plain, LABEL, &b, &w), Err(WrapError::Mismatch));
        prop_assert!(unwrap_secret(&kw, WrapPolicy::Plain, LABEL, &a, &w).is_ok());
    }
}

#[test]
fn an_invalidated_key_is_made_again_once_nothing_is_wrapped_under_it() {
    // #824 review: "remove unusable secret keys" must free the policy.
    let kw = MemoryKeyWrap::new();
    let old = wrap_secret(&kw, WrapPolicy::ScreenLock, LABEL, FPR, SECRET, false).unwrap();
    kw.invalidate(WrapPolicy::ScreenLock);
    // Rows still wrapped under it: never a new key.
    assert_eq!(
        wrap_secret(&kw, WrapPolicy::ScreenLock, LABEL, FPR, SECRET, true),
        Err(WrapError::Invalidated)
    );
    assert_eq!(kw.creates(), 1);
    // Once they're removed: a fresh key, and the old blob stays unreadable.
    let new = wrap_secret(&kw, WrapPolicy::ScreenLock, LABEL, FPR, SECRET, false).unwrap();
    assert_eq!(kw.creates(), 2);
    assert_eq!(
        unwrap_secret(&kw, WrapPolicy::ScreenLock, LABEL, FPR, &new)
            .unwrap()
            .as_slice(),
        SECRET
    );
    assert_eq!(
        unwrap_secret(&kw, WrapPolicy::ScreenLock, LABEL, FPR, &old),
        Err(WrapError::Mismatch)
    );
}
