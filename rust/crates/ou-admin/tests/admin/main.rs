//! The routes nginx and outside monitors ask the app, as the Node app's
//! tests hold them.

mod custom_domain_allowed;
mod ingress_certificates;
mod status_health;
mod support;
mod tls_certificates;
