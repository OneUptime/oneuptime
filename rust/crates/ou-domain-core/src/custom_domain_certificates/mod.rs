//! A custom domain's free certificate, from the moment its CNAME record is found until it is
//! renewed and its owners are told why it may stop working (#14509): Node's
//! `Utils/Greenlock/*`, `Utils/CustomDomain/*` and the certificate steps of
//! `StatusPageDomainService`, `DashboardDomainService` and `FormDomainService`, behind the
//! `StatusPageCerts:*`, `DashboardCerts:*`, `FormCerts:*` and `Certificates:*` jobs.
//!
//! The three kinds of custom domain go through the same steps, once: what differs between
//! them is their table, their CNAME target and the address that proves a domain reaches this
//! installation ([`domains::verification_url`]).
//!
//! - [`orders`]: what every order takes and keeps: the name's lock, the installation's Let's
//!   Encrypt allowance, the caller's share, the failed orders and their back-off.
//! - [`reach`]: whether a domain points here and serves its certificate: its verification
//!   address, then its CNAME chain.
//! - [`domains`]: the steps themselves, the sweeps the jobs run.
//! - [`jobs`]: the fifteen jobs that run them, and the daily notice to the owners.
//! - [`notices`]: what a project's owners are told of their domains' certificates.

pub mod domains;
pub mod jobs;
pub mod notices;
pub mod orders;
pub mod reach;
