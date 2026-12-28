//! Consolidated integration tests for `ou-auth` (#15509).

#[path = "../f5_common/mod.rs"]
mod f5_common;

mod audit_coverage_pg;
mod f4_email;
mod f4_mobile_sso;
mod f4_oidc;
mod f4_saml_response;
mod f4_saml_slo;
mod f5_identity_fixes;
mod f5_passkeys;
mod f5_router_paths;
mod f5_saml_sign_out;
mod f5_tokens;
mod identity_router_e2e;
mod joined_people_rules_pg;
mod member_set_up_pg;
mod oidc_sign_out_check;
mod pg_store_reads;
mod pg_store_rows;
mod r2_nothing_secret_is_printed;
mod r2_reauth_webauthn;
mod r2_sso_saml_sign_out;
mod r2_sso_slo_request_id;
mod seats_pg;
mod server_sso_attachments;
mod session_audit_pg;
mod sign_in_attempts_counted;
mod wave3f_sso_and_leave_cleanup;
