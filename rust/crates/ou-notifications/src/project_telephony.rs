//! The accounts a project saved to text and call through (`ProjectCallSMSConfig`), with any
//! provider. What sends reads them here, and so does all that says what goes out through one,
//! and who pays for it.

use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{AssertSqlSafe, PgPool, Row};
use uuid::Uuid;

use crate::project_sending::{cannot_send, ProjectMessage};
use crate::router::alt_callbacks::provider_kind_of;
use crate::router::stores::ProjectCallSmsConfigRecord;
use crate::voice_sms::{TelephonyProviderKind, TwilioAccount};

/// The columns that say what an account is, and what goes out through it.
const COLUMNS: &str = r#""_id", "projectId", "providerType", "usedFor", "twilioAccountSID",
                  "twilioAuthToken", "twilioPrimaryPhoneNumber", "twilioSecondaryPhoneNumbers",
                  "twilioSmsPhoneNumbers", "twilioCallVoice", "providerConfig",
                  "providerSecrets""#;

/// One of these accounts, and how the messages through it went.
#[derive(Debug, Clone)]
pub struct ProjectTelephony {
    pub config: ProjectCallSmsConfigRecord,
    sending_health: Option<Value>,
}

impl ProjectTelephony {
    /// Whether texts, or calls, go out through it. One that is not used for them, or that lacks
    /// something, is passed over for the server's.
    fn sends(&self, is_call: bool) -> bool {
        matches!(self.config.sender("", is_call), Ok(Some(_)))
    }

    /// Whether the last texts, or calls, through it failed.
    pub fn is_failing(&self, is_call: bool) -> bool {
        let message = if is_call {
            ProjectMessage::Call
        } else {
            ProjectMessage::Sms
        };
        cannot_send(self.sending_health.as_ref(), message)
    }
}

/// The account `named`, or the project's default for calls, or for texts, whatever it is used
/// for: the default of that channel, else the one of both. Its credentials are read with either
/// secret.
pub async fn read_project_telephony(
    pool: &PgPool,
    project_id: Uuid,
    named: Option<Uuid>,
    is_call: bool,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> Result<Option<ProjectTelephony>, sqlx::Error> {
    let of_channel = if is_call {
        "isProjectDefaultForCalls"
    } else {
        "isProjectDefaultForSms"
    };
    let sql = format!(
        r#"SELECT {COLUMNS}, "sendingHealth"
           FROM "ProjectCallSMSConfig"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND CASE WHEN $2::uuid IS NULL
                      THEN "{of_channel}" IS TRUE OR "isProjectDefault" IS TRUE
                      ELSE "_id" = $2 END
           ORDER BY COALESCE("{of_channel}", FALSE) DESC, "createdAt" ASC
           LIMIT 1"#
    );
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(project_id)
        .bind(named)
        .fetch_optional(pool)
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(ProjectTelephony {
        config: config_of(&row, encryption_secret, previous_encryption_secret)?,
        sending_health: row.try_get("sendingHealth")?,
    }))
}

/// The account in `row`'s [`COLUMNS`], its credentials read with either secret.
fn config_of(
    row: &PgRow,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> Result<ProjectCallSmsConfigRecord, sqlx::Error> {
    let id: Uuid = row.try_get("_id")?;
    let project_id: Uuid = row.try_get("projectId")?;
    let text = |column: &str| row.try_get::<Option<String>, _>(column);
    let secret = |column: &str| {
        let stored = text(column)?;
        let read = stored.and_then(|stored| {
            ou_crypto::read_stored_value(
                stored.trim(),
                encryption_secret,
                previous_encryption_secret,
            )
        });
        Ok::<_, sqlx::Error>(read.filter(|read| !read.trim().is_empty()))
    };
    // No secret: it is what somebody typed, whatever it looks like.
    let account_sid = text("twilioAccountSID")?.map(|sid| sid.trim().to_owned());
    Ok(ProjectCallSmsConfigRecord {
        id: id.to_string(),
        project_id: project_id.to_string(),
        provider_type: text("providerType")?,
        used_for: text("usedFor")?,
        twilio_account_sid: account_sid.filter(|sid| !sid.is_empty()),
        twilio_auth_token: secret("twilioAuthToken")?,
        twilio_primary_phone_number: text("twilioPrimaryPhoneNumber")?,
        twilio_secondary_phone_numbers: text("twilioSecondaryPhoneNumbers")?,
        twilio_sms_phone_numbers: text("twilioSmsPhoneNumbers")?,
        twilio_call_voice: text("twilioCallVoice")?,
        provider_config: row.try_get("providerConfig")?,
        provider_secrets: secret("providerSecrets")?,
    })
}

/// The project's Twilio accounts, whether anything goes out through them now or not: Twilio still
/// reports on what went out before. One that lacks what it needs to send is none.
pub async fn project_twilio_accounts(
    pool: &PgPool,
    project_id: Uuid,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> Result<Vec<TwilioAccount>, sqlx::Error> {
    let sql = format!(
        r#"SELECT {COLUMNS} FROM "ProjectCallSMSConfig"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id""#
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(project_id)
        .fetch_all(pool)
        .await?;
    let mut accounts = Vec::new();
    for row in &rows {
        let config = config_of(row, encryption_secret, previous_encryption_secret)?;
        if provider_kind_of(&config) == TelephonyProviderKind::Twilio {
            accounts.extend(config.twilio_account().ok());
        }
    }
    Ok(accounts)
}

/// The account of its own that the project's texts, or its calls, go out through, and that it
/// pays itself. None when they go out through the server's.
pub async fn own_telephony(
    pool: &PgPool,
    project_id: Uuid,
    is_call: bool,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> Result<Option<ProjectTelephony>, sqlx::Error> {
    let default = read_project_telephony(
        pool,
        project_id,
        None,
        is_call,
        encryption_secret,
        previous_encryption_secret,
    )
    .await?;
    Ok(default.filter(|account| account.sends(is_call)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The account is no secret, and its provider is asked for it in the open: what somebody typed
    /// is it, and never what that is the ciphertext of.
    #[tokio::test]
    async fn an_account_that_looks_encrypted_is_the_one_that_was_typed(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let secret = "project-telephony-test-secret";
        let typed = ou_crypto::encrypt("the password of another", secret);
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Ours', $2)"#,
        )
        .bind(project)
        .bind(format!("ours-{project}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ProjectCallSMSConfig" ("version", "projectId", "name", "slug",
                   "providerType", "twilioAccountSID", "twilioAuthToken",
                   "twilioPrimaryPhoneNumber", "isProjectDefault")
               VALUES (1, $1, 'Ours', $2, 'Twilio', $3, $4, '+14155550100', TRUE)"#,
        )
        .bind(project)
        .bind(format!("ours-{project}"))
        .bind(&typed)
        .bind(ou_crypto::encrypt("its token", secret))
        .execute(&pool)
        .await?;

        let read = read_project_telephony(&pool, project, None, false, secret, None).await?;
        let config = read.ok_or("no account")?.config;
        assert_eq!(config.twilio_account_sid, Some(typed));
        assert_eq!(config.twilio_auth_token.as_deref(), Some("its token"));
        Ok(())
    }
}
