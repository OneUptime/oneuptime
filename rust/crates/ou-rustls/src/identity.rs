//! The certificate a client shows.

use crate::error::TlsError;
use rustls::pki_types::pem::{self, PemObject};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use std::fmt;
use std::sync::Arc;

/// The certificate a client shows a server that asks for one, with the authorities under it and
/// its key.
#[derive(Clone)]
pub struct Identity {
    chain: Vec<CertificateDer<'static>>,
    key: Arc<PrivateKeyDer<'static>>,
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Identity({})", self.chain.len())
    }
}

impl Identity {
    /// All certificates of the PEM text `certificates`, the client's own first, and the first
    /// private key of `key`, which may stand in one text with them. There is no `passphrase`: a
    /// key that is encrypted cannot be read here.
    pub fn from_pem(
        certificates: &[u8],
        key: &[u8],
        _passphrase: Option<&str>,
    ) -> Result<Self, TlsError> {
        let unusable = |reason: String| TlsError::Setup(reason);
        let chain: Result<Vec<_>, _> = CertificateDer::pem_slice_iter(certificates).collect();
        let chain =
            chain.map_err(|error| unusable(format!("Invalid TLS client cert PEM: {error}")))?;
        if chain.is_empty() {
            let reason = "No valid certificates found in TLS cert option";
            return Err(unusable(reason.to_string()));
        }
        const ENCRYPTED: &[u8] = b"ENCRYPTED";
        if key.windows(ENCRYPTED.len()).any(|part| part == ENCRYPTED) {
            let reason = "Encrypted TLS private keys (passphrase) are not supported; supply an unencrypted PEM key";
            return Err(unusable(reason.to_string()));
        }
        let key = PrivateKeyDer::from_pem_slice(key).map_err(|error| match error {
            pem::Error::NoItemsFound => {
                unusable("No valid private key found in TLS key option".to_string())
            }
            error => unusable(format!("Invalid TLS client key PEM: {error}")),
        })?;
        Ok(Self {
            chain,
            key: Arc::new(key),
        })
    }

    /// Always an error: rustls reads no PKCS#12.
    pub fn from_pkcs12(_der: &[u8], _password: &str) -> Result<Self, TlsError> {
        let reason =
            "PKCS#12 (pfx) client bundles are not supported; supply PEM cert and key instead";
        Err(TlsError::Setup(reason.to_string()))
    }

    pub(crate) fn parts(&self) -> (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>) {
        (self.chain.clone(), self.key.clone_key())
    }
}
