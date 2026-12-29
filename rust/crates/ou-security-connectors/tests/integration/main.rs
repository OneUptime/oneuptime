//! Consolidated integration tests for `ou-security-connectors` (#15509).

#[allow(dead_code)]
#[path = "../google_account/mod.rs"]
mod google_account;

mod alert_closing;
mod aws_security_hub;
mod aws_security_hub_sign_in;
mod cloudflare;
mod connectors_remediation_edges;
mod containment_edges;
mod crowdsec;
mod crowdsec_tls;
mod crowdstrike_falcon;
mod elastic_security;
mod google_secops;
mod google_workspace;
mod microsoft;
mod neuvector;
mod okta;
mod settings;
mod splunk;
mod transport;
