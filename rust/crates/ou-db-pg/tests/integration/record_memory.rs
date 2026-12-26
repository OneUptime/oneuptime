//! What the records of one list take in memory at most (#18000), over a real PostgreSQL holding the
//! Node release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`): a list that takes more is refused in words that say what to do,
//! a related record counts for each record it is copied into, and the next list is answered.

use ou_db_pg::{
    DbError, InteractionProps, PgRow, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const MEMBER: &str = "22222222-2222-4222-8222-222222222222";
const WORKFLOW: &str = "33333333-3333-4333-8333-333333333333";
const STATUS_PAGE: &str = "44444444-4444-4444-8444-444444444444";
const PICTURE: &str = "55555555-5555-4555-8555-555555555555";

/// What one of the records of these tests holds: 40 of them are more than a list may, 10 are not.
const EIGHT_MEGABYTES: usize = 8 * 1024 * 1024;

async fn run(pool: &PgPool, statements: &[String]) -> Result<(), sqlx::Error> {
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// A project with the records of `statements`, and the service that reads them.
async fn project_with(pool: &PgPool, statements: &[String]) -> Result<PgService, sqlx::Error> {
    run(pool, &[
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{MEMBER}', 1, 'member@example.com', 'member')"),
    ])
    .await?;
    run(pool, statements).await?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ))
}

/// Up to `limit` records of `table`, as somebody of the project reads them.
async fn list(
    service: &PgService,
    table: &str,
    select: &Value,
    limit: u32,
) -> Result<Vec<PgRow>, DbError> {
    let mut props = InteractionProps::for_user(MEMBER, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    let table = find_pg_table(table).ok_or_else(|| DbError::NotFound(table.to_string()))?;
    let found = service.find_by(
        table,
        PgRow::new(),
        select.as_object(),
        None,
        0,
        limit,
        &props,
        false,
    );
    Ok(found.await?.rows)
}

fn assert_says_to_ask_for_fewer(listed: Result<Vec<PgRow>, DbError>) {
    let refused = listed.map(|records| records.len());
    assert!(
        matches!(&refused, Err(DbError::BadData(words)) if words == "One list may hold 256 MB, and this one holds more. Ask for fewer records at a time, or for fewer of their fields."),
        "{refused:?}"
    );
}

#[tokio::test]
async fn a_list_of_more_than_its_memory_is_refused_in_plain_words() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = project_with(&pool, &[
        format!("INSERT INTO \"Workflow\" (_id, version, \"projectId\", name, slug) VALUES ('{WORKFLOW}', 1, '{PROJECT}', 'Deploy', 'deploy')"),
        format!("INSERT INTO \"WorkflowLog\" (version, \"projectId\", \"workflowId\", logs, \"workflowStatus\") SELECT 1, '{PROJECT}', '{WORKFLOW}', repeat('x', {EIGHT_MEGABYTES}), 'Success' FROM generate_series(1, 40)"),
    ])
    .await?;
    let select = json!({ "logs": true });
    assert_says_to_ask_for_fewer(list(&service, "WorkflowLog", &select, 100).await);

    // PostgreSQL does not go on with the rest of the list.
    let stopped = async {
        let at_work = "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND pid <> pg_backend_pid() AND state = 'active' AND query LIKE '%WorkflowLog%'";
        while sqlx::query_scalar::<_, i64>(at_work)
            .fetch_one(&pool)
            .await?
            > 0
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok::<(), sqlx::Error>(())
    };
    tokio::time::timeout(Duration::from_secs(5), stopped).await??;

    let runs = list(&service, "WorkflowLog", &select, 10).await?;
    assert_eq!(runs.len(), 10);
    for run in &runs {
        assert_eq!(run["logs"].as_str().map(str::len), Some(EIGHT_MEGABYTES));
    }
    Ok(())
}

#[tokio::test]
async fn a_related_record_counts_for_every_record_that_names_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    // The server holds a file's bytes as text, with four letters for three bytes.
    let picture_bytes = EIGHT_MEGABYTES / 4 * 3;
    let service = project_with(&pool, &[
        format!("INSERT INTO \"StatusPage\" (_id, version, \"projectId\", name, slug, \"subscriberEmailNotificationFooterText\") VALUES ('{STATUS_PAGE}', 1, '{PROJECT}', 'Acme', 'acme', repeat('x', {EIGHT_MEGABYTES}))"),
        format!("INSERT INTO \"EmailLog\" (version, \"projectId\", \"statusPageId\", subject, status) SELECT 1, '{PROJECT}', '{STATUS_PAGE}', 'Maintenance', 'Success' FROM generate_series(1, 40)"),
        format!("INSERT INTO \"File\" (_id, version, name, \"fileType\", slug, \"projectId\", file) VALUES ('{PICTURE}', 1, 'map.png', 'image/png', 'map', '{PROJECT}', decode(repeat('ab', {picture_bytes}), 'hex'))"),
        format!("WITH told AS (INSERT INTO \"StatusPageAnnouncement\" (version, \"projectId\", title, \"showAnnouncementAt\", description) SELECT 1, '{PROJECT}', 'Maintenance ' || n, now(), '' FROM generate_series(1, 40) AS n RETURNING _id) INSERT INTO \"StatusPageAnnouncementFile\" (\"statusPageAnnouncementId\", \"fileId\") SELECT _id, '{PICTURE}' FROM told"),
    ])
    .await?;

    // The footer of the one page all these emails are of.
    let footer = json!({ "statusPage": { "subscriberEmailNotificationFooterText": true } });
    assert_says_to_ask_for_fewer(list(&service, "EmailLog", &footer, 100).await);
    let emails = list(&service, "EmailLog", &footer, 10).await?;
    assert_eq!(emails.len(), 10);
    for email in &emails {
        let footer = email["statusPage"]["subscriberEmailNotificationFooterText"].as_str();
        assert_eq!(footer.map(str::len), Some(EIGHT_MEGABYTES));
    }
    drop(emails);

    // The one picture all these announcements show.
    let pictures = json!({ "attachments": { "file": true } });
    let announcements = "StatusPageAnnouncement";
    assert_says_to_ask_for_fewer(list(&service, announcements, &pictures, 100).await);
    let told = list(&service, announcements, &pictures, 10).await?;
    assert_eq!(told.len(), 10);
    for announcement in &told {
        let bytes = ou_wire::bytes_of_buffer(&announcement["attachments"][0]["file"]);
        assert_eq!(bytes.map(|bytes| bytes.len()), Some(picture_bytes));
    }
    Ok(())
}
