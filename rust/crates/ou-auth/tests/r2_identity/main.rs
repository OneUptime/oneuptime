//! Identity routes behaving as Node's do - accounts, their emailed links and
//! single sign-on: one test binary, so its suites share one harness.

mod account_links;
mod attempt_limits;
mod client_bodies;
mod common;
mod saml_issuer;
mod sign_up;
mod sso_confirmation;
