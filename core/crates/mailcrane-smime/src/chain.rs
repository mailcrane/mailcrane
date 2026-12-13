//! Certificate path validation is the platform's (ADR 0015, decision 8).
//!
//! Rust doesn't build or validate X.509 paths: the platform does, against its own trust store
//! (Android's `CertPathValidator` with the system and user CAs, #667). This module only defines
//! the boundary, and states that revocation is never checked: an online OCSP or CRL fetch would
//! tell a third party who wrote to whom (ADR 0015, decision 9).

/// What a chain is being validated for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChainUsage {
    /// Verifying a signature made with the leaf.
    Signing,
    /// Encrypting to the leaf.
    Encryption,
}

/// The validator's verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChainStatus {
    /// The chain reaches a trusted root and every certificate was valid at the time asked.
    Trusted,
    /// The chain doesn't reach a trusted root (self-signed, unknown CA, broken signature).
    Untrusted,
    /// A certificate in the chain had expired at the time asked.
    Expired,
    /// A certificate in the chain wasn't valid yet at the time asked.
    NotYetValid,
    /// The validator couldn't run (malformed input, platform error).
    Failed,
}

/// How revocation is handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revocation {
    /// Never checked: no OCSP, no CRL fetch, no stapled response read.
    NotChecked,
}

/// Mailcrane's revocation policy, which the UI shows next to a trusted verdict.
pub const REVOCATION: Revocation = Revocation::NotChecked;

/// Validates a certificate path. Implemented by the platform and, for tests only, by
/// `test_ops::TestChainValidator`.
pub trait ChainValidator: Send + Sync {
    /// Validates `chain` (leaf first, DER, as the message or PKCS #12 carried it; the
    /// validator may reorder or ignore extras) at `at` (unix seconds) for `usage`.
    fn validate(&self, chain: &[Vec<u8>], at: i64, usage: ChainUsage) -> ChainStatus;
}
