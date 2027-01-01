//! What becomes of an account whose address waits to be confirmed, once its owner signs in
//! another way than with the password it was signed up for with.

use super::*;
use tokio::sync::oneshot;

/// A sign-in that goes on. It is through once this is dropped, however it ended.
type SignInUnderWay = oneshot::Sender<()>;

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
/// goes: nothing says that whoever chose it reads the mailbox. The owner is told, once what this
/// answers is dropped: a sign-in that adds them to a project keeps it until it has. An account
/// somebody has signed in to before keeps its password: a server admin has moved it to this
/// address since.
///
/// While the account cannot be written, this fails, and with it the sign-in.
pub(crate) async fn confirm_proved_address(
    state: &IdentityAppState,
    user: &mut UserRecord,
) -> Result<SignInUnderWay, AuthError> {
    let secret = &state.config.encryption_secret;
    let (under_way, is_through) = oneshot::channel();
    if confirm_address_in(state.store.as_ref(), secret, user).await? {
        tell_of_removed_password(state, user, is_through);
    }
    Ok(under_way)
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
    let loses_password = may_have_a_strangers_password(store, user).await?;
    if loses_password {
        // One nobody knows, as an account a provider makes has.
        let salt = PasswordHash::generate_salt();
        user.password_hash = PasswordHash::hash(&generate_opaque_token(), &salt, secret)?;
        user.password_salt = Some(salt);
        user.is_password_generated = true;
    }
    user.is_email_verified = true;
    store.update_user(&read, user).await?;
    Ok(loses_password)
}

/// Emails the owner of `user`'s account that its password was removed, and how to set one of
/// their own. Whoever single sign-on signs in by the time the sign-in is through is not told: they
/// have no use for one.
fn tell_of_removed_password(
    state: &IdentityAppState,
    user: &UserRecord,
    is_through: oneshot::Receiver<()>,
) {
    let (store, mailer) = (Arc::clone(&state.store), Arc::clone(&state.mailer));
    let user = user.clone();
    state.after_answer.run(async move {
        // It ends with an error too, when the sign-in drops its side.
        let _ = is_through.await;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_mail::InMemoryAccountMailer;
    use crate::oidc::SsrfGuardedOidcHttpFetcher;
    use crate::passkeys::InMemoryChallengeStore;
    use crate::store::InMemoryIdentityStore;
    use crate::{AuthConfig, HttpProtocol};

    const PROJECT: &str = "10000000-0000-4000-8000-000000000001";

    /// A sign-in adds somebody to a project after it confirmed their address. Whether single
    /// sign-on manages how they sign in is asked when it has.
    #[tokio::test]
    async fn a_removed_password_is_told_once_the_sign_in_is_through(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for joins in [false, true] {
            let store = Arc::new(InMemoryIdentityStore::new());
            let teams = ["everybody".to_string()];
            store.seed_project(PROJECT, teams.to_vec(), None);
            store.seed_project_managing_sign_in_with_sso(PROJECT);
            let mailer = Arc::new(InMemoryAccountMailer::new());
            let fetcher = SsrfGuardedOidcHttpFetcher::from_env(&ou_config::EnvSource::new());
            let state = IdentityAppState::new(
                AuthConfig::new("oneuptime.example.com", HttpProtocol::Https, "secret"),
                store.clone(),
                Arc::new(InMemoryChallengeStore::new()),
                Arc::new(fetcher),
            )?
            .with_mailer(mailer.clone());
            let ada = create_sso_or_provider_user(&state, "ada@example.com", None, None).await?;
            let waiting = UserRecord {
                password_hash: "chosen by somebody".to_string(),
                is_password_generated: false,
                is_email_verified: false,
                ..ada
            };
            let mut ada = store.upsert_user(waiting).await?;
            let told = || {
                let sent = mailer.sent().into_iter();
                sent.filter(|mail| matches!(mail.kind, AccountMailKind::SignUpPasswordRemoved))
                    .count()
            };

            let under_way = confirm_proved_address(&state, &mut ada).await?;
            tokio::task::yield_now().await;
            assert_eq!(told(), 0);
            if joins {
                let joined = store.add_user_to_project_teams(PROJECT, &ada.id, &teams);
                assert!(matches!(joined.await?, SsoTeamMembershipOutcome::Added));
            }
            drop(under_way);
            state.after_answer.wait().await;
            assert_eq!(told(), usize::from(!joins), "joins: {joins}");
        }
        Ok(())
    }
}
