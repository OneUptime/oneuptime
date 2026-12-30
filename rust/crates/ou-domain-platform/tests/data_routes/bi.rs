//! A BI tool's routes: Read Now, which reads the tool's dashboards over the server's way out to
//! it and keeps them as it says, and the monitor on a Power BI tool's failed refreshes. The tool
//! is a fake one answering as each tool's API does; what is checked is what each leaves behind.

use crate::common::trial::{add_a_card, NoCardOnFile};
use crate::common::TestResult;
use crate::support::{refused, Platform};
use async_trait::async_trait;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_db_pg::trial_features::NothingHeldBack;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::data_observability::bi::power_bi_scanner::PowerBiScanTiming;
use ou_domain_platform::data_observability::bi::sync::{
    sync_all_bi_connections, sync_bi_connection_with_options, BiReads,
};
use ou_domain_platform::data_observability::bi_refresh_check::check_all_bi_refreshes;
use ou_domain_platform::data_observability::metric_rows::ClickHouseMetricRowsWriter;
use ou_domain_platform::state::PlatformConfig;
use ou_security_connectors::testing::{answer, path_of, FakeApi};
use ou_security_connectors::{ConnectorTransport, HttpRequest, HttpResponse, TransportError};
use ou_workers::execution::{DeadlineReason, JobDeadline};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;
use uuid::Uuid;

/// A Metabase that knows one database, its `public.orders`, and two dashboards: Revenue on the
/// orders, Refunds on a table no store has.
fn metabase() -> Arc<FakeApi> {
    FakeApi::new(|request: &HttpRequest, _| {
        let body = match (request.method.as_str(), path_of(request).as_str()) {
            ("GET", "/api/database") => json!([{
                "id": 1, "name": "Orders", "engine": "postgres", "details": { "dbname": "orders" },
            }]),
            ("GET", "/api/table") => {
                json!([{ "id": 10, "name": "orders", "schema": "public", "db_id": 1 }])
            }
            ("GET", "/api/collection") => json!([]),
            ("GET", "/api/dashboard/") => json!([{ "id": 42 }, { "id": 43 }]),
            ("GET", "/api/dashboard/42") => json!({
                "id": 42, "name": "Revenue", "dashcards": [{ "card": { "table_id": 10 } }],
            }),
            ("GET", "/api/dashboard/43") => json!({
                "id": 43, "name": "Refunds", "collection_id": 5,
                "dashcards": [{ "card": { "dataset_query": {
                    "database": 1, "native": { "query": "select * from public.refunds" },
                } } }],
            }),
            _ => return Ok(answer(404, &json!({ "message": "no such page" }))),
        };
        Ok(answer(200, &body))
    })
}

/// The project's PostgreSQL store, its `public.orders`, and a tool of `tool` with `credentials`.
async fn seed(platform: &Platform, tool: &str, credentials: Value) -> TestResult<(Uuid, Uuid)> {
    let (store, orders, connection) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                            "tableHealthTarget")
                   VALUES ('{store}', 1, '{{project}}', 'Shop', 'manual:{store}', 'PostgreSQL',
                           '{{"databaseName": "orders"}}')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "dataStoreName", "assetKey",
                                            "schemaName", "name", "assetKind", "isDropped")
                   VALUES ('{orders}', 1, '{{project}}', '{store}', 'Shop', 'public.orders', 'public', 'orders',
                           'Table', false)"#
            ),
            &format!(
                r#"INSERT INTO "DataBiConnection" ("_id", "version", "projectId", "name", "tool", "baseUrl",
                                                   "credentials", "isEnabled")
                   VALUES ('{connection}', 1, '{{project}}', '{tool} {connection}', '{tool}',
                           'https://bi.acme.com', '{}', true)"#,
                credentials.to_string().replace('\'', "''")
            ),
        ])
        .await?;
    Ok((connection, orders))
}

/// A dashboard the tool's last read kept.
async fn kept_dashboard(
    platform: &Platform,
    connection: Uuid,
    external_id: &str,
    name: &str,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataDashboard" ("_id", "version", "projectId", "dataBiConnectionId", "tool",
                                            "externalId", "name", "folder", "tableCount")
               VALUES ('{id}', 1, '{{project}}', '{connection}', 'Metabase', '{external_id}', '{name}',
                       'Kept folder', 0)"#
        )])
        .await?;
    Ok(id)
}

#[tokio::test]
async fn read_now_keeps_a_tools_dashboards_as_it_says() -> TestResult {
    let api = metabase();
    let Some(platform) = Platform::start_reading_bi_tools(api.clone()).await? else {
        return Ok(());
    };
    let (connection, orders) =
        seed(&platform, "Metabase", json!({ "apiKey": "mb_secret" })).await?;
    let revenue = kept_dashboard(&platform, connection, "42", "Old name").await?;
    let gone = kept_dashboard(&platform, connection, "99", "Gone").await?;
    let admin = platform.member("ProjectAdmin").await?;

    let answer = platform
        .ask(
            &admin,
            &format!("/bi-connections/{connection}/sync"),
            json!({}),
        )
        .await?;
    assert_eq!(
        answer,
        json!({ "dashboardCount": 2, "matchedTableCount": 1, "error": null })
    );
    // The tool was asked with its own key, over the way out the server holds.
    assert!(api
        .requests()
        .iter()
        .all(|request| request.header_value("x-api-key") == Some("mb_secret")));

    let dashboards = platform
        .read(&format!(
            r#"SELECT "externalId", "name", "url", "folder", "tableCount", "tool",
                      "deletedAt" IS NOT NULL AS "isDeleted", "upstream"
               FROM "DataDashboard" WHERE "dataBiConnectionId" = '{connection}'
               ORDER BY "externalId""#
        ))
        .await?;
    let postgres = json!({
        "type": "PostgreSQL", "engine": "postgresql", "server": null, "database": "orders",
        "location": null,
    });
    assert_eq!(
        dashboards,
        [
            // Updated: what the tool did not say - its folder - stays as it was.
            json!({
                "externalId": "42", "name": "Revenue", "url": "https://bi.acme.com/dashboard/42",
                "folder": "Kept folder", "tableCount": 1, "tool": "Metabase", "isDeleted": false,
                "upstream": { "datasets": [], "sources": [postgres] },
            }),
            // Made: on a table no store has, so on none.
            json!({
                "externalId": "43", "name": "Refunds", "url": "https://bi.acme.com/dashboard/43",
                "folder": null, "tableCount": 0, "tool": "Metabase", "isDeleted": false,
                "upstream": { "datasets": [], "sources": [postgres] },
            }),
        ]
    );
    // Gone from the tool, gone here.
    assert_eq!(
        platform
            .read(&format!(
                r#"SELECT "_id" FROM "DataDashboard" WHERE "_id" = '{gone}' AND "deletedAt" IS NULL"#
            ))
            .await?,
        Vec::<Value>::new()
    );
    // Revenue reads the orders, and only Revenue does.
    assert_eq!(
        platform
            .read(r#"SELECT "dataDashboardId", "dataAssetId" FROM "DataDashboardDataAsset""#)
            .await?,
        [json!({ "dataDashboardId": revenue, "dataAssetId": orders })]
    );
    let tool = platform
        .read(&format!(
            r#"SELECT "lastSyncError", "lastSyncWarning", "dashboardCount", "matchedTableCount",
                      "lastSyncedAt" IS NOT NULL AS "wasRead", "readState",
                      "lineageSummary"->'dashboardCount' AS "summaryDashboards"
               FROM "DataBiConnection" WHERE "_id" = '{connection}'"#
        ))
        .await?;
    assert_eq!(
        tool,
        [json!({
            "lastSyncError": "", "lastSyncWarning": "", "dashboardCount": 2,
            "matchedTableCount": 1, "wasRead": true, "readState": null, "summaryDashboards": 2,
        })]
    );
    Ok(())
}

#[tokio::test]
async fn a_read_that_fails_keeps_the_dashboards_and_says_why_without_the_credentials() -> TestResult
{
    let api = FakeApi::new(|_, _| {
        Ok(answer(
            401,
            &json!({ "message": "bad secret s3cr3t-value" }),
        ))
    });
    let Some(platform) = Platform::start_reading_bi_tools(api).await? else {
        return Ok(());
    };
    let (looker, _) = seed(
        &platform,
        "Looker",
        json!({ "clientId": "id", "clientSecret": "s3cr3t-value" }),
    )
    .await?;
    kept_dashboard(&platform, looker, "1", "Board").await?;
    let admin = platform.member("ProjectAdmin").await?;
    let answer = platform
        .ask(&admin, &format!("/bi-connections/{looker}/sync"), json!({}))
        .await?;
    assert_eq!(
        answer,
        json!({
            "dashboardCount": 0, "matchedTableCount": 0,
            "error": "Looker answered 401: bad secret ****",
        })
    );
    let read = |id: Uuid| {
        format!(
            r#"SELECT "lastSyncError", "lastSyncedAt" IS NOT NULL AS "wasRead", "readState",
                      (SELECT count(*) FROM "DataDashboard" d
                       WHERE d."dataBiConnectionId" = c."_id" AND d."deletedAt" IS NULL) AS "dashboards"
               FROM "DataBiConnection" c WHERE "_id" = '{id}'"#
        )
    };
    assert_eq!(
        platform.read(&read(looker)).await?,
        [json!({
            "lastSyncError": "Looker answered 401: bad secret ****", "wasRead": true,
            "readState": null, "dashboards": 1,
        })]
    );

    // Power BI whose token request fails keeps what the last read kept, including readState.
    let (power_bi, _) = seed(
        &platform,
        "Power BI",
        json!({ "tenantId": "t", "clientId": "c", "clientSecret": "s3cr3t-value" }),
    )
    .await?;
    platform
        .run(&[&format!(
            r#"UPDATE "DataBiConnection" SET "readState" = '{{"powerBi": {{"version": 3}}}}'
               WHERE "_id" = '{power_bi}'"#
        )])
        .await?;
    kept_dashboard(&platform, power_bi, "report-1", "Budget").await?;
    let answer = platform
        .ask(
            &admin,
            &format!("/bi-connections/{power_bi}/sync"),
            json!({}),
        )
        .await?;
    assert_eq!(
        answer["error"],
        json!("Power BI answered 401: bad secret ****")
    );
    assert_eq!(
        platform.read(&read(power_bi)).await?,
        [json!({
            "lastSyncError": "Power BI answered 401: bad secret ****", "wasRead": true,
            "readState": { "powerBi": { "version": 3 } }, "dashboards": 1,
        })]
    );
    Ok(())
}

#[tokio::test]
async fn read_now_is_for_who_may_connect_and_for_the_projects_own_tools() -> TestResult {
    let Some(platform) = Platform::start_reading_bi_tools(metabase()).await? else {
        return Ok(());
    };
    let (connection, _) = seed(&platform, "Metabase", json!({ "apiKey": "k" })).await?;
    let member = platform.member("ProjectMember").await?;
    let (status, answer) = platform
        .post(
            &member,
            &format!("/bi-connections/{connection}/sync"),
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            refused("You do not have permission to do this in Data Observability.")
        )
    );
    let admin = platform.member("ProjectAdmin").await?;
    let elsewhere = Uuid::new_v4();
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
                   VALUES ('{elsewhere}', 1, 'Elsewhere', 'elsewhere-{elsewhere}')"#
            ),
            &format!(
                r#"UPDATE "DataBiConnection" SET "projectId" = '{elsewhere}' WHERE "_id" = '{connection}'"#
            ),
        ])
        .await?;
    for (id, why) in [
        (connection.to_string(), "No such BI tool in this project."),
        (
            Uuid::new_v4().to_string(),
            "No such BI tool in this project.",
        ),
        ("nope".to_string(), "Not found."),
    ] {
        let (status, answer) = platform
            .post(&admin, &format!("/bi-connections/{id}/sync"), json!({}))
            .await?;
        assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused(why)));
    }
    // Another project's tool was not read.
    assert_eq!(
        platform
            .read(&format!(
                r#"SELECT "lastSyncedAt" FROM "DataBiConnection" WHERE "_id" = '{connection}'"#
            ))
            .await?,
        [json!({ "lastSyncedAt": null })]
    );
    Ok(())
}

/// The service a job reads and writes with.
fn job_service(platform: &Platform) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(platform.pool.clone(), None)),
        PgServiceConfig {
            hooks: PgHookRegistry::new(),
            encryption_secret: PlatformConfig::default().encryption_secret,
            ..PgServiceConfig::default()
        },
    )
}

/// What a server reads the tools with that holds nothing back.
fn reads<'a>(
    service: &'a PgService,
    platform: &'a Platform,
    transport: &'a dyn ConnectorTransport,
) -> BiReads<'a> {
    BiReads {
        service,
        pool: &platform.pool,
        transport,
        trial_gate: &NothingHeldBack,
    }
}

/// A tool that lets nobody in. A run's time is up with the first request it gets.
#[derive(Debug)]
struct LetsNobodyIn {
    asked: Mutex<Vec<String>>,
    time: JobDeadline,
}

#[async_trait]
impl ConnectorTransport for LetsNobodyIn {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        self.asked.lock().push(request.url);
        self.time
            .end(DeadlineReason::Timeout("its time is up".into()));
        Ok(answer(401, &json!({ "message": "who are you?" })))
    }
}

/// 1,001 tools, and a first run that has no time for more than it begins with. The next run
/// reads them all, those the first had read after all the others.
#[tokio::test]
async fn every_tool_is_read_however_many_there_are() -> TestResult {
    let Some(platform) = Platform::start_reading_bi_tools(metabase()).await? else {
        return Ok(());
    };
    platform
        .run(&[
            r#"INSERT INTO "DataBiConnection" ("version", "projectId", "name", "tool", "baseUrl",
                                               "credentials")
               SELECT 1, '{project}', 'Tool ' || n, 'Metabase', 'https://bi' || n || '.example.com',
                      '{"apiKey": "k"}'
               FROM generate_series(1, 1001) n"#,
        ])
        .await?;
    let service = job_service(&platform);
    let tools = LetsNobodyIn {
        asked: Mutex::default(),
        time: JobDeadline::none(),
    };
    let read = async |time: &JobDeadline| -> TestResult<(usize, Vec<String>)> {
        let now = chrono::Utc::now();
        let reads = reads(&service, &platform, &tools);
        let read = sync_all_bi_connections(reads, now, time).await?;
        Ok((read, std::mem::take(&mut *tools.asked.lock())))
    };

    // Up to four are read at once: how many had begun when the time was up is chance.
    let (read_first, asked_first) = read(&tools.time).await?;
    assert_eq!(read_first, asked_first.len());
    assert!((1..=4).contains(&read_first), "{read_first}");
    let (read_then, asked_then) = read(&JobDeadline::none()).await?;
    assert_eq!((read_then, asked_then.len()), (1_001, 1_001));
    assert!(!asked_then[..900]
        .iter()
        .any(|tool| asked_first.contains(tool)));
    Ok(())
}

#[tokio::test]
async fn the_hourly_read_reads_every_enabled_tool_and_one_that_fails_stops_none() -> TestResult {
    let Some(platform) = Platform::start_reading_bi_tools(metabase()).await? else {
        return Ok(());
    };
    let (read, _) = seed(&platform, "Metabase", json!({ "apiKey": "k" })).await?;
    let (refused_tool, _) = seed(&platform, "Census", json!({ "apiKey": "census" })).await?;
    let (off, _) = seed(&platform, "Metabase", json!({ "apiKey": "k" })).await?;
    platform
        .run(&[&format!(
            r#"UPDATE "DataBiConnection" SET "isEnabled" = false WHERE "_id" = '{off}'"#
        )])
        .await?;
    // Census lives at its maker's address, which the fake does not know: its read fails.
    let (service, tools) = (job_service(&platform), metabase());
    let reads = reads(&service, &platform, tools.as_ref());
    let no_deadline = JobDeadline::none();
    let read_now = sync_all_bi_connections(reads, chrono::Utc::now(), &no_deadline).await?;
    assert_eq!(read_now, 2);
    let state = platform
        .read(&format!(
            r#"SELECT "_id", "dashboardCount", "lastSyncError", "lastSyncedAt" IS NOT NULL AS "wasRead"
               FROM "DataBiConnection" WHERE "_id" IN ('{read}', '{refused_tool}', '{off}')
               ORDER BY "dashboardCount" DESC NULLS LAST, "lastSyncError""#
        ))
        .await?;
    assert_eq!(
        state,
        [
            json!({ "_id": read, "dashboardCount": 2, "lastSyncError": "", "wasRead": true }),
            json!({
                "_id": refused_tool, "dashboardCount": null,
                "lastSyncError": "Census answered 404: no such page", "wasRead": true,
            }),
            json!({ "_id": off, "dashboardCount": null, "lastSyncError": null, "wasRead": false }),
        ]
    );
    Ok(())
}

/// A tool that was saved before a card was asked for: it is asked nothing without one, its page
/// says why, and with one it is read again.
#[tokio::test]
async fn a_tool_of_a_trial_without_a_card_is_read_once_there_is_one() -> TestResult {
    let api = metabase();
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let (tool, _) = seed(&platform, "Metabase", json!({ "apiKey": "k" })).await?;
    let service = job_service(&platform);
    let with_a_card = reads(&service, &platform, api.as_ref());
    let without = BiReads {
        trial_gate: &NoCardOnFile,
        ..with_a_card
    };
    let kept = async || {
        platform
            .read(&format!(
                r#"SELECT "dashboardCount", "lastSyncError" FROM "DataBiConnection"
                   WHERE "_id" = '{tool}'"#
            ))
            .await
    };
    let time = JobDeadline::none();
    sync_all_bi_connections(without, Utc::now(), &time).await?;
    assert!(api.requests().is_empty());
    let why = add_a_card("BI connections");
    assert_eq!(
        kept().await?,
        [json!({ "dashboardCount": null, "lastSyncError": why })]
    );
    sync_all_bi_connections(with_a_card, Utc::now(), &time).await?;
    assert_eq!(
        kept().await?,
        [json!({ "dashboardCount": 2, "lastSyncError": "" })]
    );
    Ok(())
}

/// The project's monitor statuses and severities, which a monitor it makes starts from.
async fn seed_monitor_records(platform: &Platform) -> TestResult {
    platform
        .run(&[
            r##"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority",
                                            "isOperationalState", "isOfflineState")
               VALUES (gen_random_uuid(), 1, '{project}', 'Operational', 'operational', '#00ff00', 1, true, false),
                      (gen_random_uuid(), 1, '{project}', 'Offline', 'offline', '#ff0000', 3, false, true)"##,
            r##"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES (gen_random_uuid(), 1, '{project}', 'Critical', 'critical', '#ff0000', 1)"##,
            r##"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES (gen_random_uuid(), 1, '{project}', 'High', 'high', '#ff0000', 1)"##,
        ])
        .await
}

#[tokio::test]
async fn a_power_bi_tools_refresh_alert_is_one_monitor_kept_in_step_with_it() -> TestResult {
    let Some(platform) = Platform::start_reading_bi_tools(metabase()).await? else {
        return Ok(());
    };
    let (tool, _) = seed(&platform, "Power BI", json!({})).await?;
    let admin = platform.member("ProjectAdmin").await?;
    let path = format!("/bi-connections/{tool}/refresh-alert");

    // A project without the records a monitor starts from is told what to add.
    platform
        .run(&[&format!(
            r#"UPDATE "DataBiConnection" SET "name" = 'Finance', "alertOnFailedRefreshes" = true
               WHERE "_id" = '{tool}'"#
        )])
        .await?;
    let (status, answer) = platform.post(&admin, &path, json!({})).await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("This project is missing an operational or offline monitor status, or an incident or alert severity. Add them in Settings, then save the BI tool again.")
        )
    );
    seed_monitor_records(&platform).await?;

    let made = platform.ask(&admin, &path, json!({})).await?;
    let monitor = made["monitorId"].as_str().unwrap_or_default().to_string();
    assert!(Uuid::parse_str(&monitor).is_ok());
    let read_monitor = format!(
        r#"SELECT "name", "monitorType",
                  "monitorSteps"->'value'->'monitorStepsInstanceArray'->0->'value'->'metricMonitor'
                      ->'metricViewConfig'->'queryConfigs'->0->'metricQueryData' AS "query"
           FROM "Monitor" WHERE "_id" = '{monitor}' AND "deletedAt" IS NULL"#
    );
    assert_eq!(
        platform.read(&read_monitor).await?,
        [json!({
            "name": "Finance - Failed Refreshes", "monitorType": "Metrics",
            "query": {
                "filterData": {
                    "metricName": "oneuptime.data.bi.refresh_failed",
                    "attributes": { "oneuptime.data.bi.connection.id": tool },
                    "aggegationType": "Max", "aggregateBy": {},
                },
                "groupByAttributeKeys": [
                    "oneuptime.data.bi.dataset.name", "oneuptime.data.bi.workspace.name",
                ],
            },
        })]
    );
    let kept_id =
        format!(r#"SELECT "refreshMonitorId" FROM "DataBiConnection" WHERE "_id" = '{tool}'"#);
    assert_eq!(
        platform.read(&kept_id).await?,
        [json!({ "refreshMonitorId": monitor })]
    );

    // Saved again under a new name: the same monitor, renamed.
    platform
        .run(&[&format!(
            r#"UPDATE "DataBiConnection" SET "name" = 'Ops' WHERE "_id" = '{tool}'"#
        )])
        .await?;
    assert_eq!(
        platform.ask(&admin, &path, json!({})).await?,
        json!({ "monitorId": monitor })
    );
    let names = format!(
        r#"SELECT "name" FROM "Monitor" WHERE "_id" = '{monitor}' AND "deletedAt" IS NULL"#
    );
    assert_eq!(
        platform.read(&names).await?,
        [json!({ "name": "Ops - Failed Refreshes" })]
    );

    // Told to stop: the monitor goes, and the tool keeps none.
    platform
        .run(&[&format!(
            r#"UPDATE "DataBiConnection" SET "alertOnFailedRefreshes" = false WHERE "_id" = '{tool}'"#
        )])
        .await?;
    assert_eq!(
        platform.ask(&admin, &path, json!({})).await?,
        json!({ "monitorId": null })
    );
    assert_eq!(platform.read(&names).await?, Vec::<Value>::new());
    assert_eq!(
        platform.read(&kept_id).await?,
        [json!({ "refreshMonitorId": null })]
    );

    // A tool that is not Power BI has none, whatever it says.
    let (metabase_tool, _) = seed(&platform, "Metabase", json!({})).await?;
    platform
        .run(&[&format!(
            r#"UPDATE "DataBiConnection" SET "alertOnFailedRefreshes" = true WHERE "_id" = '{metabase_tool}'"#
        )])
        .await?;
    assert_eq!(
        platform
            .ask(
                &admin,
                &format!("/bi-connections/{metabase_tool}/refresh-alert"),
                json!({})
            )
            .await?,
        json!({ "monitorId": null })
    );
    assert_eq!(
        platform
            .read(r#"SELECT count(*) AS "monitors" FROM "Monitor" WHERE "deletedAt" IS NULL"#)
            .await?,
        [json!({ "monitors": 0 })]
    );
    let (status, answer) = platform
        .post(
            &admin,
            &format!("/bi-connections/{}/refresh-alert", Uuid::new_v4()),
            json!({}),
        )
        .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("No such BI tool in this project.")
        )
    );
    Ok(())
}

/// Fast virtual clock for Power BI sync integration tests.
struct InstantTiming {
    now_ms: AtomicI64,
}

impl InstantTiming {
    fn at(iso: &str) -> Self {
        let ms = DateTime::parse_from_rfc3339(iso)
            .map(|dt| dt.with_timezone(&Utc).timestamp_millis())
            .unwrap_or(0);
        Self {
            now_ms: AtomicI64::new(ms),
        }
    }
}

#[async_trait]
impl PowerBiScanTiming for InstantTiming {
    async fn wait(&self, ms: u64) {
        self.now_ms.fetch_add(ms as i64, Ordering::SeqCst);
        tokio::task::yield_now().await;
    }

    fn clock_ms(&self) -> i64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}

fn pg_service(pool: &sqlx::PgPool) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: PgHookRegistry::new(),
            encryption_secret: PlatformConfig::default().encryption_secret,
            ..PgServiceConfig::default()
        },
    )
}

#[tokio::test]
async fn power_bi_sync_keeps_dashboards_dataflows_views_refreshes_and_feeds_clickhouse_refresh_check(
) -> TestResult {
    let Some((_ch_db, ch)) = fresh_clickhouse_tables(&["MetricItemV3"]).await? else {
        return Ok(());
    };
    let ds2_recovered = Arc::new(AtomicBool::new(false));
    let ds2_recovered_api = Arc::clone(&ds2_recovered);
    let bom_dataflow = format!(
        "\u{FEFF}{}",
        json!({
            "name": "Orders Flow",
            "pbi:mashup": {
                "document": r#"section Section1; shared Orders = let Source = PostgreSQL.Database("pg.acme.com", "orders"), T = Source{[Schema="public",Item="orders"]}[Data] in T;"#
            }
        })
    );
    let api = FakeApi::new(move |request: &HttpRequest, _| {
        let p = path_of(request);
        if p == "/t1/oauth2/v2.0/token" {
            return Ok(answer(200, &json!({ "access_token": "pbi-token" })));
        }
        if p.starts_with("/v1.0/myorg/admin/workspaces/modified") {
            // Unchanged on incremental reads (modifiedSince present); full read lists w1.
            let body = if request.url.contains("modifiedSince=") {
                json!([])
            } else {
                json!([{ "id": "w1" }])
            };
            return Ok(answer(200, &body));
        }
        if p.starts_with("/v1.0/myorg/admin/workspaces/getInfo") {
            return Ok(answer(
                200,
                &json!({ "id": "scan-1", "status": "NotStarted" }),
            ));
        }
        if p == "/v1.0/myorg/admin/workspaces/scanStatus/scan-1" {
            return Ok(answer(
                200,
                &json!({ "id": "scan-1", "status": "Succeeded" }),
            ));
        }
        if p == "/v1.0/myorg/admin/workspaces/scanResult/scan-1" {
            return Ok(answer(
                200,
                &json!({
                    "workspaces": [{
                        "id": "w1",
                        "name": "Finance",
                        "state": "Active",
                        "isOnDedicatedCapacity": false,
                        "reports": [
                            { "id": "r1", "name": "Orders Overview", "datasetId": "ds1", "modifiedBy": "ana@acme.com" },
                            { "id": "r2", "name": "Accounts CRM", "datasetId": "ds2" }
                        ],
                        "dashboards": [{
                            "id": "d1",
                            "displayName": "Exec Board",
                            "tiles": [
                                { "id": "t1", "reportId": "r1", "datasetId": "ds1" },
                                { "id": "t2", "datasetId": "ds2" }
                            ]
                        }],
                        "datasets": [
                            {
                                "id": "ds1",
                                "name": "Orders Model",
                                "tables": [{
                                    "name": "Orders",
                                    "source": [{
                                        "expression": r#"let Source = PowerPlatform.Dataflows(null), W = Source{[Id="Workspaces"]}[Data], WS = W{[workspaceId="w1"]}[Data], DF = WS{[dataflowId="df-1"]}[Data], E = DF{[entity="Orders"]}[Data] in E"#
                                    }]
                                }],
                                "upstreamDataflows": [{ "targetDataflowId": "df-1", "groupId": "w1" }]
                            },
                            {
                                "id": "ds2",
                                "name": "CRM Model",
                                "tables": [{
                                    "name": "Account",
                                    "source": [{
                                        "expression": r#"let Source = Cds.Entities("https://contoso.crm.dynamics.com/"), entities = Source{[Group="entities"]}[Data], accounts = entities{[EntitySetName="accounts"]}[Data] in accounts"#
                                    }]
                                }]
                            }
                        ],
                        "dataflows": [{ "objectId": "df-1", "name": "Orders Flow" }]
                    }]
                }),
            ));
        }
        if p == "/v1.0/myorg/admin/dataflows/df-1/export" {
            return Ok(HttpResponse::new(
                200,
                bom_dataflow.clone(),
                Default::default(),
            ));
        }
        if p.starts_with("/v1.0/myorg/admin/capacities/refreshables") {
            return Ok(answer(
                200,
                &json!({
                    "value": [{
                        "id": "ds1",
                        "refreshCount": 3,
                        "refreshFailures": 0,
                        "lastRefresh": {
                            "status": "Completed",
                            "startTime": "2026-11-19T11:00:00Z",
                            "endTime": "2026-11-19T11:02:00Z"
                        }
                    }]
                }),
            ));
        }
        if p == "/v1.0/myorg/groups/w1/datasets/ds2/refreshes" {
            let entry = if ds2_recovered_api.load(Ordering::SeqCst) {
                json!({
                    "status": "Completed",
                    "startTime": "2026-11-19T13:00:00Z",
                    "endTime": "2026-11-19T13:03:00Z",
                    "refreshType": "Scheduled"
                })
            } else {
                json!({
                    "status": "Failed",
                    "startTime": "2026-11-19T11:10:00Z",
                    "endTime": "2026-11-19T11:14:00Z",
                    "refreshType": "Scheduled",
                    "serviceExceptionJson": r#"{"errorCode":"GatewayOffline","errorDescription":"Gateway down"}"#
                })
            };
            return Ok(answer(200, &json!({ "value": [entry] })));
        }
        if p.starts_with("/v1.0/myorg/admin/activityevents") {
            let events = if request.url.contains("2026-11-19T10:00:00.000Z")
                && request.url.contains("ViewReport")
            {
                json!([
                    { "Activity": "ViewReport", "CreationTime": "2026-11-19T10:15:00Z", "UserId": "ana@acme.com", "ReportId": "r1" },
                    { "Activity": "ViewReport", "CreationTime": "2026-11-19T10:25:00Z", "UserId": "ana@acme.com", "ReportId": "r1" }
                ])
            } else if request.url.contains("2026-11-19T10:00:00.000Z")
                && request.url.contains("ViewDashboard")
            {
                json!([
                    { "Activity": "ViewDashboard", "CreationTime": "2026-11-19T10:40:00Z", "UserId": "kim@acme.com", "DashboardId": "d1" }
                ])
            } else {
                json!([])
            };
            return Ok(answer(
                200,
                &json!({ "activityEventEntities": events, "lastResultSet": true }),
            ));
        }
        Ok(answer(404, &json!({ "message": format!("unhandled {p}") })))
    });

    let Some(platform) = Platform::start_reading_bi_tools(api.clone()).await? else {
        return Ok(());
    };
    let (connection, orders_asset) = seed(
        &platform,
        "Power BI",
        json!({ "tenantId": "t1", "clientId": "c1", "clientSecret": "sec1" }),
    )
    .await?;
    // Seed a Dataverse store & table with entitySetName = 'accounts', plus a cursor near now
    // so activity log reads only a few hours cleanly.
    let (dv_store, account_asset) = (Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "tableHealthTarget")
                   VALUES ('{dv_store}', 1, '{{project}}', 'Contoso CRM', 'manual:{dv_store}', 'Microsoft Dataverse',
                           '{{"host": "contoso.crm.dynamics.com", "databaseName": "contoso"}}')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "dataStoreName", "assetKey",
                                            "schemaName", "name", "entitySetName", "assetKind", "isDropped")
                   VALUES ('{account_asset}', 1, '{{project}}', '{dv_store}', 'Contoso CRM', 'dbo.account', 'dbo', 'account',
                           'accounts', 'Table', false)"#
            ),
            &format!(
                r#"UPDATE "DataBiConnection"
                   SET "name" = 'Finance Power BI',
                       "usageReadFrom" = '2026-11-19T10:00:00.000Z',
                       "usageReadUntil" = '2026-11-19T10:00:00.000Z'
                   WHERE "_id" = '{connection}'"#
            ),
        ])
        .await?;

    let service = pg_service(&platform.pool);
    let t1 = DateTime::parse_from_rfc3339("2026-11-19T12:30:00Z")?.with_timezone(&Utc);
    let timing1 = InstantTiming::at("2026-11-19T12:30:00Z");
    let first = sync_bi_connection_with_options(
        reads(&service, &platform, api.as_ref()),
        connection,
        t1,
        true,
        Some(&timing1),
    )
    .await?;
    assert_eq!(first.error, None);
    assert_eq!(first.dashboard_count, 3);
    assert_eq!(first.matched_table_count, 2);

    // Check DataDashboard rows in real Postgres
    let rows = platform
        .read(&format!(
            r#"SELECT "externalId", "name", "tableCount", "viewCount", "viewerCount",
                      "lastRefreshStatus", "refreshHistory"->'last'->>'error' AS "refreshError",
                      "upstream"->'datasets'->0->>'name' AS "firstDataset"
               FROM "DataDashboard"
               WHERE "dataBiConnectionId" = '{connection}' AND "deletedAt" IS NULL
               ORDER BY "externalId""#
        ))
        .await?;
    assert_eq!(
        rows,
        vec![
            json!({
                "externalId": "d1", "name": "Exec Board", "tableCount": 2,
                "viewCount": 1, "viewerCount": 1, "lastRefreshStatus": "Failed",
                "refreshError": "GatewayOffline: Gateway down", "firstDataset": "Orders Model",
            }),
            json!({
                "externalId": "r1", "name": "Orders Overview", "tableCount": 1,
                "viewCount": 2, "viewerCount": 1, "lastRefreshStatus": "Completed",
                "refreshError": null, "firstDataset": "Orders Model",
            }),
            json!({
                "externalId": "r2", "name": "Accounts CRM", "tableCount": 1,
                "viewCount": 0, "viewerCount": 0, "lastRefreshStatus": "Failed",
                "refreshError": "GatewayOffline: Gateway down", "firstDataset": "CRM Model",
            }),
        ]
    );

    // Both PostgreSQL orders (via BOM dataflow) and Dataverse account (via entitySetName) matched!
    let matched_assets = platform
        .read(
            r#"SELECT DISTINCT "dataAssetId" FROM "DataDashboardDataAsset" ORDER BY "dataAssetId""#,
        )
        .await?;
    let mut expected_assets = vec![orders_asset.to_string(), account_asset.to_string()];
    expected_assets.sort();
    let got_assets: Vec<String> = matched_assets
        .iter()
        .filter_map(|r| r["dataAssetId"].as_str().map(str::to_string))
        .collect();
    assert_eq!(got_assets, expected_assets);

    // DataBiConnection stores readState, lineageSummary, usageReadFrom/Until, and failedRefreshes
    let conn_rows = platform
        .read(&format!(
            r#"SELECT "lastSyncError", "lastSyncWarning", "dashboardCount", "matchedTableCount",
                      "readState"->'powerBi'->>'version' AS "stateVersion",
                      "usageReadUntil" IS NOT NULL AS "hasUsageUntil",
                      "failedRefreshes"->0->>'datasetId' AS "failingDataset",
                      "failedRefreshes"->0->>'recoveredAt' AS "recoveredAt"
               FROM "DataBiConnection" WHERE "_id" = '{connection}'"#
        ))
        .await?;
    assert_eq!(
        conn_rows,
        vec![json!({
            "lastSyncError": "", "lastSyncWarning": "", "dashboardCount": 3, "matchedTableCount": 2,
            "stateVersion": "2", "hasUsageUntil": true, "failingDataset": "ds2", "recoveredAt": null,
        })]
    );

    // Run DataObservability:CheckBiRefreshes against real Postgres + real ClickHouse!
    let writer = ClickHouseMetricRowsWriter::new(ch.clone(), None);
    let retention = MonitorMetricRetention::shared();
    let written = check_all_bi_refreshes(&platform.pool, &writer, retention, t1).await?;
    assert_eq!(written, 1);

    let ch_rows: Vec<Value> = ch
        .query_json_rows(&format!(
            "SELECT name, value, attributes['oneuptime.data.bi.dataset.id'] AS datasetId, \
             attributes['oneuptime.data.bi.dataset.name'] AS datasetName, \
             attributes['oneuptime.data.bi.workspace.name'] AS workspace \
             FROM MetricItemV3 WHERE projectId = '{}' ORDER BY time ASC",
            platform.project
        ))
        .await?;
    assert_eq!(
        ch_rows,
        vec![json!({
            "name": "oneuptime.data.bi.refresh_failed",
            "value": 1,
            "datasetId": "ds2",
            "datasetName": "CRM Model",
            "workspace": "Finance",
        })]
    );

    // Second incremental sync an hour later: ds2 recovers; views are NOT double-counted!
    ds2_recovered.store(true, Ordering::SeqCst);
    let t2 = DateTime::parse_from_rfc3339("2026-11-19T13:30:00Z")?.with_timezone(&Utc);
    let timing2 = InstantTiming::at("2026-11-19T13:30:00Z");
    let second = sync_bi_connection_with_options(
        reads(&service, &platform, api.as_ref()),
        connection,
        t2,
        true,
        Some(&timing2),
    )
    .await?;
    assert_eq!(second.error, None);
    assert!(api
        .requests()
        .iter()
        .any(|r| r.url.contains("modifiedSince=")));

    // Views did not double-count on second sync
    let r1_views = platform
        .read(&format!(
            r#"SELECT "viewCount" FROM "DataDashboard"
               WHERE "dataBiConnectionId" = '{connection}' AND "externalId" = 'r1'"#
        ))
        .await?;
    assert_eq!(r1_views, vec![json!({ "viewCount": 2 })]);

    // CheckBiRefreshes now writes value = 0 for the recovered dataset into real ClickHouse!
    let written2 = check_all_bi_refreshes(&platform.pool, &writer, retention, t2).await?;
    assert_eq!(written2, 1);
    let ch_rows2: Vec<Value> = ch
        .query_json_rows(&format!(
            "SELECT value FROM MetricItemV3 WHERE projectId = '{}' ORDER BY time ASC",
            platform.project
        ))
        .await?;
    assert_eq!(ch_rows2, vec![json!({ "value": 1 }), json!({ "value": 0 })]);
    Ok(())
}

#[tokio::test]
async fn power_bi_first_read_timeout_keeps_pending_scan_and_next_read_picks_it_up() -> TestResult {
    let scan_ready = Arc::new(AtomicBool::new(false));
    let scan_ready_api = Arc::clone(&scan_ready);
    let api = FakeApi::new(move |request: &HttpRequest, _| {
        let p = path_of(request);
        if p == "/t1/oauth2/v2.0/token" {
            return Ok(answer(200, &json!({ "access_token": "tok" })));
        }
        if p.starts_with("/v1.0/myorg/admin/workspaces/modified") {
            // Unchanged on incremental reads (modifiedSince present); full read lists w1.
            let body = if request.url.contains("modifiedSince=") {
                json!([])
            } else {
                json!([{ "id": "w1" }])
            };
            return Ok(answer(200, &body));
        }
        if p.starts_with("/v1.0/myorg/admin/workspaces/getInfo") {
            return Ok(answer(
                200,
                &json!({ "id": "scan-pending", "status": "NotStarted" }),
            ));
        }
        if p == "/v1.0/myorg/admin/workspaces/scanStatus/scan-pending" {
            let status = if scan_ready_api.load(Ordering::SeqCst) {
                "Succeeded"
            } else {
                "Running"
            };
            return Ok(answer(
                200,
                &json!({ "id": "scan-pending", "status": status }),
            ));
        }
        if p == "/v1.0/myorg/admin/workspaces/scanResult/scan-pending" {
            return Ok(answer(
                200,
                &json!({
                    "workspaces": [{
                        "id": "w1", "name": "Ops", "state": "Active",
                        "reports": [{ "id": "rep-1", "name": "Ops KPI", "datasetId": "ds-1" }],
                        "dashboards": [], "datasets": [{ "id": "ds-1", "name": "Ops DS", "tables": [] }], "dataflows": []
                    }]
                }),
            ));
        }
        if p.starts_with("/v1.0/myorg/admin/capacities/refreshables")
            || p.starts_with("/v1.0/myorg/groups/")
        {
            return Ok(answer(200, &json!({ "value": [] })));
        }
        if p.starts_with("/v1.0/myorg/admin/activityevents") {
            return Ok(answer(
                200,
                &json!({ "activityEventEntities": [], "lastResultSet": true }),
            ));
        }
        Ok(answer(404, &json!({ "message": format!("unhandled {p}") })))
    });

    let Some(platform) = Platform::start_reading_bi_tools(api.clone()).await? else {
        return Ok(());
    };
    let (connection, _) = seed(
        &platform,
        "Power BI",
        json!({ "tenantId": "t1", "clientId": "c1", "clientSecret": "sec1" }),
    )
    .await?;
    kept_dashboard(&platform, connection, "old-1", "Previous").await?;
    platform
        .run(&[&format!(
            r#"UPDATE "DataBiConnection"
               SET "usageReadFrom" = '2026-11-19T11:00:00.000Z',
                   "usageReadUntil" = '2026-11-19T11:00:00.000Z'
               WHERE "_id" = '{connection}'"#
        )])
        .await?;

    let service = pg_service(&platform.pool);
    let t1 = DateTime::parse_from_rfc3339("2026-11-19T12:30:00Z")?.with_timezone(&Utc);
    let timing1 = InstantTiming::at("2026-11-19T12:30:00Z");
    let timed_out = sync_bi_connection_with_options(
        reads(&service, &platform, api.as_ref()),
        connection,
        t1,
        false,
        Some(&timing1),
    )
    .await?;
    assert!(timed_out
        .error
        .as_deref()
        .is_some_and(|e| e.contains("Power BI was still scanning 1 workspace")));

    // Existing dashboard untouched, AND pendingScans persisted in readState!
    let after_timeout = platform
        .read(&format!(
            r#"SELECT "readState"->'powerBi'->'pendingScans'->0->>'scanId' AS "pendingScanId",
                      (SELECT count(*) FROM "DataDashboard" d
                       WHERE d."dataBiConnectionId" = c."_id" AND d."deletedAt" IS NULL) AS "dashboards"
               FROM "DataBiConnection" c WHERE "_id" = '{connection}'"#
        ))
        .await?;
    assert_eq!(
        after_timeout,
        vec![json!({ "pendingScanId": "scan-pending", "dashboards": 1 })]
    );

    // Second read: scan is now finished; picks it up WITHOUT starting a new getInfo scan!
    let get_info_before = api
        .requests()
        .iter()
        .filter(|r| path_of(r).contains("/admin/workspaces/getInfo"))
        .count();
    assert_eq!(get_info_before, 1);

    scan_ready.store(true, Ordering::SeqCst);
    let t2 = DateTime::parse_from_rfc3339("2026-11-19T12:45:00Z")?.with_timezone(&Utc);
    let timing2 = InstantTiming::at("2026-11-19T12:45:00Z");
    let picked_up = sync_bi_connection_with_options(
        reads(&service, &platform, api.as_ref()),
        connection,
        t2,
        false,
        Some(&timing2),
    )
    .await?;
    assert_eq!(picked_up.error, None);
    assert_eq!(picked_up.dashboard_count, 1);

    let get_info_after = api
        .requests()
        .iter()
        .filter(|r| path_of(r).contains("/admin/workspaces/getInfo"))
        .count();
    assert_eq!(get_info_after, 1);
    Ok(())
}
