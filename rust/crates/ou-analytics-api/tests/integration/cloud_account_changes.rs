//! Who reads the changes made in a cloud account that a label sets apart (#18873), over a real
//! PostgreSQL and ClickHouse: whoever may read what carries the label, also once the account is
//! deleted. A change made to a resource that OneUptime lists is read by who reads the resource.

use crate::common::{ndjson, send_json, TEST_TENANT_ID};
use async_trait::async_trait;
use axum::http::request::Parts;
use axum::http::{Method, StatusCode};
use chrono::{Duration, Utc};
use ou_analytics_api::caller::CallerResolver;
use ou_analytics_api::read_scope::{PgResourceScopeStore, ReadScopes};
use ou_analytics_api::scope::{CallerContext, OperationKind};
use ou_analytics_api::{analytics_router, AnalyticsApiError, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, ClickHouseClient};
use ou_db_pg::read_audience_reader::for_subject;
use ou_db_pg::{
    find_table, InteractionProps, PgService, PgServiceConfig, ReadAudienceOptions,
    ReadAudienceSubject, SqlxPgExecutor, UserPermission,
};
use ou_schema_ir::ChTableDescriptor;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PEOPLE: &str = "22222222-2222-2222-2222-222222222222";
const LABEL: &str = "c1000000-0000-4000-8000-000000000001";
const SHOP: &str = "c1000000-0000-4000-8000-000000000002";
const PAYROLL: &str = "c1000000-0000-4000-8000-000000000003";
const LISTED: &str = "c1000000-0000-4000-8000-000000000004";
const NARROWED: &str = "c1000000-0000-4000-8000-000000000005";

/// Somebody who reads the changes, held to what the server lets them read.
struct Reader {
    caller: CallerContext,
    scopes: ReadScopes,
}

#[async_trait]
impl CallerResolver for Reader {
    async fn resolve_caller(
        &self,
        _request: &Parts,
        _body: Option<&Value>,
    ) -> Result<CallerContext, AnalyticsApiError> {
        Ok(self.caller.clone())
    }

    async fn scope_to_table(
        &self,
        caller: CallerContext,
        table: &ChTableDescriptor,
        op: OperationKind,
    ) -> Result<CallerContext, AnalyticsApiError> {
        self.scopes.scope_to_table(caller, table, op).await
    }
}

/// Two cloud accounts, one of which carries a label that somebody's reads are limited to.
async fn seed(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ('{TEST_TENANT_ID}', 1, 'Shop', 'shop');
           INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{PEOPLE}', 1, '{TEST_TENANT_ID}', 'Contractors', 'contractors');
           INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ('{LABEL}', 1, '{TEST_TENANT_ID}', 'Payroll', 'payroll', '#0000ff');
           INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider", "accountId")
           VALUES ('{SHOP}', 1, '{TEST_TENANT_ID}', 'Shop', 'AWS', '111122223333'),
                  ('{PAYROLL}', 1, '{TEST_TENANT_ID}', 'Payroll', 'AWS', '444455556666');
           INSERT INTO "CloudAccountLabel" ("cloudAccountId", "labelId")
           VALUES ('{PAYROLL}', '{LABEL}');
           INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "scope", "isBlockPermission")
           VALUES ('{NARROWED}', 1, '{TEST_TENANT_ID}', '{PEOPLE}', 'Viewer', 'All', false);
           INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId")
           VALUES ('{NARROWED}', '{LABEL}');"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

/// A change in each account, one more in the second to a resource that OneUptime lists, and one
/// outside the cloud.
async fn send(clickhouse: &ClickHouseClient) -> TestResult {
    let at = |minutes: i64| format_clickhouse_datetime(Utc::now() + Duration::minutes(minutes));
    let change = |title: &str, attributes: Value| {
        let keys: Vec<String> = attributes
            .as_object()
            .map(|attributes| attributes.keys().cloned().collect())
            .unwrap_or_default();
        json!({
            "_id": Uuid::new_v4(), "projectId": TEST_TENANT_ID, "createdAt": at(0),
            "retentionDate": at(60 * 24 * 30), "time": at(-5), "eventType": "Config Change",
            "title": title, "attributes": attributes, "attributeKeys": keys,
        })
    };
    let rows = [
        change("in shop", json!({ "oneuptime.cloud_account.id": SHOP })),
        change(
            "in payroll",
            json!({ "oneuptime.cloud_account.id": PAYROLL }),
        ),
        change(
            "to a listed resource",
            json!({ "oneuptime.cloud_account.id": PAYROLL, "oneuptime.resource.id": LISTED }),
        ),
        change(
            "outside the cloud",
            json!({ "oneuptime.change.source": "api" }),
        ),
    ];
    clickhouse
        .insert_json_each_row_bytes("ChangeEventV1", ndjson(&rows).as_bytes())
        .await?;
    Ok(())
}

/// The titles of the changes that `caller` reads.
async fn read_by(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    caller: CallerContext,
) -> TestResult<Vec<String>> {
    let reader = Reader {
        caller,
        scopes: ReadScopes::new(Arc::new(PgResourceScopeStore::new(pool.clone()))),
    };
    let router = analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse.clone(),
        Arc::new(reader),
    )));
    let asked = json!({ "query": {}, "select": { "title": true } });
    let path = "/change-events/get-list";
    let (status, body) = send_json(&router, Method::POST, path, &[], Some(asked)).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body: Value = serde_json::from_str(&body)?;
    let rows = body["data"].as_array().ok_or("no list")?;
    let mut titles: Vec<String> = rows
        .iter()
        .filter_map(|row| row["title"].as_str().map(str::to_string))
        .collect();
    titles.sort();
    Ok(titles)
}

/// Somebody of the project who holds `permissions`, reading it alone or `across` their projects.
fn somebody(permissions: Vec<UserPermission>, across: bool) -> CallerContext {
    CallerContext {
        tenant_id: (!across).then(|| TEST_TENANT_ID.to_string()),
        user_id: Some(PEOPLE.to_string()),
        is_multi_tenant_query: across,
        allowed_project_ids: vec![TEST_TENANT_ID.to_string()],
        permission_rows: BTreeMap::from([(TEST_TENANT_ID.to_string(), permissions)]),
        ..CallerContext::default()
    }
}

#[tokio::test]
async fn changes_in_an_account_set_apart_are_read_by_who_reads_the_account() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    seed(&pool).await?;
    send(&clickhouse).await?;
    let everything = [
        "in payroll",
        "in shop",
        "outside the cloud",
        "to a listed resource",
    ];
    let db = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let accounts = find_table("CloudAccount").ok_or("no table")?;
    for when in ["before", "deleted"] {
        if when == "deleted" {
            for account in [SHOP, PAYROLL] {
                let account = Uuid::parse_str(account)?;
                db.delete_one_by_id(accounts, account, false, &InteractionProps::root())
                    .await?;
            }
        }
        for across in [false, true] {
            let blocked = vec![
                UserPermission::allow("Viewer"),
                UserPermission::block("Viewer").with_labels([LABEL.to_string()]),
            ];
            let read = read_by(&pool, &clickhouse, somebody(blocked, across)).await?;
            assert_eq!(read, everything[1..], "{when}, {across}");
            let whole = vec![UserPermission::allow("Viewer")];
            let read = read_by(&pool, &clickhouse, somebody(whole, across)).await?;
            assert_eq!(read, everything, "{when}, {across}");
        }

        // What a run of OneUptime AI finds is read by everybody who sees what it is about.
        let subject = ReadAudienceSubject {
            project_id: Uuid::parse_str(TEST_TENANT_ID)?,
            ..ReadAudienceSubject::default()
        };
        let audience = for_subject(&pool, &subject, ReadAudienceOptions::default()).await?;
        let run = CallerContext {
            interaction_props: Some(audience.read_props()),
            ..CallerContext::root(TEST_TENANT_ID)
        };
        let read = read_by(&pool, &clickhouse, run).await?;
        assert_eq!(read, everything[1..], "{when}");
    }
    Ok(())
}
