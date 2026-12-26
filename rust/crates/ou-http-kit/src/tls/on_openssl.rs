//! How the server's and the probe's HTTP clients take their TLS: reqwest makes its connections
//! with the workspace's own `native-tls`, which is `ou-tls`.

use super::library::{Check, Connector as Client, Roots, TlsError};
use crate::proxy::ProxyConfig;
use reqwest::ClientBuilder;
use std::error::Error as StdError;

/// What reqwest, sqlx and fred take.
pub(super) type Connector = native_tls::TlsConnector;

pub(super) const IS_NAMED_BY_THE_URL: bool = false;

pub(super) fn connector(client: &Client) -> Connector {
    client.clone().into()
}

pub(super) fn onto(client: &Client, builder: ClientBuilder) -> ClientBuilder {
    let proxies = ProxyConfig::of_process().all();
    builder.use_preconfigured_tls(connector(client).through(&proxies))
}

/// `builder`, trusting `only` these, or this process's roots, which `native-tls` trusts by
/// itself, and checking as this process does.
pub(super) fn trusting(builder: ClientBuilder, only: Option<&Roots>) -> ClientBuilder {
    let builder = match only {
        None => builder,
        Some(roots) => roots
            .der()
            .iter()
            .filter_map(|certificate| reqwest::Certificate::from_der(certificate).ok())
            .fold(
                builder.tls_built_in_root_certs(false),
                ClientBuilder::add_root_certificate,
            ),
    };
    match Check::of_process() {
        Check::Skipped => builder.danger_accept_invalid_certs(true),
        Check::Required | Check::ChainOnly => builder,
    }
}

/// All of reqwest's are `native-tls`'s.
pub(super) fn is_of_tls(_error: &(dyn StdError + 'static)) -> bool {
    false
}

pub(super) fn reason(cause: &(dyn StdError + 'static)) -> Option<TlsError> {
    cause.downcast_ref::<TlsError>().cloned()
}

pub(super) fn reason_of_a_proxy(cause: &(dyn StdError + 'static)) -> Option<TlsError> {
    let error = cause.downcast_ref::<native_tls::ProxyError>()?;
    Some(error.get_ref().clone())
}
