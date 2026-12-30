//! Who reads the logs and traces of a service once it is deleted (#18735), over a real PostgreSQL
//! and ClickHouse: whoever did before, for as long as they are kept.

use crate::detection_rules_pg_ch::seed_project;
use async_trait::async_trait;
use axum::body::Body;
use axum::http::request::Parts;
use axum::http::{Request, StatusCode};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_analytics_api::caller::CallerResolver;
use ou_analytics_api::read_scope::{PgResourceScopeStore, ReadScopes};
use ou_analytics_api::scope::{CallerContext, OperationKind};
use ou_analytics_api::{analytics_router, AnalyticsApiError, AnalyticsApiState};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, ClickHouseClient};
use ou_db_pg::read_audience_reader::for_subject;
use ou_db_pg::{
    find_table, InteractionProps, PgService, PgServiceConfig, ReadAudienceOptions,
    ReadAudienceSubject, SqlxPgExecutor, UserPermission,
};
use ou_schema_ir::ChTableDescriptor;
use ou_workers::execution::{CronRunReport, JobDeadline};
use ou_workers::executors::retention::{purge_soft_deleted_rows, PURGE_TIME_BUDGET};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TABLES: [&str; 2] = ["LogItemV3", "SpanItemV3"];
/// One carries a label, one has an owner, and one has neither.
const SERVICES: [&str; 3] = ["labelled", "open", "owned"];

/// Somebody who reads telemetry, held to what the server lets them read.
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

/// A project with the three services, and with teams whose people read a service only as its
/// owners, or only for its label.
struct Shop {
    pool: PgPool,
    ch: ClickHouseClient,
    project: Uuid,
    label: Uuid,
    /// The services, in the order of [`SERVICES`].
    services: [Uuid; 3],
}

impl Shop {
    async fn open(pool: PgPool, ch: ClickHouseClient) -> TestResult<Self> {
        let shop = Self {
            project: seed_project(&pool).await?.project_id,
            label: Uuid::new_v4(),
            services: SERVICES.map(|_| Uuid::new_v4()),
            pool,
            ch,
        };
        let (project, label) = (shop.project, shop.label);
        let [labelled, open, owned] = shop.services;
        let [owners, others, narrowed] = [(); 3].map(|()| Uuid::new_v4());
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{owners}', 1, '{project}', 'Payroll', 'payroll'),
                      ('{others}', 1, '{project}', 'Contractors', 'contractors');
               INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
               VALUES ('{label}', 1, '{project}', 'Payroll', 'payroll', '#0000ff');
               INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{labelled}', 1, '{project}', 'labelled', 'labelled'),
                      ('{open}', 1, '{project}', 'open', 'open'),
                      ('{owned}', 1, '{project}', 'owned', 'owned');
               INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES ('{labelled}', '{label}');
               INSERT INTO "ServiceOwnerTeam" ("version", "projectId", "serviceId", "teamId")
               VALUES (1, '{project}', '{owned}', '{owners}');
               INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "scope", "isBlockPermission")
               VALUES (gen_random_uuid(), 1, '{project}', '{owners}', 'ProjectMember', 'Owned', false),
                      ('{narrowed}', 1, '{project}', '{others}', 'Viewer', 'All', false);
               INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId")
               VALUES ('{narrowed}', '{label}');"#
        )))
        .execute(&shop.pool)
        .await?;
        shop.send().await?;
        Ok(shop)
    }

    /// A log and a span of each service, which its name is written in.
    async fn send(&self) -> TestResult {
        let at = |minutes: i64| format_clickhouse_datetime(Utc::now() + Duration::minutes(minutes));
        for (service, name) in self.services.iter().zip(SERVICES) {
            let mut log = json!({
                "_id": Uuid::new_v4(), "createdAt": at(0), "retentionDate": at(60 * 24 * 30),
                "projectId": self.project, "primaryEntityId": service,
                "primaryEntityType": "Service", "traceId": name, "spanId": name,
                "attributes": {}, "attributeKeys": [], "entityKeys": [],
            });
            let mut span = log.clone();
            for (row, more) in [
                (
                    &mut log,
                    json!({
                        "time": at(-5), "timeUnixNano": 1, "body": name,
                        "severityText": "INFO", "severityNumber": 9,
                    }),
                ),
                (
                    &mut span,
                    json!({
                        "startTime": at(-5), "endTime": at(-5), "startTimeUnixNano": 1,
                        "endTimeUnixNano": 2, "durationUnixNano": 1, "parentSpanId": "",
                        "name": name, "kind": "SPAN_KIND_SERVER", "statusCode": 0,
                        "statusMessage": "", "hasException": false, "isRootSpan": true,
                    }),
                ),
            ] {
                if let (Some(row), Some(more)) = (row.as_object_mut(), more.as_object()) {
                    row.extend(more.clone());
                }
            }
            for (table, row) in TABLES.iter().zip([log, span]) {
                self.ch
                    .insert_json_each_row_bytes(table, row.to_string().as_bytes())
                    .await?;
            }
        }
        Ok(())
    }

    /// Somebody of the project who holds `permissions`.
    fn somebody(&self, permissions: Vec<UserPermission>) -> CallerContext {
        let project = self.project.to_string();
        CallerContext {
            tenant_id: Some(project.clone()),
            user_id: Some(Uuid::nil().to_string()),
            permissions: permissions
                .iter()
                .map(|held| held.permission.clone())
                .collect(),
            permission_rows: BTreeMap::from([(project, permissions)]),
            ..CallerContext::default()
        }
    }

    /// The services whose logs and spans `caller` reads. They are the same ones.
    async fn read_by(&self, caller: CallerContext) -> TestResult<Vec<String>> {
        let store = PgResourceScopeStore::new(self.pool.clone());
        let reader = Reader {
            caller,
            scopes: ReadScopes::new(Arc::new(store)),
        };
        let router = analytics_router(Arc::new(AnalyticsApiState::new(
            self.ch.clone(),
            Arc::new(reader),
        )));
        let mut read: Vec<Vec<String>> = Vec::new();
        for (path, column) in [("/logs/get-list", "body"), ("/span/get-list", "name")] {
            let asked = json!({ "query": {}, "select": { column: true } });
            let request = Request::post(path)
                .header("content-type", "application/json")
                .body(Body::from(asked.to_string()))?;
            let answer = router.clone().oneshot(request).await?;
            let status = answer.status();
            let body: Value =
                serde_json::from_slice(&answer.into_body().collect().await?.to_bytes())?;
            assert_eq!(status, StatusCode::OK, "{path}: {body}");
            let rows = body["data"].as_array().ok_or("no list")?;
            let mut services: Vec<String> = rows
                .iter()
                .filter_map(|row| row[column].as_str().map(str::to_string))
                .collect();
            services.sort();
            read.push(services);
        }
        assert_eq!(read[0], read[1]);
        read.pop().ok_or_else(|| "nothing was read".into())
    }

    /// Whom each service's telemetry is read by, whatever became of the services.
    async fn check(&self, when: &str) -> TestResult {
        let blocked = vec![
            UserPermission::allow("Viewer"),
            UserPermission::block("Viewer").with_labels([self.label.to_string()]),
        ];
        let blocked = self.read_by(self.somebody(blocked)).await?;
        assert_eq!(blocked, ["open", "owned"], "{when}");

        // What a run of OneUptime AI finds is read by everybody who sees what it is about.
        let subject = ReadAudienceSubject {
            project_id: self.project,
            ..ReadAudienceSubject::default()
        };
        let audience = for_subject(&self.pool, &subject, ReadAudienceOptions::default()).await?;
        let run = CallerContext {
            interaction_props: Some(audience.read_props()),
            ..CallerContext::root(self.project.to_string())
        };
        assert_eq!(self.read_by(run).await?, ["open"], "{when}");

        let owner = self.somebody(vec![UserPermission::allow("ProjectOwner")]);
        assert_eq!(self.read_by(owner).await?, SERVICES, "{when}");
        Ok(())
    }

    fn service(&self) -> PgService {
        PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig::default(),
        )
    }

    /// How many of the services are still in the database.
    async fn left(&self) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(r#"SELECT count(*) FROM "Service" WHERE "projectId" = $1"#)
            .bind(self.project)
            .fetch_one(&self.pool)
            .await
    }
}

#[tokio::test]
async fn a_deleted_service_s_telemetry_is_read_by_whom_it_was() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let shop = Shop::open(pool, ch).await?;
    shop.check("before").await?;
    let (db, table) = (shop.service(), find_table("Service").ok_or("no table")?);
    for service in shop.services {
        db.delete_one_by_id(table, service, false, &InteractionProps::root())
            .await?;
    }
    assert_eq!(shop.left().await?, 0);
    shop.check("deleted").await
}

/// A row that is only marked as deleted keeps its labels and owners until the daily clean-up
/// deletes it.
#[tokio::test]
async fn it_is_read_by_them_after_the_clean_up_too() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let shop = Shop::open(pool, ch).await?;
    sqlx::query(
        r#"UPDATE "Service" SET "deletedAt" = now() - interval '40 days' WHERE "projectId" = $1"#,
    )
    .bind(shop.project)
    .execute(&shop.pool)
    .await?;
    assert_eq!(shop.left().await?, 3);
    shop.check("marked").await?;

    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let cloud = ExecutorDeps::new(shop.pool.clone(), Arc::new(shop.service()), cache)
        .with_billing_enabled(true);
    let report = CronRunReport::new();
    purge_soft_deleted_rows(&cloud, &JobDeadline::none(), &report, PURGE_TIME_BUDGET).await?;
    assert!(report.into_failure().is_none());
    assert_eq!(shop.left().await?, 0);
    shop.check("cleaned up").await
}
