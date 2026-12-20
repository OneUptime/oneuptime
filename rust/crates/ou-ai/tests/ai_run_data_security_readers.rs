//! Who reads OneUptime AI's Data Security fix tasks (Node's `AIRunOutputReadFilter`,
//! `getDataSecurityKeyConditions`, #10456, #14836), over a real PostgreSQL and through
//! `PgService`'s read of `AIRun` with the AI models' hooks, as the API reads it: a reader who may
//! read every Data Security issue reads every fix task; one who may read none reads none; and
//! one whose Data Security permission is held to labels reads a task whose every issue they may
//! read - the issue it is for, the issues in its context, and those that name it as their fix -
//! and no other.

use std::collections::BTreeSet;
use std::sync::Arc;

use ou_ai::hooks::register_model_hooks;
use ou_db_pg::server_products::ServerProductsSource;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission,
};
use serde_json::{Map, Value};
use sqlx::PgPool;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "7a120000-0000-4000-8000-000000000001";
const READER: &str = "7a120000-0000-4000-8000-0000000000a1";
const LABEL: &str = "7a120000-0000-4000-8000-0000000000b1";
const LABELLED_STORE: &str = "7a120000-0000-4000-8000-0000000000c1";
const OTHER_STORE: &str = "7a120000-0000-4000-8000-0000000000c2";
const READABLE_ISSUE: &str = "7a120000-0000-4000-8000-0000000000d1";
const UNREADABLE_ISSUE: &str = "7a120000-0000-4000-8000-0000000000d2";
/// A fix task for the issue of the labelled store.
const TASK_OF_READABLE: &str = "7a120000-0000-4000-8000-0000000000e1";
/// A fix task for the issue of the other store.
const TASK_OF_UNREADABLE: &str = "7a120000-0000-4000-8000-0000000000e2";
/// An infrastructure fix of both stores, by the issues in its context.
const TASK_OF_BOTH: &str = "7a120000-0000-4000-8000-0000000000e3";
/// A telemetry leak fix that the other store's issue names as its fix.
const TASK_NAMED_BY_UNREADABLE: &str = "7a120000-0000-4000-8000-0000000000e4";
/// A code fix about no Data Security issue.
const PLAIN_FIX: &str = "7a120000-0000-4000-8000-0000000000e5";

async fn run(pool: &PgPool, sql: String) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(pool)
        .await?;
    Ok(())
}

/// A project with a label, a data store carrying it and one that does not, an issue of each, and
/// the fix tasks above.
async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    run(
        pool,
        format!(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version")
               VALUES ('{READER}', 'Rae', 'rae@example.com', 'rae-ds-reader', 1);
               INSERT INTO "Project" ("_id", "name", "slug", "version")
               VALUES ('{PROJECT}', 'Shop', 'shop-ds-reader', 1);
               INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version")
               VALUES ('{LABEL}', '{PROJECT}', 'Payments', 'payments', '#000000', 1);
               INSERT INTO "DataStore" ("_id", "projectId", "name", "storeKey", "kind", "version")
               VALUES ('{LABELLED_STORE}', '{PROJECT}', 'payments-db', 'payments-db', 'Postgres', 1),
                      ('{OTHER_STORE}', '{PROJECT}', 'analytics-db', 'analytics-db', 'Postgres', 1);
               INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId")
               VALUES ('{LABELLED_STORE}', '{LABEL}');
               INSERT INTO "AIRun" ("_id", "projectId", "runType", "codeFixTaskType",
                   "triggeredByDataSecurityIssueId", "taskContext", "version")
               VALUES ('{TASK_OF_READABLE}', '{PROJECT}', 'CodeFix', 'FixInfrastructureCode',
                       '{READABLE_ISSUE}', NULL, 1),
                      ('{TASK_OF_UNREADABLE}', '{PROJECT}', 'CodeFix', 'FixInfrastructureCode',
                       '{UNREADABLE_ISSUE}', NULL, 1),
                      ('{TASK_OF_BOTH}', '{PROJECT}', 'CodeFix', 'FixInfrastructureCode', NULL,
                       '{{"infrastructureFix": {{"stores": [{{"issueId": "{READABLE_ISSUE}"}},
                         {{"issueId": "{UNREADABLE_ISSUE}"}}]}}}}', 1),
                      ('{TASK_NAMED_BY_UNREADABLE}', '{PROJECT}', 'CodeFix',
                       'FixSensitiveDataInTelemetry', NULL, NULL, 1),
                      ('{PLAIN_FIX}', '{PROJECT}', 'CodeFix', 'FixException', NULL, NULL, 1);
               INSERT INTO "DataSecurityIssue" ("_id", "projectId", "dataStoreId", "issueKey",
                   "checkId", "title", "severity", "codeFixTaskId", "version")
               VALUES ('{READABLE_ISSUE}', '{PROJECT}', '{LABELLED_STORE}', 'payments-public',
                       'PublicAccess', 'Payments DB is public', 'High', '{TASK_OF_READABLE}', 1),
                      ('{UNREADABLE_ISSUE}', '{PROJECT}', '{OTHER_STORE}', 'analytics-leak',
                       'SensitiveDataInTelemetry', 'Card numbers in logs', 'High',
                       '{TASK_NAMED_BY_UNREADABLE}', 1);"#
        ),
    )
    .await
}

/// A member of the project holding `permissions`.
fn reader(permissions: Vec<UserPermission>) -> InteractionProps {
    let mut props = InteractionProps {
        user_id: Some(READER.to_string()),
        tenant_id: Some(PROJECT.to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions,
        },
    );
    props
}

/// `permission`, held to the label.
fn on_the_label(permission: &str) -> UserPermission {
    let mut row = UserPermission::allow(permission);
    row.label_ids = vec![LABEL.to_string()];
    row
}

/// The fix tasks `props` reads, as the API lists the project's AI runs.
async fn read_tasks(
    service: &PgService,
    props: &InteractionProps,
) -> Result<BTreeSet<String>, Box<dyn std::error::Error>> {
    let table = find_table("AIRun").ok_or("no AIRun table")?;
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let found = service
        .find_by(table, Map::new(), Some(&select), None, 0, 100, props, false)
        .await?;
    Ok(found
        .rows
        .iter()
        .filter_map(|row| row.get("_id").and_then(Value::as_str))
        .map(str::to_string)
        .collect())
}

fn tasks(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(ToString::to_string).collect()
}

#[tokio::test]
async fn a_reader_held_to_labels_reads_the_fix_tasks_of_the_issues_they_may_read() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, &ServerProductsSource::default())?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let member = UserPermission::allow("ProjectMember");

    // Every Data Security issue: every fix task.
    let every = reader(vec![
        member.clone(),
        UserPermission::allow("SecurityViewer"),
    ]);
    assert_eq!(
        read_tasks(&service, &every).await?,
        tasks(&[
            TASK_OF_READABLE,
            TASK_OF_UNREADABLE,
            TASK_OF_BOTH,
            TASK_NAMED_BY_UNREADABLE,
            PLAIN_FIX
        ])
    );

    // The issues of the labelled store: the task for its issue, and none of the tasks an issue of
    // the other store is for, in its context or as the issue it fixes.
    let labelled = reader(vec![member.clone(), on_the_label("SecurityViewer")]);
    assert_eq!(
        read_tasks(&service, &labelled).await?,
        tasks(&[TASK_OF_READABLE, PLAIN_FIX])
    );

    // Every issue but those of a blocked label's store: none of the tasks of the labelled store's
    // issue, nor the one that names it beside another; and a fix recipe only as the fix an issue
    // they read names (Node's fourth clause): the other store's issue names the telemetry leak
    // fix as its fix, not the infrastructure fix it triggered.
    let mut blocked_on_the_label = UserPermission::allow("SecurityViewer");
    blocked_on_the_label.is_block_permission = true;
    blocked_on_the_label.label_ids = vec![LABEL.to_string()];
    let blocked = reader(vec![
        member.clone(),
        UserPermission::allow("SecurityViewer"),
        blocked_on_the_label,
    ]);
    assert_eq!(
        read_tasks(&service, &blocked).await?,
        tasks(&[TASK_NAMED_BY_UNREADABLE, PLAIN_FIX])
    );

    // No Data Security issue: no Data Security fix task.
    let none = reader(vec![member]);
    assert_eq!(read_tasks(&service, &none).await?, tasks(&[PLAIN_FIX]));
    Ok(())
}
