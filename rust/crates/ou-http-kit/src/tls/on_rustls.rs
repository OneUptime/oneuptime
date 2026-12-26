//! How the agent's and the command line's HTTP clients take their TLS: reqwest makes its
//! connections with rustls, set up by `ou-rustls`.

use super::library::{Connector as Client, Roots, TlsError};
use super::{with_roots, CertificateCheck, TrustRoots};
use reqwest::ClientBuilder;
use rustls::ClientConfig;
use std::error::Error as StdError;

/// What reqwest takes.
pub(super) type Connector = ClientConfig;

pub(super) const IS_NAMED_BY_THE_URL: bool = true;

pub(super) fn connector(client: &Client) -> Connector {
    client.config()
}

pub(super) fn onto(client: &Client, builder: ClientBuilder) -> ClientBuilder {
    builder.use_preconfigured_tls(connector(client))
}

/// `builder`, trusting `only` these, or this process's roots, and checking as this process does.
/// It speaks HTTP/1.1, which reqwest always has: a client that speaks HTTP/2 too says so itself
/// ([`super::ClientTls::offering`]). What `builder` is told of its TLS afterwards does nothing.
pub(super) fn trusting(builder: ClientBuilder, only: Option<&Roots>) -> ClientBuilder {
    let roots = only.cloned().unwrap_or_else(Roots::of_process);
    with_roots(builder, CertificateCheck::of_process(), &TrustRoots(roots))
}

pub(super) fn is_of_tls(error: &(dyn StdError + 'static)) -> bool {
    error.is::<rustls::Error>()
}

pub(super) fn reason(cause: &(dyn StdError + 'static)) -> Option<TlsError> {
    let by_rustls = cause.downcast_ref().map(TlsError::of_rustls);
    by_rustls.or_else(|| cause.downcast_ref::<TlsError>().cloned())
}

/// rustls makes the connection to a proxy as the one to a server.
pub(super) fn reason_of_a_proxy(_cause: &(dyn StdError + 'static)) -> Option<TlsError> {
    None
}
