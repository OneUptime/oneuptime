//! An email with a password link is under way for as long as its server takes to answer. What
//! happens to the account meanwhile stays when the email fails, and only its link goes.

use crate::support::*;
use axum::http::StatusCode;
use ou_auth::account_mail::{
    AccountMail, AccountMailError, AccountMailer, AccountSecurityMail, ExtendedAccountMail,
};
use ou_auth::request_origin::RequestOriginEmailVars;
use ou_domain_core::{
    AccountChange, CoreDomainConfig, CoreStore, DomainError, UserRecord, UserTotpAuthenticator,
};
use std::sync::Arc;

const DAY_MS: i64 = 24 * 60 * 60 * 1_000;

/// What happens to Milo's account while the email to him is under way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Meanwhile {
    /// He adds an authenticator app, and another admin takes his server admin's rights away.
    AnAppAndFewerRights,
    /// The same, and he chooses a new password.
    ANewPasswordToo,
    /// Another admin makes him a link.
    ANewerLink,
}

/// An email server that refuses in the end.
struct RefusesLate {
    store: Arc<dyn CoreStore>,
    meanwhile: Meanwhile,
}

impl std::fmt::Debug for RefusesLate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RefusesLate").finish_non_exhaustive()
    }
}

fn his_phone() -> UserTotpAuthenticator {
    UserTotpAuthenticator {
        id: "0f000000-0000-4000-8000-0000000000c1".to_string(),
        name: "Phone".to_string(),
        secret: "JBSWY3DPEHPK3PXP".to_string(),
        is_verified: true,
    }
}

impl RefusesLate {
    async fn change_his_account(&self) -> Result<(), DomainError> {
        if self.meanwhile == Meanwhile::ANewerLink {
            let newer = AccountChange::PasswordLink {
                token_hash: "a-newer-link",
                expires_at_ms: START_MS as i64 + 7 * DAY_MS,
            };
            self.store.change_account(MEMBER, newer).await?;
            return Ok(());
        }
        if self.meanwhile == Meanwhile::ANewPasswordToo {
            let chosen = AccountChange::Password {
                hash: "his-new-hash",
                salt: "his-new-salt",
                reason: "Password changed",
            };
            self.store.change_account(MEMBER, chosen).await?;
        }
        let milo = self.store.get_user(MEMBER).await?;
        let mut milo = milo.ok_or_else(|| DomainError::NotFound("no Milo".to_string()))?;
        milo.totp_authenticators.push(his_phone());
        milo.is_master_admin = false;
        self.store.upsert_user(milo).await
    }
}

#[async_trait::async_trait]
impl AccountMailer for RefusesLate {
    async fn send(&self, _mail: AccountMail) {}

    async fn send_asked_from(&self, _mail: AccountMail, _origin: RequestOriginEmailVars) {}

    async fn send_security(&self, _mail: AccountSecurityMail) {}

    async fn send_extended(&self, _mail: ExtendedAccountMail) {}

    async fn is_email_configured(&self) -> Option<bool> {
        Some(true)
    }

    async fn try_send(&self, _mail: AccountMail) -> Result<(), AccountMailError> {
        let answer = match self.change_his_account().await {
            Ok(()) => "The mailbox is unavailable.".to_string(),
            Err(error) => format!("his account did not change: {error}"),
        };
        Err(AccountMailError::DeliveryFailed(answer))
    }
}

/// Milo, a server admin with a password and no link, is sent one, and the email fails: his
/// account then.
async fn after_an_email_that_failed(meanwhile: Meanwhile) -> Res<UserRecord> {
    let fx = Fixture::build(CoreDomainConfig::default(), |state| {
        state.account_mailer = Arc::new(RefusesLate {
            store: Arc::clone(&state.store),
            meanwhile,
        });
    })?;
    let mut milo = UserRecord::new(MEMBER, "member@acme.test", "Milo Member");
    milo.is_master_admin = true;
    milo.password_hash = Some("his-old-hash".to_string());
    milo.password_salt = Some("his-old-salt".to_string());
    fx.store.insert_user(milo);
    fx.post(&format!("/api/user/{MEMBER}/send-password-reset-link"))
        .by_master()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "The password reset email was not sent. The mailbox is unavailable.",
        );
    let milo = fx.store.get_user(MEMBER).await?;
    milo.ok_or_else(|| "no Milo".into())
}

#[tokio::test]
async fn an_email_that_fails_late_takes_back_its_link_and_nothing_else() -> TestResult {
    for (meanwhile, password) in [
        (Meanwhile::AnAppAndFewerRights, "his-old-hash"),
        (Meanwhile::ANewPasswordToo, "his-new-hash"),
    ] {
        let milo = after_an_email_that_failed(meanwhile).await?;
        assert_eq!(milo.password_hash.as_deref(), Some(password));
        assert_eq!(milo.totp_authenticators, [his_phone()], "{meanwhile:?}");
        assert!(!milo.is_master_admin, "{meanwhile:?}");
        let link = (
            milo.reset_password_token_hash,
            milo.reset_password_expires_at_ms,
        );
        assert_eq!(link, (None, None), "{meanwhile:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_newer_password_link_outlives_the_email_that_failed() -> TestResult {
    let milo = after_an_email_that_failed(Meanwhile::ANewerLink).await?;
    let link = milo.reset_password_token_hash.as_deref();
    assert_eq!(link, Some("a-newer-link"));
    let ends = milo.reset_password_expires_at_ms;
    assert_eq!(ends, Some(START_MS as i64 + 7 * DAY_MS));
    Ok(())
}
