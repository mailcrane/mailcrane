//! The OAuth providers Mailcrane signs in with, by the id stored with an
//! account (`accounts.oauth_provider`).
//!
//! A provider's `revocation_endpoint` (#1508) is `None` unless its
//! documentation publishes an RFC 7009 endpoint. The Microsoft identity
//! platform publishes none, so a Microsoft provider (M3-03) keeps `None`:
//! never add a guessed one.

pub mod google;

use super::OAuthProvider;

/// The provider with this stored id, if Mailcrane knows it.
pub fn by_id(id: &str) -> Option<OAuthProvider> {
    match id {
        google::ID => google::provider(),
        _ => None,
    }
}
