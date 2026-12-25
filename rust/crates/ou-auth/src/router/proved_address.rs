//! What becomes of an account whose address waits to be confirmed, once its owner signs in
//! another way than with the password it was signed up for with.

use super::*;

/// Confirms the address of `user`'s account where it still waits for that. Whoever signs in has
/// just proved that the address is theirs: a provider vouches for it, or a link emailed to it was
/// opened.
///
/// A password that was chosen for the account before that, and that nobody ever signed in with,
/// goes: nothing says that whoever chose it reads the mailbox. The owner is told, once the request
/// is answered. An account somebody has signed in to before keeps its password: a server admin has
/// moved it to this address since.
///
/// While the account cannot be written, this fails, and with it the sign-in.
pub(crate) async fn confirm_proved_address(
    state: &IdentityAppState,
    user: &mut UserRecord,
) -> Result<(), AuthError> {
    let secret = &state.config.encryption_secret;
    if confirm_address_in(state.store.as_ref(), secret, user).await? {
        tell_of_removed_password(state, user);
    }
    Ok(())
}

/// [`confirm_proved_address`] in `store`, whose passwords are hashed with `secret`. Says whether
/// a password went.
pub(super) async fn confirm_address_in(
    store: &dyn IdentityStore,
    secret: &str,
    user: &mut UserRecord,
) -> Result<bool, AuthError> {
    if user.is_email_verified {
        return Ok(false);
    }
    let read = user.clone();
    let has_chosen_password = !user.password_hash.is_empty() && !user.is_password_generated;
    let loses_password = has_chosen_password && !store.has_been_signed_in_to(&user.id).await?;
    if loses_password {
        // One nobody knows, as an account a provider makes has.
        let salt = PasswordHash::generate_salt();
        user.password_hash = PasswordHash::hash(&generate_opaque_token(), &salt, secret)?;
        user.password_salt = Some(salt);
        user.is_password_generated = true;
    }
    user.is_email_verified = true;
    store.update_user(&read, user).await?;
    store.on_email_verified(&user.id).await?;
    Ok(loses_password)
}

/// Emails the owner of `user`'s account that its password was removed, and how to set one of
/// their own. Whoever single sign-on signs in by then is not told: they have no use for one.
fn tell_of_removed_password(state: &IdentityAppState, user: &UserRecord) {
    let (store, mailer) = (Arc::clone(&state.store), Arc::clone(&state.mailer));
    let user = user.clone();
    state.after_answer.run(async move {
        let is_managed = store.is_user_managed_by_sso(&user).await;
        let is_managed = is_managed.unwrap_or_else(|error| {
            tracing::warn!(%error, user_id = %user.id, "Whether single sign-on manages a person's sign-in could not be read; they are told that their password was removed.");
            false
        });
        if is_managed {
            return;
        }
        let mail = AccountMail {
            kind: AccountMailKind::SignUpPasswordRemoved,
            to: user.email,
            subject: format!("Your {PRODUCT_NAME} password was removed"),
            link: None,
        };
        mailer.send(mail).await;
    });
}
