//! Setting up a first second step while signing in (Node's
//! `Types/Accounts/SecondStepEnrolment`, and the two enrolments of
//! `Authentication.ts`'s `login`): an account that must use two-factor
//! authentication and has nothing set up behind it sets up an authenticator
//! app or a security key before it is signed in.
//!
//! An enrolment is only ever the completion of a requirement the server
//! imposed. Every one of its requests asks [`assert_may_enrol`] first, before
//! it looks at what it was sent.

use crate::store::{IdentityStore, UserRecord};
use crate::AuthError;

/// The refusal of an enrolment for an account that needs no second step
/// (Node's `getEnrolmentRefusal`).
pub const ENROLMENT_NOT_REQUIRED_MESSAGE: &str =
    "Two factor authentication is not required for this account.";

/// The refusal of an enrolment for an account that has a second step: that
/// step is what signs it in (Node's `getEnrolmentRefusal`).
pub const ENROLMENT_ALREADY_SET_UP_MESSAGE: &str =
    "Two factor authentication is already set up for this account.";

/// What a person whose sign-in single sign-on manages is told when they would
/// change it (Node's `SSO_MANAGED_SIGN_IN_MESSAGE`).
pub const SSO_MANAGED_SIGN_IN_MESSAGE: &str = "Your organization signs you in with single sign-on (SSO), so your password, passkeys and two-factor authentication are managed by your identity provider, not by OneUptime.";

/// The refusal of a phone's passkey on a server that is not reached over
/// HTTPS, where no browser could run its prompt.
pub const PASSKEY_NEEDS_HTTPS_MESSAGE: &str = "This server is not reached over HTTPS, so a passkey cannot be set up for it. Set up an authenticator app instead.";

/// The name a security key set up at sign-in is listed by
/// (`SIGN_IN_SECURITY_KEY_NAME`).
pub const SIGN_IN_SECURITY_KEY_NAME: &str = "Security Key";

/// The name a passkey set up from the mobile app is listed by
/// (`SIGN_IN_PASSKEY_NAME`).
pub const SIGN_IN_PASSKEY_NAME: &str = "Passkey";

/// Refuses a change to `user`'s own password, passkeys or second steps while
/// single sign-on manages their sign-in
/// (`SsoManagedSignIn.assertMayChangeLocalSignInFor`).
pub async fn assert_may_change_local_sign_in(
    store: &dyn IdentityStore,
    user: &UserRecord,
) -> Result<(), AuthError> {
    if store.is_user_managed_by_sso(user).await? {
        return Err(AuthError::BadData(SSO_MANAGED_SIGN_IN_MESSAGE.to_string()));
    }
    Ok(())
}

/// Refuses setting up a first second step for `user`, whose password or
/// sign-in link the request has proved, unless the account must have one
/// (`is_required`) and has none, and single sign-on does not manage its
/// person's sign-in (Node's `getEnrolmentRefusal`, then
/// `assertMayEnrolASecondStep`).
pub async fn assert_may_enrol(
    store: &dyn IdentityStore,
    user: &UserRecord,
    is_required: bool,
) -> Result<(), AuthError> {
    if !is_required {
        return Err(AuthError::BadData(
            ENROLMENT_NOT_REQUIRED_MESSAGE.to_string(),
        ));
    }
    if has_app_or_key(store, &user.id).await? {
        return Err(AuthError::BadData(
            ENROLMENT_ALREADY_SET_UP_MESSAGE.to_string(),
        ));
    }
    assert_may_change_local_sign_in(store, user).await
}

/// Whether `user_id` has anything to pass a second step with: an authenticator app that was set up
/// to its end, a security key or passkey, or a backup code that is left.
pub async fn is_set_up(store: &dyn IdentityStore, user_id: &str) -> Result<bool, AuthError> {
    Ok(
        has_app_or_key(store, user_id).await?
            || store.count_unused_backup_codes(user_id).await? > 0,
    )
}

async fn has_app_or_key(store: &dyn IdentityStore, user_id: &str) -> Result<bool, AuthError> {
    let apps = store.list_totp_authenticators(user_id).await?;
    Ok(apps.iter().any(|app| app.is_verified)
        || !store.list_webauthn_credentials(user_id).await?.is_empty())
}
