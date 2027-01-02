//! What becomes of an account that somebody else may have made, once its owner signs in another
//! way than with the password it was signed up for with.

use super::*;
use crate::message_page::{InviteMessageParagraph, InviteMessagePart};

/// What went from an account as its owner signed in, because somebody else may have set it up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Gone {
    Nothing,
    /// The password it was signed up for with, which nobody had signed in with.
    UnusedPassword,
    /// Whatever there was to sign in to it with, and its sessions.
    EveryWayIn,
}

/// Whether the password of `user`'s account may be somebody else's: it was chosen while the
/// address waited to be confirmed, and nobody ever signed in with it. Anyone can sign up with
/// another person's address.
pub(super) async fn may_have_a_strangers_password(
    store: &dyn IdentityStore,
    user: &UserRecord,
) -> Result<bool, AuthError> {
    let is_waiting = user.has_chosen_password() && !user.is_email_verified;
    Ok(is_waiting && !store.has_been_signed_in_to(&user.id).await?)
}

/// Confirms the address of `user`'s account where it still waits for that. Whoever signs in has
/// just proved that the address is theirs: a provider vouches for it, or a link emailed to it was
/// opened.
///
/// A password that was chosen for the account before that, and that nobody ever signed in with,
/// goes: nothing says that whoever chose it reads the mailbox. An account somebody has signed in
/// to before keeps its password: a server admin has moved it to this address since.
///
/// An address can count as confirmed although nobody had confirmed it: the server could not
/// email it a link when the account was made ([`IdentityStore::is_address_unproved`]). Whoever
/// made the account has used it since, so its sessions, passkeys, second steps and connected MCP
/// clients go with the password.
///
/// None of it comes back. So this comes last, right before the session is issued: whoever is
/// turned away keeps what they had. The owner is emailed what went. While the account cannot be
/// written, this fails, and with it the sign-in.
pub(crate) async fn confirm_proved_address(
    state: &IdentityAppState,
    user: &mut UserRecord,
) -> Result<Gone, AuthError> {
    confirm_address(state, user, None).await
}

/// [`confirm_proved_address`] where a link signs `user` in and they have just set up the
/// authenticator app `own_app` with it, which stays.
pub(super) async fn confirm_address_with_app(
    state: &IdentityAppState,
    user: &mut UserRecord,
    own_app: &str,
) -> Result<Gone, AuthError> {
    confirm_address(state, user, Some(own_app)).await
}

/// [`confirm_proved_address`] where the own provider of a project signs `user` in. Whoever may
/// make a project may have such a provider, and it vouches for anybody: that proves nothing which
/// lasts. So an account whose address counts as confirmed loses nothing here. One whose address
/// waits is confirmed as ever, but goes on being unproved ([`IdentityStore::is_address_unproved`]),
/// and so does one that nobody has used yet: it was made for somebody, by this sign-in or an
/// invitation. Whatever is added to them ends with the first proof that lasts.
///
/// On OneUptime Cloud a link emailed to the address has proved it before a project's provider
/// signs anybody in.
pub(super) async fn confirm_address_for_project(
    state: &IdentityAppState,
    user: &mut UserRecord,
) -> Result<Gone, AuthError> {
    if state.config.is_billing_enabled {
        return confirm_proved_address(state, user).await;
    }
    let (store, secret) = (state.store.as_ref(), &state.config.encryption_secret);
    let is_used = user.has_chosen_password() || store.has_been_signed_in_to(&user.id).await?;
    if user.is_email_verified && is_used {
        return Ok(Gone::Nothing);
    }
    let read = user.clone();
    let gone = if make_confirmed(store, secret, user).await? {
        Gone::UnusedPassword
    } else {
        Gone::Nothing
    };
    store.update_unproved_user(&read, user).await?;
    tell_by_email(state, user, gone);
    Ok(gone)
}

async fn confirm_address(
    state: &IdentityAppState,
    user: &mut UserRecord,
    own_app: Option<&str>,
) -> Result<Gone, AuthError> {
    let (store, secret) = (state.store.as_ref(), &state.config.encryption_secret);
    let gone = if user.is_email_verified {
        give_to_its_owner(store, secret, user, own_app).await?
    } else if confirm_address_in(store, secret, user).await? {
        Gone::UnusedPassword
    } else {
        Gone::Nothing
    };
    tell_by_email(state, user, gone);
    Ok(gone)
}

/// Confirms the address that `user`'s account waits to have confirmed, in `store`, whose passwords
/// are hashed with `secret`. Says whether a password went.
pub(super) async fn confirm_address_in(
    store: &dyn IdentityStore,
    secret: &str,
    user: &mut UserRecord,
) -> Result<bool, AuthError> {
    let read = user.clone();
    let loses_password = make_confirmed(store, secret, user).await?;
    store.update_user(&read, user).await?;
    Ok(loses_password)
}

/// Makes `user` what their account is once its address is confirmed, for the caller to write. Says
/// whether a password goes.
async fn make_confirmed(
    store: &dyn IdentityStore,
    secret: &str,
    user: &mut UserRecord,
) -> Result<bool, AuthError> {
    let loses_password = may_have_a_strangers_password(store, user).await?;
    if loses_password {
        replace_password(user, secret)?;
    }
    user.is_email_verified = true;
    Ok(loses_password)
}

/// Ends what was there before in `user`'s account, whose address counts as confirmed, where nobody
/// had confirmed it.
async fn give_to_its_owner(
    store: &dyn IdentityStore,
    secret: &str,
    user: &mut UserRecord,
    own_app: Option<&str>,
) -> Result<Gone, AuthError> {
    if !store.is_address_unproved(&user.id).await? {
        return Ok(Gone::Nothing);
    }
    // While the server requires single sign-on, what somebody saved to sign in with works for
    // master admins alone. It is kept for everybody else, as an admin turns the requirement off
    // when the provider fails. So only the sessions and MCP clients without single sign-on end
    // here, and the address goes on being unproved. That leaves somebody else who made the account
    // two ways in: what they saved, from the day the requirement is off until the owner proves the
    // address again, and a session that the own provider of a project opened for them.
    if !user.is_master_admin && store.get_global_settings().await?.is_sso_required {
        store.end_sign_ins_without_sso(&user.id).await?;
        return Ok(Gone::Nothing);
    }
    let read = user.clone();
    replace_password(user, secret)?;
    user.enable_two_factor_auth = false;
    let given = store.give_to_owner_of_address(&read, user, own_app);
    if !given.await? {
        // Another sign-in of its owner was first, and the account has what that one left.
        *user = store.find_user_by_id(&read.id).await?.unwrap_or(read);
        return Ok(Gone::Nothing);
    }
    Ok(Gone::EveryWayIn)
}

/// Gives `user` a password that nobody knows, as an account a provider makes has.
fn replace_password(user: &mut UserRecord, secret: &str) -> Result<(), AuthError> {
    let salt = PasswordHash::generate_salt();
    user.password_hash = PasswordHash::hash(&generate_opaque_token(), &salt, secret)?;
    user.password_salt = Some(salt);
    user.is_password_generated = true;
    Ok(())
}

/// Where a sign-in ends: at `to`, with the `cookies` that sign the browser in to `user`, or with
/// none in the mobile app, whose own link `to` is then. Where no email can tell its person what
/// has `gone` from the account, they read it first.
pub(super) async fn arrive(
    state: &IdentityAppState,
    gone: Gone,
    user: &UserRecord,
    to: &str,
    cookies: &[BuiltCookie],
) -> Result<Response, AuthError> {
    let store = state.store.as_ref();
    // An email is trusted to reach them on the cloud. Where it cannot be told whether one can be
    // sent, they read the page: at worst they are told twice.
    if gone == Gone::Nothing
        || state.config.is_billing_enabled
        || store.can_send_email_publicly().await.unwrap_or(false)
    {
        return redirect_with_cookies(to, cookies);
    }
    let advice = match new_password_of(store, user).await {
        NewPassword::IfWanted => {
            Some("If you want to sign in with a password too, set a new one in ")
        }
        NewPassword::Now => Some("You are a master admin of this server and need a password to get in when single sign-on does not work. Set a new one now in "),
        NewPassword::NotTheirs | NewPassword::JustSet => None,
    };
    if gone == Gone::UnusedPassword && advice.is_none() {
        return redirect_with_cookies(to, cookies);
    }
    let (title, mut paragraphs) = said_of(gone, &user.email);
    if let Some(advice) = advice {
        let settings = "User Profile > Security > Password Management".to_string();
        // The browser that the mobile app opened is not signed in itself.
        let settings = if cookies.is_empty() {
            InviteMessagePart::Text(settings)
        } else {
            let server = state.config.server_address();
            InviteMessagePart::Link {
                text: settings,
                href: format!("{server}/dashboard/user-profile/password-management"),
                is_web_link: false,
            }
        };
        paragraphs.push(vec![
            InviteMessagePart::Text(advice.to_string()),
            settings,
            InviteMessagePart::Text(".".to_string()),
        ]);
    }
    let on = format!("Continue to {PRODUCT_NAME}");
    let page = message_page::response_with_button(title, &paragraphs, (&on, to));
    Ok(attach_cookies(page, cookies))
}

/// The title and the words of the page that says what has `gone` from the account at `email`.
fn said_of(gone: Gone, email: &str) -> (&'static str, Vec<InviteMessageParagraph>) {
    let (title, words) = if gone == Gone::UnusedPassword {
        (
            "Your password was removed.",
            vec![
                format!("You signed in as {email}, which confirmed that the address is yours. The account had a password already. It was set while nobody had confirmed the address, so we cannot tell whether you chose it or somebody else did."),
                "We removed it. You can go on signing in the way you just did.".to_string(),
            ],
        )
    } else {
        (
            "Your sign-in settings were removed.",
            vec![
                format!("You signed in as {email}, which confirmed that the address is yours. We have no record that anybody confirmed it before, so somebody else could have set up this account's sign-in settings."),
                "We removed any password, passkeys, two-factor authentication and connected MCP clients it had, and signed it out everywhere else. You can go on signing in the way you just did.".to_string(),
                "Phone numbers, webhooks and other notification methods are still there. In each of your projects, look through them in User Settings > Notification Methods, and remove any that you did not add.".to_string(),
            ],
        )
    };
    let paragraph = |said: String| vec![InviteMessagePart::Text(said)];
    (title, words.into_iter().map(paragraph).collect())
}

/// What `user`, whose old password is gone, is told of a new one.
async fn new_password_of(store: &dyn IdentityStore, user: &UserRecord) -> NewPassword {
    if user.is_master_admin {
        return NewPassword::Now;
    }
    match store.is_user_managed_by_sso(user).await {
        Ok(true) => NewPassword::NotTheirs,
        Ok(false) => NewPassword::IfWanted,
        Err(error) => {
            tracing::warn!(%error, user_id = %user.id, "Whether single sign-on manages a person's sign-in could not be read; they are told how to set a password.");
            NewPassword::IfWanted
        }
    }
}

/// Emails the owner of `user`'s account what has `gone` from it, and how to set a password of
/// their own. Whoever single sign-on signs in has no use for one, and is not told of one that
/// nobody had used. Where nothing can be emailed, the page says it ([`arrive`]).
fn tell_by_email(state: &IdentityAppState, user: &UserRecord, gone: Gone) {
    if gone == Gone::Nothing {
        return;
    }
    let (store, mailer) = (Arc::clone(&state.store), Arc::clone(&state.mailer));
    let user = user.clone();
    state.after_answer.run(async move {
        let new_password = new_password_of(store.as_ref(), &user).await;
        let mail = match gone {
            Gone::EveryWayIn => sign_in_settings_removed(user.email, new_password),
            _ if new_password == NewPassword::NotTheirs => return,
            _ => AccountMail {
                kind: AccountMailKind::SignUpPasswordRemoved,
                to: user.email,
                subject: format!("Your {PRODUCT_NAME} password was removed"),
                link: None,
            },
        };
        mailer.send(mail).await;
    });
}

/// The email `to` the owner of an account that whatever there was to sign in to it with was
/// removed, which also tells them of a `new_password`.
fn sign_in_settings_removed(to: String, new_password: NewPassword) -> AccountMail {
    AccountMail {
        kind: AccountMailKind::SignInSettingsRemoved { new_password },
        to,
        subject: format!("Your {PRODUCT_NAME} sign-in settings were removed"),
        link: None,
    }
}

/// Whether the password that an emailed link is about to set for `user`'s account ends whatever
/// else there is to sign in to it with ([`IdentityStore::set_password_and_end_sessions`]): nobody
/// has proved the address yet. With two-factor authentication on, it does not: a mailbox alone does
/// not get past that.
pub(super) async fn ends_other_ways_in(
    store: &dyn IdentityStore,
    user: &UserRecord,
) -> Result<bool, AuthError> {
    Ok(!user.enable_two_factor_auth && store.is_address_unproved(&user.id).await?)
}

/// Emails the owner of `user`'s account, who has just set its password, that it did.
pub(super) fn tell_of_other_ways_in(state: &IdentityAppState, user: &UserRecord) {
    let mailer = Arc::clone(&state.mailer);
    let mail = sign_in_settings_removed(user.email.clone(), NewPassword::JustSet);
    let told = async move { mailer.send(mail).await };
    state.after_answer.run(told);
}
