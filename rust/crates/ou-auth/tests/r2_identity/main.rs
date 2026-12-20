//! Identity routes behaving as Node's do - accounts, their emailed links and
//! single sign-on: one test binary, so its suites share one harness.

mod account_links;
mod account_writes;
mod attempt_limits;
mod attribution_and_mobile_social;
mod captcha;
mod client_bodies;
mod common;
mod failed_sign_ins;
mod first_account;
mod message_limits;
mod oidc_callbacks;
mod oidc_checks;
mod password_upgrade;
mod private_answers;
mod private_links;
mod private_refresh;
mod provider_pages;
mod refresh;
mod saml_issuer;
mod second_step_codes;
mod second_step_enrolment;
mod sign_in_again;
mod sign_in_answers;
mod sign_in_methods;
mod sign_in_permissions;
mod sign_in_redirects;
mod sign_up;
mod sign_up_resend;
mod signing_out;
mod sso_confirmation;
mod sso_discovery;
mod sso_links_and_sign_up_invitation;
mod sso_routes;
mod transport_and_session_metadata;
mod verification_resend;
