// SPDX-License-Identifier: MIT

//! Keyring secret-store contracts.
//!
//! [`crate::keyring::BigKeyringSecretStore`] is the typed trait every BigLinux app uses
//! when it must persist credentials (SSH keys, API tokens, VPN
//! passwords, AI provider tokens). The trait is display-free and
//! testable; production code uses the system Secret Service via a
//! separate implementation crate, while tests use [`crate::keyring::BigInMemoryKeyring`].
//!
//! # Examples
//!
//! ```
//! use big_os_kit::keyring::{BigInMemoryKeyring, BigKeyringSecretStore};
//!
//! let kr = BigInMemoryKeyring::default();
//! kr.save("github-token", b"ghp_secret").unwrap();
//! assert_eq!(kr.load("github-token").unwrap().as_deref(), Some(&b"ghp_secret"[..]));
//! kr.delete("github-token").unwrap();
//! assert!(kr.load("github-token").unwrap().is_none());
//! ```

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

/// Failure modes for a keyring backend.
#[derive(Debug)]
pub enum BigKeyringError {
    /// Backend communication failure (D-Bus, IPC, etc.).
    Backend(String),
    /// Caller-supplied label/key was rejected.
    InvalidLabel(String),
    /// Internal lock poisoning (in-memory backend).
    Poisoned,
}

impl std::fmt::Display for BigKeyringError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Backend(msg) => write!(f, "keyring backend error: {msg}"),
            Self::InvalidLabel(l) => write!(f, "invalid keyring label: {l}"),
            Self::Poisoned => write!(f, "keyring lock poisoned"),
        }
    }
}

impl std::error::Error for BigKeyringError {}

impl<T> From<PoisonError<T>> for BigKeyringError {
    fn from(_: PoisonError<T>) -> Self {
        Self::Poisoned
    }
}

/// Trait for storing and retrieving small secret blobs under a label.
///
/// Implementations must never log secret contents and should redact
/// secret bytes from error messages.
///
/// # Capabilities
///
/// `keyring`, `secrets`, `credentials`
///
/// # Archetypes
///
/// `terminal`, `network-manager`, `pkg-manager`, `control-center`, `container-manager`
///
/// # Examples
///
/// ```
/// use big_os_kit::keyring::{BigKeyringSecretStore, BigInMemoryKeyring};
///
/// let store = BigInMemoryKeyring::default();
/// store.save("br.com.biglinux.term.api.openai", b"sk-...").unwrap();
/// let loaded = store.load("br.com.biglinux.term.api.openai").unwrap();
/// assert_eq!(loaded, Some(b"sk-...".to_vec()));
/// ```
pub trait BigKeyringSecretStore: Send + Sync {
    /// Write `secret` under `label`, replacing any prior value.
    ///
    /// # Errors
    /// Returns [`BigKeyringError::Backend`] on IPC failure or
    /// [`BigKeyringError::InvalidLabel`] when the label is empty.
    fn save(&self, label: &str, secret: &[u8]) -> Result<(), BigKeyringError>;

    /// Read the value stored under `label`, or `Ok(None)` if missing.
    ///
    /// # Errors
    /// Returns [`BigKeyringError::Backend`] on IPC failure or
    /// [`BigKeyringError::InvalidLabel`] when the label is empty.
    fn load(&self, label: &str) -> Result<Option<Vec<u8>>, BigKeyringError>;

    /// Remove the value stored under `label`. Missing labels are
    /// reported as success.
    ///
    /// # Errors
    /// Returns [`BigKeyringError::Backend`] on IPC failure or
    /// [`BigKeyringError::InvalidLabel`] when the label is empty.
    fn delete(&self, label: &str) -> Result<(), BigKeyringError>;

    /// Enumerate currently stored labels. Order is unspecified.
    ///
    /// # Errors
    /// Returns [`BigKeyringError::Backend`] on IPC failure.
    fn list_labels(&self) -> Result<Vec<String>, BigKeyringError>;
}

fn validate_label(label: &str) -> Result<(), BigKeyringError> {
    if label.is_empty() {
        Err(BigKeyringError::InvalidLabel(label.to_string()))
    } else {
        Ok(())
    }
}

/// In-memory implementation. Use in tests and for ephemeral session
/// storage. **Not** for production secret persistence.
#[derive(Debug, Default)]
pub struct BigInMemoryKeyring {
    store: Mutex<HashMap<String, Vec<u8>>>,
}

impl BigKeyringSecretStore for BigInMemoryKeyring {
    fn save(&self, label: &str, secret: &[u8]) -> Result<(), BigKeyringError> {
        validate_label(label)?;
        self.store
            .lock()?
            .insert(label.to_string(), secret.to_vec());
        Ok(())
    }

    fn load(&self, label: &str) -> Result<Option<Vec<u8>>, BigKeyringError> {
        validate_label(label)?;
        Ok(self.store.lock()?.get(label).cloned())
    }

    fn delete(&self, label: &str) -> Result<(), BigKeyringError> {
        validate_label(label)?;
        self.store.lock()?.remove(label);
        Ok(())
    }

    fn list_labels(&self) -> Result<Vec<String>, BigKeyringError> {
        Ok(self.store.lock()?.keys().cloned().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kr() -> BigInMemoryKeyring {
        BigInMemoryKeyring::default()
    }

    #[test]
    fn save_and_load_round_trip() {
        let k = kr();
        k.save("token", b"abc").unwrap();
        assert_eq!(k.load("token").unwrap().as_deref(), Some(&b"abc"[..]));
    }

    #[test]
    fn missing_label_returns_none() {
        let k = kr();
        assert!(k.load("nope").unwrap().is_none());
    }

    #[test]
    fn save_replaces_prior_value() {
        let k = kr();
        k.save("token", b"v1").unwrap();
        k.save("token", b"v2").unwrap();
        assert_eq!(k.load("token").unwrap().as_deref(), Some(&b"v2"[..]));
    }

    #[test]
    fn delete_removes_value_and_is_idempotent() {
        let k = kr();
        k.save("token", b"abc").unwrap();
        k.delete("token").unwrap();
        assert!(k.load("token").unwrap().is_none());
        k.delete("token").unwrap(); // idempotent
    }

    #[test]
    fn empty_label_rejected() {
        let k = kr();
        let err = k.save("", b"x").unwrap_err();
        assert!(matches!(err, BigKeyringError::InvalidLabel(_)));
    }

    #[test]
    fn list_labels_returns_all_keys() {
        let k = kr();
        k.save("a", b"x").unwrap();
        k.save("b", b"y").unwrap();
        let mut labels = k.list_labels().unwrap();
        labels.sort();
        assert_eq!(labels, vec!["a".to_string(), "b".to_string()]);
    }
}
