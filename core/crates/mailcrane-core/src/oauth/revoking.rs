//! Refresh-token revocations under way (RFC 7009), per authorization server
//! (#2413 review). Google ends the whole grant (the user and Mailcrane's
//! client) when any of its refresh tokens is revoked, so a revocation that
//! lands after a new sign-in's token was issued ends that token too. A new
//! sign-in waits for the revocations at its server
//! ([`revocations_settled`]) before it trades its code for tokens.

use super::OAuthProvider;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::sync::watch;

/// Revocations under way, counted per token endpoint: the server a sign-in
/// and a revocation share, whatever id the app or the store gave it.
fn under_way() -> &'static watch::Sender<HashMap<String, usize>> {
    static UNDER_WAY: OnceLock<watch::Sender<HashMap<String, usize>>> = OnceLock::new();
    UNDER_WAY.get_or_init(|| watch::Sender::new(HashMap::new()))
}

/// A revocation at a provider, counted as under way until it's dropped.
/// Taken before the revoking thread starts and moved into it, so no new
/// sign-in finishes in the gap; dropped with the thread, or with its
/// closure if the thread never started.
#[must_use]
pub struct Revoking {
    server: String,
}

impl Revoking {
    pub fn start(provider: &OAuthProvider) -> Self {
        let server = provider.token_endpoint.as_str().to_owned();
        under_way().send_modify(|counts| {
            let count = counts.entry(server.clone()).or_default();
            *count = count.saturating_add(1);
        });
        Self { server }
    }
}

impl Drop for Revoking {
    fn drop(&mut self) {
        under_way().send_modify(|counts| {
            let last = counts.get_mut(&self.server).is_some_and(|count| {
                *count = count.saturating_sub(1);
                *count == 0
            });
            if last {
                counts.remove(&self.server);
            }
        });
    }
}

/// Waits until no revocation at `provider`'s server is under way, for at
/// most `limit`. Whether none is. Best effort: a revocation that timed out
/// here may still reach the provider later.
pub async fn revocations_settled(provider: &OAuthProvider, limit: Duration) -> bool {
    let server = provider.token_endpoint.as_str();
    let mut counts = under_way().subscribe();
    let settled = tokio::time::timeout(limit, counts.wait_for(|c| !c.contains_key(server)))
        .await
        .is_ok_and(|seen| seen.is_ok());
    settled
}

/// Whether a revocation at `provider`'s server is under way right now
/// (#2413 review): [`revocations_settled`] without the wait.
pub fn revocations_under_way(provider: &OAuthProvider) -> bool {
    under_way()
        .borrow()
        .contains_key(provider.token_endpoint.as_str())
}
