//! [`TwilioAccountSource`] over the accounts that messages and calls go out through, read as they
//! are read to send: a project's (`ProjectCallSMSConfig`), and the server's own, which the
//! environment describes, or the Admin Dashboard.

use super::{failed, uuid_of};
use crate::state::DomainError;
use crate::twilio::{TwilioAccount, TwilioAccountSource};
use async_trait::async_trait;
use ou_config::EnvSource;
use ou_notifications::project_telephony::project_twilio_accounts;
use ou_notifications::telephony_config::ServerTelephonyConfig;
use ou_notifications::voice_sms;
use sqlx::PgPool;
use std::fmt;

/// The Twilio accounts a request to OneUptime's Twilio webhooks may be signed with.
#[derive(Clone)]
pub struct PgTwilioAccounts {
    pool: PgPool,
    env: EnvSource,
}

/// The secrets are not printed.
impl fmt::Debug for PgTwilioAccounts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgTwilioAccounts").finish_non_exhaustive()
    }
}

impl PgTwilioAccounts {
    /// The accounts in `pool`'s database, whose credentials `env` has the secrets of, and the one
    /// that `env` itself describes.
    pub fn new(pool: PgPool, env: EnvSource) -> Self {
        Self { pool, env }
    }
}

impl From<voice_sms::TwilioAccount> for TwilioAccount {
    fn from(account: voice_sms::TwilioAccount) -> Self {
        Self {
            account_sid: account.account_sid,
            auth_token: account.auth_token,
        }
    }
}

#[async_trait]
impl TwilioAccountSource for PgTwilioAccounts {
    async fn project_accounts(&self, project_id: &str) -> Result<Vec<TwilioAccount>, DomainError> {
        let Some(project_id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let secret = self.env.encryption_secret_or_default();
        let previous = self.env.previous_encryption_secret();
        let accounts =
            project_twilio_accounts(&self.pool, project_id, &secret, previous.as_deref())
                .await
                .map_err(failed)?;
        Ok(accounts.into_iter().map(TwilioAccount::from).collect())
    }

    async fn server_account(&self) -> Result<Option<TwilioAccount>, DomainError> {
        let settings = ServerTelephonyConfig::read(&self.pool, &self.env)
            .await
            .map_err(failed)?;
        Ok(settings.twilio.map(TwilioAccount::from))
    }
}
