//! The TLS of a connection to OneUptime's own PostgreSQL, as the settings `DATABASE_SSL_*` ask
//! for it, and why one was not made.

use ou_config::PostgresTls;
use ou_tls::TlsError;
use sqlx::postgres::{PgConnectOptions, PgSslMode};

/// `options` with the TLS `tls` asks for, or without any.
///
/// Where the server's certificate is checked, it is against the CA of `tls` alone, as Node did,
/// or without one against this process's roots: the public ones and those of the file
/// `NODE_EXTRA_CA_CERTS` names.
pub fn with_tls(options: PgConnectOptions, tls: Option<&PostgresTls>) -> PgConnectOptions {
    let Some(tls) = tls else {
        return options.ssl_mode(PgSslMode::Disable);
    };
    let mut options = options.ssl_mode(if tls.verify {
        PgSslMode::VerifyFull
    } else {
        PgSslMode::Require
    });
    if let Some(ca) = &tls.ca_pem {
        options = options.ssl_root_cert_from_pem(ca.as_bytes().to_vec());
    }
    if let Some(cert) = &tls.cert_pem {
        options = options.ssl_client_cert_from_pem(cert.as_bytes());
    }
    if let Some(key) = &tls.key_pem {
        options = options.ssl_client_key_from_pem(key.as_bytes());
    }
    options
}

/// Why TLS to PostgreSQL failed, if that is what `error` is about.
pub fn tls_error(error: &sqlx::Error) -> Option<&TlsError> {
    let sqlx::Error::Tls(error) = error else {
        return None;
    };
    TlsError::of(error.downcast_ref::<native_tls::Error>()?.get_ref())
}
