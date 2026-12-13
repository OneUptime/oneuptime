//! Identity routes behaving as Node's do - accounts, their emailed links and
//! single sign-on: one test binary, so its suites share one harness.

mod account_links;
mod attempt_limits;
mod client_bodies;
mod common;
mod oidc_checks;
mod private_links;
mod saml_issuer;
mod sign_in_answers;
mod sign_up;
mod sso_confirmation;
mod verification_resend;
