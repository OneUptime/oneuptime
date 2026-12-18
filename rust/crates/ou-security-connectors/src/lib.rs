//! The security products OneUptime is connected to, read as Node's
//! `Server/Utils/SecurityEvent/Connectors` read them: what each one is called and asks for
//! ([`catalog`], [`settings`]), how its API is asked ([`transport`]), and one module per product
//! that signs in, reads what it made in a stretch of time and tests its connection
//! ([`SecurityEventConnector`]).
//!
//! The poller, its runs and the routes are `ou-domain-platform`'s `security_connections`: they
//! only ever talk to a [`SecurityEventConnector`], so a product is a client, a normalizer
//! (`ou_security::connector_normalizers`) and one type here, nothing else.
//!
//! A connector lists records by when their source CREATED them, never by when what they are about
//! happened: a rule that runs hourly makes a detection long after the events it matched, and a
//! cursor that moves over event time would skip it.
//!
//! Secrets never leave a connector: not in an error, a check or a log line ([`redaction`]).

pub mod aws_security_hub;
pub mod catalog;
pub mod cloudflare;
pub mod crowdsec;
pub mod crowdstrike_falcon;
pub mod elastic_security;
mod google;
pub mod google_workspace;
mod microsoft;
pub mod microsoft_defender_xdr;
pub mod microsoft_entra_id;
pub mod microsoft_sentinel;
pub mod neuvector;
pub mod okta;
mod ordered_read;
mod pem;
pub mod redaction;
pub mod response_http;
mod retry;
pub mod settings;
pub mod splunk;
#[cfg(feature = "testing")]
pub mod testing;
pub mod transport;
mod types;

pub use catalog::{ConnectorDefinition, Provider};
pub use transport::{ConnectorTransport, HttpBody, HttpRequest, HttpResponse, TransportError};
pub use types::*;

use std::sync::Arc;

/// Whether this server reads `provider`. A connection to one it does not read fails its runs,
/// saying so, and keeps its cursor, so nothing is missed once it is read.
pub const fn is_read_by_this_server(provider: Provider) -> bool {
    matches!(
        provider,
        Provider::OktaSystemLog
            | Provider::CrowdStrikeFalcon
            | Provider::SplunkEnterpriseSecurity
            | Provider::ElasticSecurity
            | Provider::AwsSecurityHub
            | Provider::GoogleWorkspace
            | Provider::Cloudflare
            | Provider::MicrosoftDefenderXdr
            | Provider::MicrosoftEntraId
            | Provider::MicrosoftSentinel
    )
}

/// Whether this server tests `provider`'s connections: those of a product it reads, and those of
/// one whose alerts are sent to it.
pub const fn is_tested_by_this_server(provider: Provider) -> bool {
    is_read_by_this_server(provider) || matches!(provider, Provider::CrowdSec | Provider::NeuVector)
}

/// The connector of `provider`, asking its API through `transport`
/// (`SecurityEventConnectorRegistry.getConnector`).
///
/// # Errors
///
/// When this server does not read the product yet.
pub fn connector(
    provider: Provider,
    transport: Arc<dyn ConnectorTransport>,
) -> Result<Arc<dyn SecurityEventConnector>, ConnectorError> {
    Ok(match provider {
        Provider::OktaSystemLog => Arc::new(okta::OktaConnector::new(transport)),
        Provider::CrowdStrikeFalcon => {
            Arc::new(crowdstrike_falcon::CrowdStrikeFalconConnector::new(transport))
        }
        Provider::SplunkEnterpriseSecurity => Arc::new(splunk::SplunkConnector::new(transport)),
        Provider::ElasticSecurity => {
            Arc::new(elastic_security::ElasticSecurityConnector::new(transport))
        }
        Provider::AwsSecurityHub => Arc::new(aws_security_hub::AwsSecurityHubConnector::new(transport)),
        Provider::GoogleWorkspace => Arc::new(google_workspace::GoogleWorkspaceConnector::new(transport)),
        Provider::Cloudflare => Arc::new(cloudflare::CloudflareConnector::new(transport)),
        Provider::MicrosoftDefenderXdr => Arc::new(
            microsoft_defender_xdr::MicrosoftDefenderXdrConnector::new(transport),
        ),
        Provider::MicrosoftEntraId => {
            Arc::new(microsoft_entra_id::MicrosoftEntraIdConnector::new(transport))
        }
        Provider::MicrosoftSentinel => {
            Arc::new(microsoft_sentinel::MicrosoftSentinelConnector::new(transport))
        }
        // A product that sends its alerts is never polled: only its test is asked of it.
        Provider::CrowdSec => Arc::new(crowdsec::CrowdSecConnector::new(transport)),
        Provider::NeuVector => Arc::new(neuvector::NeuVectorConnector::new(transport)),
        other => {
            return Err(ConnectorError::new(format!(
                "{} is not read by this OneUptime server yet. The connection keeps its place, and is read from there once it is.",
                other.definition().title
            )))
        }
    })
}
