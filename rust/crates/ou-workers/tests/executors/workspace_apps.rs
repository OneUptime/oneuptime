//! `MicrosoftTeams:CheckApp` and `Telegram:PollUpdates` (#14510), run as the
//! worker runs them: each asks nothing of Microsoft Entra ID or Telegram
//! while the server is not set up for it - a Teams app not wholly configured
//! is not checked and nothing is written; polling off fetches nothing. Their
//! effects against fakes of Entra and Telegram are tested in
//! `ou-notifications` (`microsoft_teams_app_check`, `telegram_polling`), on
//! the functions these jobs call.

use crate::fixtures::{deps, run_job, TestResult};
use ou_config::EnvSource;
use ou_workers::execution::JobDeadline;
use uuid::Uuid;

#[tokio::test]
async fn a_teams_app_not_wholly_set_up_is_not_checked() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version")
           VALUES ($1, NOW(), NOW(), 1)
           ON CONFLICT ("_id") DO UPDATE SET "microsoftTeamsAppHealth" = NULL"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    let (deps, _cache) = deps(&pool, Vec::new());
    // No tenant: Node's isSetUp asks for all three settings.
    let deps = deps.with_env(EnvSource::from_pairs([
        (
            "MICROSOFT_TEAMS_APP_CLIENT_ID",
            "0e5480fd-a9c5-4ad3-9c0b-9f6045318daf",
        ),
        ("MICROSOFT_TEAMS_APP_CLIENT_SECRET", "secret"),
    ]));
    let result = run_job(&deps, "MicrosoftTeams:CheckApp", JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 0);
    let health: Option<serde_json::Value> = sqlx::query_scalar(
        r#"SELECT "microsoftTeamsAppHealth" FROM "GlobalConfig" WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .fetch_one(&pool)
    .await?;
    assert_eq!(health, None, "nothing is written of an app not set up");
    Ok(())
}

#[tokio::test]
async fn polling_off_fetches_nothing() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "telegramBotToken", "telegramPollForUpdates", "createdAt", "updatedAt", "version")
           VALUES ($1, '123:abc', FALSE, NOW(), NOW(), 1)
           ON CONFLICT ("_id") DO UPDATE
           SET "telegramBotToken" = '123:abc', "telegramPollForUpdates" = FALSE"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    let (deps, _cache) = deps(&pool, Vec::new());
    let result = run_job(&deps, "Telegram:PollUpdates", JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 0);
    Ok(())
}
