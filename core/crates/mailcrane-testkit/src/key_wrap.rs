//! An in-memory [`KeyWrap`] for tests (#525): AES-256-GCM with one random key per policy, held in this
//! process, which the real Android one never does (#675). Tests can remove or invalidate a key to check
//! what the core does when the platform key is gone.

use std::collections::HashMap;
use std::sync::Mutex;

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use mailcrane_core::secret_at_rest::{KeyState, KeyWrap, WrapError, WrapPolicy, Wrapped};
use zeroize::Zeroizing;

#[derive(Default)]
struct Inner {
    keys: HashMap<WrapPolicy, Zeroizing<[u8; 32]>>,
    invalidated: Vec<WrapPolicy>,
    creates: usize,
}

/// Keeps one AES-256 key per [`WrapPolicy`] in memory.
#[derive(Default)]
pub struct MemoryKeyWrap {
    inner: Mutex<Inner>,
}

impl MemoryKeyWrap {
    /// No keys yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget a policy's key, as after a device transfer: what it wrapped can't be unwrapped again.
    pub fn remove_key(&self, policy: WrapPolicy) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.keys.remove(&policy);
        }
    }

    /// Mark a policy's key permanently invalidated, as when the screen lock is removed.
    pub fn invalidate(&self, policy: WrapPolicy) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.invalidated.push(policy);
        }
    }

    /// How many keys [`KeyWrap::create_key`] has made.
    pub fn creates(&self) -> usize {
        self.inner.lock().map(|i| i.creates).unwrap_or(0)
    }

    fn key(&self, policy: WrapPolicy) -> Result<Zeroizing<[u8; 32]>, WrapError> {
        let inner = self.inner.lock().map_err(|_| poisoned())?;
        if inner.invalidated.contains(&policy) {
            return Err(WrapError::Invalidated);
        }
        inner
            .keys
            .get(&policy)
            .cloned()
            .ok_or(WrapError::Invalidated)
    }
}

fn poisoned() -> WrapError {
    WrapError::Failed {
        reason: "poisoned".into(),
    }
}

impl KeyWrap for MemoryKeyWrap {
    fn key_state(&self, policy: WrapPolicy) -> Result<KeyState, WrapError> {
        let inner = self.inner.lock().map_err(|_| poisoned())?;
        if inner.invalidated.contains(&policy) {
            return Err(WrapError::Invalidated);
        }
        Ok(if inner.keys.contains_key(&policy) {
            KeyState::Present
        } else {
            KeyState::Missing
        })
    }

    fn create_key(&self, policy: WrapPolicy) -> Result<(), WrapError> {
        // Checked again under the lock, so two calls at once make one key.
        let mut inner = self.inner.lock().map_err(|_| poisoned())?;
        if inner.keys.contains_key(&policy) {
            return Ok(());
        }
        let mut key = Zeroizing::new([0u8; 32]);
        getrandom::fill(key.as_mut()).map_err(|_| WrapError::Failed {
            reason: "no randomness".into(),
        })?;
        inner.keys.insert(policy, key);
        inner.invalidated.retain(|p| *p != policy);
        inner.creates += 1;
        Ok(())
    }

    fn delete_key(&self, policy: WrapPolicy) -> Result<(), WrapError> {
        let mut inner = self.inner.lock().map_err(|_| poisoned())?;
        inner.keys.remove(&policy);
        inner.invalidated.retain(|p| *p != policy);
        Ok(())
    }

    fn wrap(&self, policy: WrapPolicy, aad: &[u8], plaintext: &[u8]) -> Result<Wrapped, WrapError> {
        let key = self.key(policy)?;
        let cipher = Aes256Gcm::new_from_slice(key.as_ref()).map_err(|_| WrapError::Failed {
            reason: "key".into(),
        })?;
        let mut nonce = [0u8; 12];
        getrandom::fill(&mut nonce).map_err(|_| WrapError::Failed {
            reason: "no randomness".into(),
        })?;
        let ciphertext = cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|_| WrapError::Failed {
                reason: "encrypt".into(),
            })?;
        Ok(Wrapped {
            nonce: nonce.to_vec(),
            ciphertext,
        })
    }

    fn unwrap(
        &self,
        policy: WrapPolicy,
        aad: &[u8],
        nonce: &[u8],
        ciphertext: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, WrapError> {
        let key = self.key(policy)?;
        if nonce.len() != 12 {
            return Err(WrapError::Mismatch);
        }
        let cipher = Aes256Gcm::new_from_slice(key.as_ref()).map_err(|_| WrapError::Failed {
            reason: "key".into(),
        })?;
        cipher
            .decrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: ciphertext,
                    aad,
                },
            )
            .map(Zeroizing::new)
            .map_err(|_| WrapError::Mismatch)
    }
}
