//! A custom domain's free certificate, from the moment its CNAME record is found until it is
//! renewed and its owners are told why it may stop working (#14509): Node's
//! `Utils/Greenlock/*`, `Utils/CustomDomain/*` and the certificate steps of
//! `StatusPageDomainService`, `DashboardDomainService` and `FormDomainService`, behind the
//! `StatusPageCerts:*`, `DashboardCerts:*`, `FormCerts:*` and `Certificates:*` jobs and the
//! Custom Domains pages' routes ([`crate::custom_domain_routes`]).
//!
//! The three kinds of custom domain go through the same steps, once: what differs between
//! them is their table, their CNAME target and the address that proves a domain reaches this
//! installation ([`domains::verification_url`]). The installation's own host is ordered the
//! same way ([`primary_host`]).
//!
//! - [`orders`]: what every order takes and keeps: the name's lock, the installation's Let's
//!   Encrypt allowance, the caller's share, the failed orders and their back-off.
//! - [`reach`]: whether a domain points here and serves its certificate: its verification
//!   address, then its CNAME chain.
//! - [`domains`]: the steps themselves, the sweeps the jobs run.
//! - [`on_demand`]: what a person does: Check now, Order SSL and Reissue SSL.
//! - [`jobs`]: the fifteen jobs that run the sweeps, the daily notice to the owners, and the
//!   installation's own host's.
//! - [`notices`]: what a project's owners are told of their domains' certificates.
//! - [`readiness`]: whether this server can serve a custom domain at all.

pub mod domains;
pub mod jobs;
pub mod notices;
pub mod on_demand;
pub mod orders;
pub mod primary_host;
pub mod reach;
pub mod readiness;

use std::sync::Arc;

/// What the Custom Domains routes work with on a server.
#[derive(Debug, Clone)]
pub struct CustomDomainServices {
    /// The certificate steps, shared with the jobs.
    pub certificates: Arc<domains::CustomDomainCertificates>,
    /// What this server still needs to serve a custom domain.
    pub readiness: Arc<readiness::CustomDomainServerReadiness>,
}
