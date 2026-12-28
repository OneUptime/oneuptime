//! Cloud WAF blocklist enforcement (`#10344` AWS WAF, `#10348` Azure WAF, `#10349` Google Cloud Armor).
//!
//! Covers:
//! - Pure planners, parsers, and localized reasons ([`types`])
//! - AWS WAFv2 IP sets & web ACL rules ([`aws`])
//! - Azure Application Gateway & Front Door WAF policies ([`azure`])
//! - Google Cloud Armor security policies & Enterprise address groups ([`gcp`])
//! - Lifecycle service (`check`, `put_back`, `remove`, `check_access`) ([`service`])
//! - Axum routes for `/api/security-block-cloud-waf/*` ([`routes`])

pub mod aws;
pub mod azure;
pub mod gcp;
pub mod routes;
pub mod service;
pub mod types;
