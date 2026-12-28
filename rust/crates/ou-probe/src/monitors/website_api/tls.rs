//! The TLS of a Website or API check.

use super::*;
use ou_runtime::faults;

/// How a hop's TLS connection is made, beside what the probe trusts.
#[derive(Default)]
pub(super) struct HopTls<'a> {
    /// Any certificate is taken.
    pub(super) allow_self_signed: bool,
    /// The certificate for a server that asks for one.
    pub(super) client_identity: Option<&'a Identity>,
    pub(super) clock: ConnectClock,
    /// Takes the certificates the server shows.
    pub(super) recorded_cert: Option<Arc<Mutex<Option<RecordedHopCert>>>>,
    /// Whether to ask the server for the OCSP response of its certificate.
    pub(super) ask_for_ocsp: bool,
}

impl HopTls<'_> {
    /// OpenSSL TLS connector trusting `trusted_cas` in addition to the probe's roots.
    pub(super) fn ou_connector(self, trusted_cas: &TrustedCas) -> Result<Connector, TlsError> {
        let (clock, recorded) = (self.clock, self.recorded_cert);
        let watcher = Watcher::new(move |session, took| {
            clock.handshake_done(took);
            let Some(slot) = &recorded else { return };
            let mut sent = session.certificates().into_iter();
            *slot.lock() = sent.next().map(|leaf_der| RecordedHopCert {
                leaf_der,
                intermediates_der: sent.collect(),
                stapled_ocsp: session.ocsp_response().unwrap_or_default(),
            });
        });
        let options = Options {
            check: match self.allow_self_signed {
                true => Check::Skipped,
                false => Check::of_process(),
            },
            identity: self.client_identity.cloned(),
            alpn: vec![b"h2".to_vec(), b"http/1.1".to_vec()],
            ocsp: self.ask_for_ocsp,
            watcher: Some(watcher),
            ..Options::default()
        };
        Connector::new(&roots_with(trusted_cas.certificates()), options)
    }

    /// The TLS of an HTTP client, trusting `trusted_cas` too.
    #[cfg(test)]
    pub(super) fn connector(
        self,
        trusted_cas: &TrustedCas,
    ) -> Result<native_tls::TlsConnector, TlsError> {
        self.ou_connector(trusted_cas).map(Into::into)
    }
}

/// [`load_client_identity`] where it holds up no other check: a passphrase goes through many
/// rounds of hashing.
pub(super) async fn load_client_identity_async(
    cert_pem: Option<&str>,
    key_pem: Option<&str>,
    passphrase: Option<&str>,
) -> Result<Option<Identity>, String> {
    let [certificate, key, passphrase] =
        [cert_pem, key_pem, passphrase].map(|setting| setting.map(str::to_owned));
    let load = move || {
        load_client_identity(
            certificate.as_deref(),
            key.as_deref(),
            passphrase.as_deref(),
        )
    };
    faults::blocking(load)
        .await
        .map_err(|err| format!("Failed to parse TLS client identity: {err}"))?
}

/// The client's certificate and its key, when the monitor has both.
pub(super) fn load_client_identity(
    cert_pem: Option<&str>,
    key_pem: Option<&str>,
    passphrase: Option<&str>,
) -> Result<Option<Identity>, String> {
    let [certificate, key] =
        [cert_pem, key_pem].map(|pem| pem.map(str::trim).filter(|pem| !pem.is_empty()));
    let Some((certificate, key)) = certificate.zip(key) else {
        return Ok(None);
    };
    Identity::from_pem(certificate.as_bytes(), key.as_bytes(), passphrase)
        .map(Some)
        .map_err(|error| error.to_string())
}
