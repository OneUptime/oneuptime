//! Whose certificates the agent takes, and what it says of one it does not take.

use ou_http_kit::{tls_error, TlsError, TrustRoots};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::CertificateDer;
use std::error::Error;

/// What the agent trusts unless a setting names an authority of its own: Mozilla's list, the
/// certificates of the file `NODE_EXTRA_CA_CERTS` names, and this machine's own (its store, or
/// what `SSL_CERT_FILE` and `SSL_CERT_DIR` name), as the Go and the Node agents did. They are
/// read once, and are this process's from then on.
pub(crate) fn agent_roots() -> TrustRoots {
    if let Some(warning) = TrustRoots::trust_the_systems() {
        tracing::warn!("{warning}");
    }
    TrustRoots::of_process()
}

/// [`agent_roots`] and the certificates of `pem`, or what is wrong with one of these.
pub(crate) fn agent_roots_and(pem: &[u8]) -> Result<TrustRoots, String> {
    let none = TrustRoots::of_pem(&[]);
    let read = CertificateDer::pem_slice_iter(pem).map(|certificate| {
        let certificate = certificate.map_err(|error| format!("it is no PEM file ({error})"))?;
        if none.with_extra([certificate.clone()]).is_empty() {
            return Err("it holds a certificate that cannot be read".to_string());
        }
        Ok(certificate)
    });
    let certificates = read.collect::<Result<Vec<_>, _>>()?;
    Ok(agent_roots().with_extra(certificates))
}

/// The text of a request error with all its causes. Why TLS failed is said once, with its code.
pub(crate) fn told(error: &reqwest::Error) -> String {
    let mut text = error.to_string();
    if let Some(reason) = tls_error(error) {
        return format!("{text}: {}", reason.in_full());
    }
    let mut cause = error.source();
    while let Some(error) = cause {
        text.push_str(": ");
        text.push_str(&error.to_string());
        cause = error.source();
    }
    text
}

/// The same of a request to OneUptime, and what to do about a certificate the agent does not
/// take.
pub(crate) fn told_of_oneuptime(error: &reqwest::Error) -> String {
    match tls_error(error) {
        Some(reason) => format!("{error}: {}", no_tls_with_oneuptime(&reason)),
        None => told(error),
    }
}

/// Why TLS with OneUptime failed, and what to do about a certificate the agent does not take.
pub(crate) fn no_tls_with_oneuptime(reason: &TlsError) -> String {
    let said = reason.in_full();
    let advice = match reason {
        TlsError::Name(mismatch) => format!(
            "Give the agent an address of OneUptime that the certificate names, or make a \
             certificate for this one (with openssl: -addext \"subjectAltName={}\")",
            mismatch.wanted()
        ),
        reason if reason.is_of_unknown_signer() => {
            "The agent trusts what this machine trusts, and the PEM file that NODE_EXTRA_CA_CERTS \
             names. If this is your server, or a proxy of yours, add the certificate of the \
             authority that signed it to either, or its own certificate if it signed that itself"
                .to_string()
        }
        reason if reason.is_of_dates() => {
            "Renew the certificate or, if it is valid today, set the clock of this machine"
                .to_string()
        }
        TlsError::Certificate(_) => "Give the server another certificate".to_string(),
        _ => return said,
    };
    format!("{said}. {advice}")
}

#[cfg(test)]
mod tests;
