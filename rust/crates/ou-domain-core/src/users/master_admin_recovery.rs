//! The way back in for a master admin who lost what they sign in with and has no other to ask
//! (#13401), as `oneuptime recover-admin` runs it. No route leads here, and nobody is asked who
//! they are: whoever runs the command has the server's settings and its database already.

use sqlx::PgPool;

use super::{
    change_account, clear_two_factor_wrong_codes, mint_password_link, sign_in_clearing,
    AccountChange, CoreDomainState, DomainError, PasswordLink,
};

/// The most master admins the refusal of an email names.
const NAMED_LIMIT: i64 = 50;

/// Lets the master admin with this `email` back in: their second steps go, their sessions end,
/// and a link is made that they choose a password with. What the command prints. Whether a
/// second step is asked of them stays as it is, so they set up a new one as they sign in.
///
/// # Errors
///
/// No master admin has this email, or the database failed.
pub async fn recover_master_admin(
    state: &CoreDomainState,
    email: &str,
) -> Result<String, DomainError> {
    let found = state.store.find_user_by_email(email).await?;
    let Some(user) = found.filter(|user| user.is_master_admin) else {
        return Err(DomainError::NotFound(format!(
            "No master admin of this server has the email \"{}\". {}",
            email.trim(),
            master_admins(state.store.pg_pool()).await?
        )));
    };
    let link = mint_password_link(state, PasswordLink::ResetPassword);
    for change in [AccountChange::SecondStepsRemoved, link.as_kept()] {
        change_account(state, &user.id, change).await?;
    }
    state
        .store
        .revoke_all_user_sessions(&user.id, "Let back in from the server")
        .await?;
    clear_two_factor_wrong_codes(state, &user.id).await;
    sign_in_clearing::record_let_back_in(state, &user).await;
    Ok(format!(
        "The authenticator apps, passkeys, security keys and backup codes of {} are removed, and their sessions have ended.\n\nTo choose a new password, open this link within a day. It works once, for whoever has it:\n\n{}",
        user.email, link.url
    ))
}

/// Who may be let in, in a sentence.
async fn master_admins(pool: Option<&PgPool>) -> Result<String, DomainError> {
    let mut emails: Vec<String> = Vec::new();
    if let Some(pool) = pool {
        emails = sqlx::query_scalar(
            r#"SELECT "email" FROM "User" WHERE "isMasterAdmin" AND "deletedAt" IS NULL
               ORDER BY "email" LIMIT $1"#,
        )
        .bind(NAMED_LIMIT)
        .fetch_all(pool)
        .await
        .map_err(|error| DomainError::Internal(format!("read the master admins: {error}")))?;
    }
    if emails.is_empty() {
        return Ok("It has none.".to_string());
    }
    Ok(format!("Its master admins: {}.", emails.join(", ")))
}
