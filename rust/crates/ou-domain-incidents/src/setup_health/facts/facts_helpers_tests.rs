use super::*;
use ou_db_pg::testing::fresh_pool;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Regression test for `#16608` (`R3-T7-11`):
/// Setup Health's `read_server_can_send_email` decrypts `GlobalConfig` email secrets
/// (`sendgridApiKey`, etc.) with `ENCRYPTION_SECRET_PREVIOUS` fallback during key rotation.
#[tokio::test]
async fn r3_t7_11_read_server_can_send_email_decrypts_with_previous_encryption_secret_pg(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let prev_secret = "previous-rotation-encryption-secret-32";
    let curr_secret = "current-rotation-encryption-secret-32!";
    let encrypted_key = ou_crypto::encrypt("SG.rotated-sendgrid-api-key", prev_secret);

    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (
               "_id", "version", "emailServerType", "sendgridApiKey",
               "sendgridFromEmail", "sendgridFromName", "createdAt", "updatedAt"
           ) VALUES ($1, 1, 'Sendgrid', $2, 'alerts@example.com', 'OneUptime', NOW(), NOW())
           ON CONFLICT ("_id") DO UPDATE SET
               "emailServerType" = EXCLUDED."emailServerType",
               "sendgridApiKey" = EXCLUDED."sendgridApiKey",
               "sendgridFromEmail" = EXCLUDED."sendgridFromEmail",
               "sendgridFromName" = EXCLUDED."sendgridFromName",
               "deletedAt" = NULL"#,
    )
    .bind(Uuid::nil())
    .bind(&encrypted_key)
    .execute(&pool)
    .await?;

    // Without ENCRYPTION_SECRET_PREVIOUS, decrypting under the new secret fails -> Some(false).
    let env_without_prev = EnvSource::new();
    assert_eq!(
        read_server_can_send_email(&pool, false, &env_without_prev, curr_secret).await,
        Some(false)
    );

    // With ENCRYPTION_SECRET_PREVIOUS set, key-rotation fallback decrypts sendgridApiKey -> Some(true).
    let env_with_prev = EnvSource::from_pairs([("ENCRYPTION_SECRET_PREVIOUS", prev_secret)]);
    assert_eq!(
        read_server_can_send_email(&pool, false, &env_with_prev, curr_secret).await,
        Some(true)
    );
    Ok(())
}
