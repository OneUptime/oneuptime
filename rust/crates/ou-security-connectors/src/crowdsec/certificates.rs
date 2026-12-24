//! The certificates a CrowdSec connection reaches its Local API with (`CrowdSecCertificates.ts`):
//! the organization's own CA, which then is all that the API's certificate is checked against, and
//! a machine's client certificate with its key, in place of a password. They are used over https
//! alone.

use crate::catalog::Provider;
use crate::pem::{check_certificates, check_key, Problem};
use crate::{setting_text, ConnectorError, ConnectorSettings};
use ou_http_kit::TlsOptions;

pub(super) const CA: &str = "caCertificate";
pub(super) const CLIENT_CERTIFICATE: &str = "clientCertificate";
pub(super) const CLIENT_KEY: &str = "clientKey";

/// The certificates given; each empty for none.
#[derive(Clone, Default)]
pub(super) struct Certificates {
    ca: String,
    client_certificate: String,
    client_key: String,
}

impl Certificates {
    pub(super) fn read(settings: &ConnectorSettings) -> Self {
        let secret = |key: &str| setting_text(&settings.secrets, key);
        Self {
            ca: secret(CA),
            client_certificate: secret(CLIENT_CERTIFICATE),
            client_key: secret(CLIENT_KEY),
        }
    }

    pub(super) fn has_ca(&self) -> bool {
        !self.ca.is_empty()
    }

    /// Whether a machine's certificate is given, or its key.
    pub(super) fn has_client(&self) -> bool {
        !(self.client_certificate.is_empty() && self.client_key.is_empty())
    }

    /// Whether the machine signs in with its certificate.
    pub(super) fn signs_in(&self) -> bool {
        !(self.client_certificate.is_empty() || self.client_key.is_empty())
    }

    pub(super) fn client_key(&self) -> &str {
        &self.client_key
    }

    /// Checks that each one given is one OneUptime can use.
    pub(super) fn check(&self, is_https: bool) -> Result<(), ConnectorError> {
        let title = |key: &str| Provider::CrowdSec.definition().field_title(key);
        let refuse = |said: String| Err(ConnectorError::new(said));
        if !self.has_ca() && !self.has_client() {
            return Ok(());
        }
        if !is_https {
            let first = title(if self.has_ca() {
                CA
            } else {
                CLIENT_CERTIFICATE
            });
            return refuse(format!("{first} is used only over https, and the Local API URL is http. Reach the Local API over https, or leave the certificates empty."));
        }
        let read = |pem: &str, key: &str, whose: &str| {
            let title = title(key);
            check_certificates(pem).map_err(|problem| {
                ConnectorError::new(match problem {
                    Problem::HoldsAKey => format!("{title} holds a private key. Paste only {whose} certificate, and keep the key where it is."),
                    Problem::TooLong => format!("{title} is longer than 64 KB. Paste only {whose} certificate."),
                    Problem::NotACertificate => format!("{title} is not a certificate in PEM. Paste {whose} certificate, from -----BEGIN CERTIFICATE----- to -----END CERTIFICATE-----."),
                })
            })
        };
        if self.has_ca() {
            read(&self.ca, CA, "your CA's")?;
        }
        if !self.has_client() {
            return Ok(());
        }
        if !self.signs_in() {
            return refuse(format!(
                "A machine signs in with a {} and its {} together. Give both, or neither.",
                title(CLIENT_CERTIFICATE),
                title(CLIENT_KEY)
            ));
        }
        // The first certificate is the machine's own; any after it, its chain.
        read(
            &self.client_certificate,
            CLIENT_CERTIFICATE,
            "the machine's",
        )?;
        check_key(
            &self.client_key,
            title(CLIENT_KEY),
            &self.client_certificate,
            title(CLIENT_CERTIFICATE),
        )
    }

    pub(super) fn to_tls(&self) -> TlsOptions {
        let mut tls = TlsOptions::default();
        if self.has_ca() {
            tls.ca_pems = Some(vec![self.ca.clone()]);
        }
        if self.signs_in() {
            tls.cert_pems = vec![self.client_certificate.clone()];
            tls.key_pems = vec![self.client_key.clone()];
        }
        tls
    }
}

/// What went wrong with a certificate when a request failed with `code`, naming which one
/// (`describeCrowdSecCertificateFailure`): the Local API's own, or the machine's as the Local API
/// refused it. `None` for a failure that is no certificate's.
pub(super) fn why_refused(code: &str, host: &str, given: &Certificates) -> Option<String> {
    Some(match code {
        "DEPTH_ZERO_SELF_SIGNED_CERT"
        | "UNABLE_TO_VERIFY_LEAF_SIGNATURE"
        | "SELF_SIGNED_CERT_IN_CHAIN"
        | "UNABLE_TO_GET_ISSUER_CERT_LOCALLY" => {
            if given.has_ca() {
                format!("The Local API's certificate is not signed by the CA certificate the connection holds ({code}). Paste the certificate of the CA that signed the one in api.server.tls.cert_file of CrowdSec's config.yaml.")
            } else {
                format!("The Local API's certificate is signed by a CA OneUptime does not trust ({code}). Paste your CA's certificate in CA certificate: the one that signed api.server.tls.cert_file of CrowdSec's config.yaml.")
            }
        }
        "CERT_HAS_EXPIRED" => "The Local API's certificate has expired. Renew api.server.tls.cert_file on the CrowdSec host.".to_owned(),
        "CERT_NOT_YET_VALID" => "The Local API's certificate is not valid yet. Check the clocks of the CrowdSec host and of OneUptime.".to_owned(),
        "ERR_TLS_CERT_ALTNAME_INVALID" => format!("The Local API's certificate is not for {host}. Reach the Local API by a name its certificate lists, or give it a certificate for {host}."),
        "ERR_SSL_TLSV13_ALERT_CERTIFICATE_REQUIRED" if given.signs_in() => format!("The Local API did not take the client certificate ({code}). Check that it is signed by the CA in api.server.tls.ca_cert_path of CrowdSec's config.yaml."),
        "ERR_SSL_TLSV13_ALERT_CERTIFICATE_REQUIRED" => format!("The Local API takes no client without a certificate ({code}). Give the connection a machine's client certificate and key, or set api.server.tls.client_verification to VerifyClientCertIfGiven in CrowdSec's config.yaml."),
        code if !code.contains("_ALERT_") => return None,
        _ if !given.signs_in() => format!("The Local API refused the connection at its TLS handshake ({code})."),
        "ERR_SSL_TLSV1_ALERT_UNKNOWN_CA" => format!("The Local API refused the client certificate: it is not signed by the CA the Local API trusts for machines ({code}). Sign it with the CA in api.server.tls.ca_cert_path of CrowdSec's config.yaml."),
        "ERR_SSL_SSLV3_ALERT_CERTIFICATE_EXPIRED" => format!("The Local API refused the client certificate: it has expired ({code}). Make a new one for OneUptime."),
        "ERR_SSL_SSLV3_ALERT_CERTIFICATE_REVOKED" => format!("The Local API refused the client certificate: it is revoked ({code}). Make a new one for OneUptime."),
        _ => format!("The Local API refused the client certificate ({code}). Check that it is signed by the CA in api.server.tls.ca_cert_path of CrowdSec's config.yaml, and has not expired."),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_rejects_http_non_pem_key_in_cert_and_oversized_inputs() {
        let with_ca = Certificates {
            ca: "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----".to_owned(),
            ..Certificates::default()
        };
        assert!(with_ca.check(false).is_err());

        let with_client_only = Certificates {
            client_certificate: "not-a-pem".to_owned(),
            ..Certificates::default()
        };
        assert!(with_client_only.check(false).is_err());
        assert!(with_client_only.check(true).is_err());

        let key_in_ca = Certificates {
            ca: "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----".to_owned(),
            ..Certificates::default()
        };
        let err = key_in_ca.check(true).err();
        assert!(err
            .map(|e| e.message().to_owned())
            .unwrap_or_default()
            .contains("holds a private key"));

        let oversized_ca = Certificates {
            ca: "A".repeat(70_000),
            ..Certificates::default()
        };
        let err = oversized_ca.check(true).err();
        assert!(err
            .map(|e| e.message().to_owned())
            .unwrap_or_default()
            .contains("longer than 64 KB"));

        let invalid_ca = Certificates {
            ca: "not a cert".to_owned(),
            ..Certificates::default()
        };
        let err = invalid_ca.check(true).err();
        assert!(err
            .map(|e| e.message().to_owned())
            .unwrap_or_default()
            .contains("not a certificate in PEM"));
    }

    #[test]
    fn why_refused_covers_all_tls_error_codes() {
        let none = Certificates::default();
        let with_ca = Certificates {
            ca: "ca".to_owned(),
            ..Certificates::default()
        };
        let with_client = Certificates {
            client_certificate: "cert".to_owned(),
            client_key: "key".to_owned(),
            ..Certificates::default()
        };

        assert!(
            why_refused("DEPTH_ZERO_SELF_SIGNED_CERT", "lapi.local", &with_ca)
                .is_some_and(|s| s.contains("CA certificate the connection holds"))
        );
        assert!(
            why_refused("UNABLE_TO_VERIFY_LEAF_SIGNATURE", "lapi.local", &none)
                .is_some_and(|s| s.contains("does not trust"))
        );
        assert!(why_refused("CERT_HAS_EXPIRED", "lapi.local", &none)
            .is_some_and(|s| s.contains("has expired")));
        assert!(why_refused("CERT_NOT_YET_VALID", "lapi.local", &none)
            .is_some_and(|s| s.contains("not valid yet")));
        assert!(
            why_refused("ERR_TLS_CERT_ALTNAME_INVALID", "lapi.local", &none)
                .is_some_and(|s| s.contains("not for lapi.local"))
        );
        assert!(why_refused(
            "ERR_SSL_TLSV13_ALERT_CERTIFICATE_REQUIRED",
            "lapi.local",
            &with_client
        )
        .is_some_and(|s| s.contains("did not take the client certificate")));
        assert!(why_refused(
            "ERR_SSL_TLSV13_ALERT_CERTIFICATE_REQUIRED",
            "lapi.local",
            &none
        )
        .is_some_and(|s| s.contains("takes no client without a certificate")));
        assert!(why_refused("SOME_OTHER_ERROR", "lapi.local", &none).is_none());
        assert!(
            why_refused("ERR_SSL_TLSV1_ALERT_UNKNOWN_CA", "lapi.local", &none)
                .is_some_and(|s| s.contains("TLS handshake"))
        );
        assert!(
            why_refused("ERR_SSL_TLSV1_ALERT_UNKNOWN_CA", "lapi.local", &with_client)
                .is_some_and(|s| s.contains("not signed by the CA"))
        );
        assert!(why_refused(
            "ERR_SSL_SSLV3_ALERT_CERTIFICATE_EXPIRED",
            "lapi.local",
            &with_client
        )
        .is_some_and(|s| s.contains("expired")));
        assert!(why_refused(
            "ERR_SSL_SSLV3_ALERT_CERTIFICATE_REVOKED",
            "lapi.local",
            &with_client
        )
        .is_some_and(|s| s.contains("revoked")));
        assert!(why_refused(
            "ERR_SSL_TLSV1_ALERT_BAD_CERTIFICATE",
            "lapi.local",
            &with_client
        )
        .is_some_and(|s| s.contains("refused the client certificate")));
    }
}
