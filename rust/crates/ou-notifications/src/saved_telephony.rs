//! The server's SMS and call settings as the Admin Dashboard leaves them in the database: for the
//! tests of what the server's own messages go out through.

use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

/// Saves `settings`, by their columns in `GlobalConfig`, in place of all that were saved before.
pub async fn save_server_telephony(pool: &PgPool, settings: &Value) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version",
               "createdByActorType") VALUES ($1, 1, 'System')
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET (
               "twilioUsedFor", "callAndSmsProvider",
               "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber",
               "twilioSecondaryPhoneNumbers", "twilioSmsPhoneNumbers", "twilioCallVoice",
               "letProjectsChooseCallVoice", "callAndSmsGatewayUrl", "callAndSmsGatewaySecret",
               "smsProvider", "smsProviderConfig", "smsProviderSecrets",
               "callProvider", "callProviderConfig", "callProviderSecrets"
           ) = (
               SELECT COALESCE(s."twilioUsedFor", 'Calls and SMS'),
                      COALESCE(s."callAndSmsProvider", 'Twilio'),
                      s."twilioAccountSID", s."twilioAuthToken", s."twilioPrimaryPhoneNumber",
                      s."twilioSecondaryPhoneNumbers", s."twilioSmsPhoneNumbers", s."twilioCallVoice",
                      s."letProjectsChooseCallVoice", s."callAndSmsGatewayUrl", s."callAndSmsGatewaySecret",
                      s."smsProvider", s."smsProviderConfig", s."smsProviderSecrets",
                      s."callProvider", s."callProviderConfig", s."callProviderSecrets"
               FROM jsonb_populate_record(NULL::"GlobalConfig", $2) s
           )
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .bind(settings)
    .execute(pool)
    .await?;
    Ok(())
}
