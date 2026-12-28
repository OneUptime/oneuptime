//! At which addresses nobody opens an account: OneUptime Cloud has none at a disposable email
//! service, and no server one at a domain its master admin blocked
//! ([`email_domain_blocklist`]).
//!
//! An account somebody uses stays as it is, and signs its person in as before. One that was made
//! for them, by an invitation or by an identity provider's user sync, and that nobody has used is
//! as good as none: opening it is their sign-up. A self-hosted server's identity providers still
//! sign them in, and a link its master admin gives them still sets their password.

use super::*;

/// What whoever would open the account of `email` is told where nobody may; `None` where they
/// may, and where `account`, the one the address has, was opened before.
pub(crate) async fn opening_refusal(
    state: &IdentityAppState,
    settings: &GlobalAuthSettings,
    email: &str,
    account: Option<&UserRecord>,
) -> Result<Option<&'static str>, AuthError> {
    let refusal = email_domain_blocklist::account_refusal(
        email,
        state.config.is_billing_enabled,
        settings.blocked_email_domains.as_deref(),
    );
    if let (Some(_), Some(account)) = (refusal, account) {
        if was_opened(state, account).await? {
            return Ok(None);
        }
    }
    Ok(refusal)
}

/// Whether anybody has opened `account`: chosen its password, or signed in to it.
async fn was_opened(state: &IdentityAppState, account: &UserRecord) -> Result<bool, AuthError> {
    let has_chosen_password = !account.password_hash.is_empty() && !account.is_password_generated;
    Ok(has_chosen_password || state.store.has_been_signed_in_to(&account.id).await?)
}
