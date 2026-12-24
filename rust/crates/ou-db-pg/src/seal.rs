//! What a server without Valkey writes to its database in place of one can hold a secret, which
//! is never there in plain text.

use ou_crypto::{encrypt, read_stored_value};

/// The key an installation encrypts with, and the one before it while that is replaced.
#[derive(Clone)]
pub struct Seal {
    secret: String,
    previous: Option<String>,
}

/// The keys are never printed.
impl std::fmt::Debug for Seal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Seal").finish_non_exhaustive()
    }
}

impl Seal {
    pub fn new(secret: impl Into<String>, previous: Option<String>) -> Self {
        Self {
            secret: secret.into(),
            previous,
        }
    }

    pub(crate) fn close(&self, text: &str) -> String {
        encrypt(text, &self.secret)
    }

    /// The text that was closed with one of the keys; `None` when neither opens it.
    pub(crate) fn open(&self, closed: &str) -> Option<String> {
        read_stored_value(closed, &self.secret, self.previous.as_deref())
    }
}
