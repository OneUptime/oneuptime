//! `POST /api/data-observability/alerts/:id/explanation` against real PostgreSQL and ClickHouse:
//! ranked causes across all five sources (upstream alerts with private redaction, failed pipeline
//! runs, writer deploys from ClickHouse `ChangeEventV1`, failing writes + `TelemetryException`,
//! schema feed changes, unreadable store + unwell `DatabaseServer`), downstream impact, alert
//! privacy enforcement, and label/owned `ReadScope` isolation.

use crate::common::{bearer, resolver, TestResult};
use crate::support::{refused, Platform};
use axum::http::StatusCode;
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_pg::{PermissionScope, UserPermission, UserTenantAccessPermission};
use serde_json::json;
use uuid::Uuid;

fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_default()
}

/// Inserts an `AlertState` and `AlertSeverity` pair for a test project.
async fn alert_taxonomy(platform: &Platform) -> TestResult<(Uuid, Uuid)> {
    let state = Uuid::new_v4();
    let severity = Uuid::new_v4();
    platform
        .run(&[
            &format!(
                r##"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
                                              "isCreatedState", "isAcknowledgedState", "isResolvedState")
                    VALUES ('{state}', 1, '{{project}}', 'Identified', '#ff0000', 1, true, false, false)"##
            ),
            &format!(
                r##"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                    VALUES ('{severity}', 1, '{{project}}', 'Critical', 'critical', '#ff0000', 1)"##
            ),
        ])
        .await?;
    Ok((state, severity))
}

#[tokio::test]
async fn explains_all_cause_kinds_and_downstream_impact_with_live_clickhouse_deploys() -> TestResult
{
    let Some((_ch_db, clickhouse)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    let Some(platform) = Platform::start(Some(clickhouse.clone())).await? else {
        return Ok(());
    };
    let owner = platform.member("ProjectOwner").await?;
    let (state, severity) = alert_taxonomy(&platform).await?;

    let server_id = Uuid::new_v4();
    let store_id = Uuid::new_v4();
    let staging_id = Uuid::new_v4();
    let orders_id = Uuid::new_v4();
    let revenue_id = Uuid::new_v4();
    let kpis_id = Uuid::new_v4();
    let pipeline_id = Uuid::new_v4();
    let writer_service_id = Uuid::new_v4();
    let reader_service_id = Uuid::new_v4();
    let upstream_alert_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let plain_alert_id = Uuid::new_v4();
    let private_alert_id = Uuid::new_v4();
    let bi_conn_id = Uuid::new_v4();
    let dashboard_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let owner_user_id = Uuid::new_v4();

    let alerted_at = "2026-11-04T09:00:00Z";
    let event_at = "2026-11-04T08:00:00Z";
    let deploy_time = at("2026-11-04T07:30:00Z");

    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DatabaseServer" ("_id", "version", "projectId", "name", "slug",
                                                 "databaseIdentifier", "dbSystem", "engineHealth", "engineReadingsAt")
                   VALUES ('{server_id}', 1, '{{project}}', 'pg-main', 'pg-main',
                           'pg-main.internal:5432', 'postgresql', 'degraded', '{event_at}')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                            "tableHealthStatus", "tableHealthMessage", "tableHealthCollectedAt",
                                            "databaseServerId")
                   VALUES ('{store_id}', 1, '{{project}}', 'orders-db', 'manual:1', 'PostgreSQL',
                           'Failed', 'password authentication failed', '{event_at}', '{server_id}')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "schemaName", "name")
                   VALUES ('{staging_id}', 1, '{{project}}', '{store_id}', 'staging.orders', 'staging', 'orders'),
                          ('{orders_id}', 1, '{{project}}', '{store_id}', 'public.orders', 'public', 'orders'),
                          ('{revenue_id}', 1, '{{project}}', '{store_id}', 'marts.revenue', 'marts', 'revenue'),
                          ('{kpis_id}', 1, '{{project}}', '{store_id}', 'marts.kpis', 'marts', 'kpis')"#
            ),
            &format!(
                r#"INSERT INTO "DataPipeline" ("_id", "version", "projectId", "jobNamespace", "jobName", "pipelineKey")
                   VALUES ('{pipeline_id}', 1, '{{project}}', 'airflow://prod', 'nightly_orders', 'airflow://prod/nightly_orders')"#
            ),
            &format!(
                r#"INSERT INTO "DataPipelineRun" ("_id", "version", "projectId", "dataPipelineId", "runId",
                                                  "state", "startedAt", "errorMessage")
                   VALUES ('{}', 1, '{{project}}', '{pipeline_id}', 'run-1', 'FAIL', '{event_at}',
                           'relation ' || E'\n' || ' orders does not exist')"#,
                Uuid::new_v4()
            ),
            &format!(
                r#"INSERT INTO "DataAssetLineage" ("_id", "version", "projectId", "upstreamDataAssetId",
                                                   "downstreamDataAssetId", "dataPipelineId", "edgeKey",
                                                   "firstSeenAt", "lastSeenAt", "source")
                   VALUES ('{}', 1, '{{project}}', '{staging_id}', '{orders_id}', '{pipeline_id}',
                           '{staging_id}:{orders_id}:{pipeline_id}', '{event_at}', '{event_at}', 'Pipeline'),
                          ('{}', 1, '{{project}}', '{orders_id}', '{revenue_id}', NULL,
                           '{orders_id}:{revenue_id}:sql', '{event_at}', '{event_at}', 'Sql'),
                          ('{}', 1, '{{project}}', '{revenue_id}', '{kpis_id}', NULL,
                           '{revenue_id}:{kpis_id}:sql', '{event_at}', '{event_at}', 'Sql')"#,
                Uuid::new_v4(),
                Uuid::new_v4(),
                Uuid::new_v4()
            ),
            &format!(
                r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{writer_service_id}', 1, '{{project}}', 'orders-api', 'orders-api'),
                          ('{reader_service_id}', 1, '{{project}}', 'billing-api', 'billing-api')"#
            ),
            &format!(
                r#"INSERT INTO "DataAssetUsage" ("_id", "version", "projectId", "dataAssetId", "dataStoreId",
                                                 "serviceId", "serviceName", "accessKind", "usageKey",
                                                 "callCount", "errorCount", "firstSeenAt", "lastSeenAt")
                   VALUES ('{}', 1, '{{project}}', '{orders_id}', '{store_id}', '{writer_service_id}',
                           'orders-api', 'Write', '{writer_service_id}:Write', 120, 3, '{event_at}', '{event_at}'),
                          ('{}', 1, '{{project}}', '{revenue_id}', '{store_id}', '{reader_service_id}',
                           'billing-api', 'Read', '{reader_service_id}:Read', 40, 0, '{event_at}', '{event_at}')"#,
                Uuid::new_v4(),
                Uuid::new_v4()
            ),
            &format!(
                r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId",
                                                     "primaryEntityType", "exceptionType", "message",
                                                     "fingerprint", "occuranceCount", "firstSeenAt",
                                                     "lastSeenAt", "isResolved", "isArchived")
                   VALUES ('{}', 1, '{{project}}', '{writer_service_id}', 'OpenTelemetry',
                           'PSQLException', 'duplicate key value on orders table',
                           'fp-1', 12, '{event_at}', '{event_at}', false, false)"#,
                Uuid::new_v4()
            ),
            &format!(
                r##"INSERT INTO "DataAssetFeed" ("_id", "version", "projectId", "dataAssetId",
                                                "feedInfoInMarkdown", "dataAssetFeedEventType",
                                                "displayColor", "postedAt")
                   VALUES ('{}', 1, '{{project}}', '{orders_id}',
                           'Column **customer\_id** (`int\_4`) was removed.',
                           'ColumnRemoved', '#3b82f6', '{event_at}')"##,
                Uuid::new_v4()
            ),
            &format!(
                r#"INSERT INTO "DataBiConnection" ("_id", "version", "projectId", "name", "tool")
                   VALUES ('{bi_conn_id}', 1, '{{project}}', 'Looker', 'Looker')"#
            ),
            &format!(
                r#"INSERT INTO "DataDashboard" ("_id", "version", "projectId", "dataBiConnectionId",
                                                "externalId", "name", "tool")
                   VALUES ('{dashboard_id}', 1, '{{project}}', '{bi_conn_id}', 'd-1',
                           'Revenue Board', 'Looker')"#
            ),
            &format!(
                r#"INSERT INTO "DataDashboardDataAsset" ("dataDashboardId", "dataAssetId")
                   VALUES ('{dashboard_id}', '{revenue_id}')"#
            ),
            &format!(
                r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{team_id}', 1, '{{project}}', 'Revenue Team', 'revenue-team')"#
            ),
            &format!(
                r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
                   VALUES ('{owner_user_id}', 1, 'grace@example.com', 'Grace Hopper', 'grace')"#
            ),
            &format!(
                r#"INSERT INTO "DataAssetOwnerTeam" ("_id", "version", "projectId", "teamId", "dataAssetId")
                   VALUES ('{}', 1, '{{project}}', '{team_id}', '{revenue_id}')"#,
                Uuid::new_v4()
            ),
            &format!(
                r#"INSERT INTO "DataAssetOwnerUser" ("_id", "version", "projectId", "userId", "dataAssetId")
                   VALUES ('{}', 1, '{{project}}', '{owner_user_id}', '{kpis_id}')"#,
                Uuid::new_v4()
            ),
            &format!(
                r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "alertNumberWithPrefix",
                                        "currentAlertStateId", "alertSeverityId", "createdAt", "isPrivate")
                   VALUES ('{upstream_alert_id}', 1, '{{project}}', 'Payroll export is late', '#43',
                           '{state}', '{severity}', '{event_at}', true),
                          ('{alert_id}', 1, '{{project}}', 'public.orders is late', '#44',
                           '{state}', '{severity}', '{alerted_at}', false),
                          ('{plain_alert_id}', 1, '{{project}}', 'plain monitor alert', '#45',
                           '{state}', '{severity}', '{alerted_at}', false),
                          ('{private_alert_id}', 1, '{{project}}', 'secret alert', '#46',
                           '{state}', '{severity}', '{alerted_at}', true)"#
            ),
            &format!(
                r#"INSERT INTO "DataAlert" ("_id", "version", "projectId", "alertId", "dataAssetId",
                                            "dataStoreId", "causeAlertId", "feedback", "isCauseConfirmed")
                   VALUES ('{}', 1, '{{project}}', '{alert_id}', '{orders_id}', '{store_id}',
                           '{upstream_alert_id}', 'Useful', true)"#,
                Uuid::new_v4()
            ),
        ])
        .await?;

    // Insert a real deploy change event into ClickHouse ChangeEventV1.
    let change_row = json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": platform.project,
        "primaryEntityId": writer_service_id.to_string(),
        "primaryEntityType": "Service",
        "time": format_clickhouse_datetime64(deploy_time),
        "eventType": "deployment",
        "title": "orders-api v1.4.2",
        "description": null,
        "attributes": {},
        "attributeKeys": [],
        "retentionDate": format_clickhouse_datetime(Utc::now() + Duration::days(30)),
        "createdAt": format_clickhouse_datetime(deploy_time),
    });
    clickhouse
        .insert_json_each_row_bytes("ChangeEventV1Local", format!("{change_row}\n").as_bytes())
        .await?;

    // 1. Full explanation returns all 5 cause families ranked + impact + feedback.
    let body = platform
        .ask(
            &owner,
            &format!("/alerts/{alert_id}/explanation"),
            json!({}),
        )
        .await?;
    let explanation = &body["explanation"];
    assert_eq!(explanation["feedback"], json!("Useful"));
    assert_eq!(explanation["isCauseConfirmed"], json!(true));

    let causes = explanation["causes"]
        .as_array()
        .ok_or("expected causes array")?;
    let summary: Vec<(&str, &str)> = causes
        .iter()
        .map(|c| {
            (
                c["kind"].as_str().unwrap_or_default(),
                c["title"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            ("Upstream Alert", "A private alert upstream"),
            ("Failed Run", "nightly_orders failed"),
            ("Deploy", "orders-api: orders-api v1.4.2"),
            (
                "Failing Writes",
                "orders-api keeps raising PSQLException naming this table"
            ),
            ("Failing Writes", "orders-api: 3 of 120 writes failed"),
            ("Schema Change", "Column customer_id (int_4) was removed."),
            ("Database", "orders-db could not be read"),
            ("Database", "pg-main is degraded"),
        ]
    );
    // Private upstream alert leaks none of its title or number.
    assert!(!explanation.to_string().contains("Payroll"));
    assert_eq!(
        causes[0]["titleWords"],
        json!({ "code": "PrivateUpstreamAlert", "values": {} })
    );
    assert_eq!(causes[1]["detail"], json!("relation orders does not exist"));
    assert!(causes[2].get("titleWords").is_none());
    assert!(causes[5].get("titleWords").is_none());

    assert_eq!(
        explanation["impact"],
        json!({
            "tables": [
                { "name": "marts.revenue", "dependents": 1 },
                { "name": "marts.kpis", "dependents": 0 },
            ],
            "dashboards": ["Revenue Board"],
            "services": ["billing-api"],
            "people": ["Revenue Team", "Grace Hopper"],
        })
    );

    // 2. Non-data alert returns `{ "explanation": null }`.
    let non_data = platform
        .ask(
            &owner,
            &format!("/alerts/{plain_alert_id}/explanation"),
            json!({}),
        )
        .await?;
    assert_eq!(non_data, json!({ "explanation": null }));

    // 3. Unknown alert or private alert the caller cannot read returns 400 "Alert not found.".
    let member = platform.member("ProjectMember").await?;
    for id in [Uuid::new_v4(), private_alert_id] {
        let (status, answer) = platform
            .post(&member, &format!("/alerts/{id}/explanation"), json!({}))
            .await?;
        assert_eq!(
            (status, answer),
            (StatusCode::BAD_REQUEST, refused("Alert not found."))
        );
    }

    Ok(())
}

#[tokio::test]
async fn explanation_respects_owned_read_scope_for_tables_pipelines_and_subject() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let (state, severity) = alert_taxonomy(&platform).await?;

    let store_id = Uuid::new_v4();
    let staging_id = Uuid::new_v4();
    let orders_id = Uuid::new_v4();
    let revenue_id = Uuid::new_v4();
    let headcount_id = Uuid::new_v4();
    let exec_id = Uuid::new_v4();
    let salaries_id = Uuid::new_v4();
    let orders_etl = Uuid::new_v4();
    let payroll_sync = Uuid::new_v4();
    let hr_extract = Uuid::new_v4();
    let alert_orders = Uuid::new_v4();
    let alert_headcount = Uuid::new_v4();
    let cause_alert = Uuid::new_v4();
    let hr_service = Uuid::new_v4();
    let sales_service = Uuid::new_v4();
    let hr_team = Uuid::new_v4();
    let sales_team = Uuid::new_v4();
    let sales_user: &'static str = Box::leak(Uuid::new_v4().to_string().into_boxed_str());

    let at_time = "2026-11-04T08:00:00Z";
    let alerted_at = "2026-11-04T09:00:00Z";

    platform
        .run(&[
            &format!(
                r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
                   VALUES ('{sales_user}', 1, 'sales@example.com', 'Sales Reader', 'sales-reader')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
                   VALUES ('{store_id}', 1, '{{project}}', 'Warehouse', 'manual:wh', 'PostgreSQL')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "schemaName", "name")
                   VALUES ('{staging_id}', 1, '{{project}}', '{store_id}', 'staging.orders', 'staging', 'orders'),
                          ('{orders_id}', 1, '{{project}}', '{store_id}', 'public.orders', 'public', 'orders'),
                          ('{revenue_id}', 1, '{{project}}', '{store_id}', 'marts.revenue', 'marts', 'revenue'),
                          ('{salaries_id}', 1, '{{project}}', '{store_id}', 'hr.salaries', 'hr', 'salaries'),
                          ('{headcount_id}', 1, '{{project}}', '{store_id}', 'hr.headcount', 'hr', 'headcount'),
                          ('{exec_id}', 1, '{{project}}', '{store_id}', 'marts.exec', 'marts', 'exec')"#
            ),
            // Sales reader owns staging, orders, revenue and exec (exec is only reachable through
            // unowned hr.headcount); HR's salaries and headcount are not owned by them.
            &format!(
                r#"INSERT INTO "DataAssetOwnerUser" ("_id", "version", "projectId", "userId", "dataAssetId")
                   VALUES ('{}', 1, '{{project}}', '{sales_user}', '{staging_id}'),
                          ('{}', 1, '{{project}}', '{sales_user}', '{orders_id}'),
                          ('{}', 1, '{{project}}', '{sales_user}', '{revenue_id}'),
                          ('{}', 1, '{{project}}', '{sales_user}', '{exec_id}')"#,
                Uuid::new_v4(),
                Uuid::new_v4(),
                Uuid::new_v4(),
                Uuid::new_v4()
            ),
            &format!(
                r#"INSERT INTO "DataPipeline" ("_id", "version", "projectId", "jobNamespace", "jobName", "pipelineKey")
                   VALUES ('{orders_etl}', 1, '{{project}}', 'ns', 'orders_etl', 'ns/orders_etl'),
                          ('{payroll_sync}', 1, '{{project}}', 'ns', 'payroll_sync', 'ns/payroll_sync'),
                          ('{hr_extract}', 1, '{{project}}', 'ns', 'hr_extract', 'ns/hr_extract')"#
            ),
            // Sales reader owns orders_etl and hr_extract (though hr_extract's only edge into
            // orders comes from unowned hr.salaries), and does not own payroll_sync.
            &format!(
                r#"INSERT INTO "DataPipelineOwnerUser" ("_id", "version", "projectId", "userId", "dataPipelineId")
                   VALUES ('{}', 1, '{{project}}', '{sales_user}', '{orders_etl}'),
                          ('{}', 1, '{{project}}', '{sales_user}', '{hr_extract}')"#,
                Uuid::new_v4(),
                Uuid::new_v4()
            ),
            &format!(
                r#"INSERT INTO "DataPipelineRun" ("_id", "version", "projectId", "dataPipelineId", "runId",
                                                  "state", "startedAt", "errorMessage")
                   VALUES ('{}', 1, '{{project}}', '{orders_etl}', 'r1', 'FAIL', '{at_time}', 'connection reset'),
                          ('{}', 1, '{{project}}', '{payroll_sync}', 'r2', 'FAIL', '{at_time}', 'payroll secret error'),
                          ('{}', 1, '{{project}}', '{hr_extract}', 'r3', 'FAIL', '{at_time}', 'permission denied for table salaries')"#,
                Uuid::new_v4(),
                Uuid::new_v4(),
                Uuid::new_v4()
            ),
            &format!(
                r#"INSERT INTO "DataAssetLineage" ("_id", "version", "projectId", "upstreamDataAssetId",
                                                   "downstreamDataAssetId", "dataPipelineId", "edgeKey",
                                                   "firstSeenAt", "lastSeenAt", "source")
                   VALUES ('{}', 1, '{{project}}', '{staging_id}', '{orders_id}', '{orders_etl}',
                           'k1', '{at_time}', '{at_time}', 'Pipeline'),
                          ('{}', 1, '{{project}}', NULL, '{orders_id}', '{payroll_sync}',
                           'k2', '{at_time}', '{at_time}', 'Pipeline'),
                          ('{}', 1, '{{project}}', '{salaries_id}', '{orders_id}', '{hr_extract}',
                           'k3', '{at_time}', '{at_time}', 'Pipeline'),
                          ('{}', 1, '{{project}}', '{orders_id}', '{revenue_id}', NULL,
                           'k4', '{at_time}', '{at_time}', 'Sql'),
                          ('{}', 1, '{{project}}', '{orders_id}', '{headcount_id}', NULL,
                           'k5', '{at_time}', '{at_time}', 'Sql'),
                          ('{}', 1, '{{project}}', '{headcount_id}', '{exec_id}', NULL,
                           'k6', '{at_time}', '{at_time}', 'Sql')"#,
                Uuid::new_v4(),
                Uuid::new_v4(),
                Uuid::new_v4(),
                Uuid::new_v4(),
                Uuid::new_v4(),
                Uuid::new_v4()
            ),
            &format!(
                r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{sales_service}', 1, '{{project}}', 'billing-api', 'billing-api'),
                          ('{hr_service}', 1, '{{project}}', 'hr-portal', 'hr-portal')"#
            ),
            &format!(
                r#"INSERT INTO "DataAssetUsage" ("_id", "version", "projectId", "dataAssetId", "dataStoreId",
                                                 "serviceId", "serviceName", "accessKind", "usageKey",
                                                 "callCount", "errorCount", "firstSeenAt", "lastSeenAt")
                   VALUES ('{}', 1, '{{project}}', '{revenue_id}', '{store_id}', '{sales_service}',
                           'billing-api', 'Read', '{sales_service}:Read', 10, 0, '{at_time}', '{at_time}'),
                          ('{}', 1, '{{project}}', '{headcount_id}', '{store_id}', '{hr_service}',
                           'hr-portal', 'Read', '{hr_service}:Read', 10, 0, '{at_time}', '{at_time}')"#,
                Uuid::new_v4(),
                Uuid::new_v4()
            ),
            &format!(
                r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{sales_team}', 1, '{{project}}', 'Revenue Team', 'revenue-team'),
                          ('{hr_team}', 1, '{{project}}', 'HR Team', 'hr-team')"#
            ),
            &format!(
                r#"INSERT INTO "DataAssetOwnerTeam" ("_id", "version", "projectId", "teamId", "dataAssetId")
                   VALUES ('{}', 1, '{{project}}', '{sales_team}', '{revenue_id}'),
                          ('{}', 1, '{{project}}', '{hr_team}', '{headcount_id}')"#,
                Uuid::new_v4(),
                Uuid::new_v4()
            ),
            &format!(
                r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "alertNumberWithPrefix",
                                        "currentAlertStateId", "alertSeverityId", "createdAt")
                   VALUES ('{cause_alert}', 1, '{{project}}', 'warehouse load failed', 'ALT-3',
                           '{state}', '{severity}', '{at_time}'),
                          ('{alert_orders}', 1, '{{project}}', 'orders is late', 'ALT-4',
                           '{state}', '{severity}', '{alerted_at}'),
                          ('{alert_headcount}', 1, '{{project}}', 'headcount is late', 'ALT-5',
                           '{state}', '{severity}', '{alerted_at}')"#
            ),
            &format!(
                r#"INSERT INTO "DataAlert" ("_id", "version", "projectId", "alertId", "dataAssetId", "causeAlertId")
                   VALUES ('{}', 1, '{{project}}', '{alert_orders}', '{orders_id}', NULL),
                          ('{}', 1, '{{project}}', '{alert_headcount}', '{headcount_id}', '{cause_alert}')"#,
                Uuid::new_v4(),
                Uuid::new_v4()
            ),
        ])
        .await?;

    // Register the project and verify a ProjectOwner sees every table and pipeline.
    let owner = platform.member("ProjectOwner").await?;
    let owner_explanation = platform
        .ask(
            &owner,
            &format!("/alerts/{alert_orders}/explanation"),
            json!({}),
        )
        .await?;
    assert_eq!(
        owner_explanation["explanation"]["causes"]
            .as_array()
            .map(Vec::len),
        Some(3)
    );
    assert_eq!(
        owner_explanation["explanation"]["impact"]["tables"],
        json!([
            { "name": "hr.headcount", "dependents": 1 },
            { "name": "marts.exec", "dependents": 0 },
            { "name": "marts.revenue", "dependents": 0 },
        ])
    );

    // Caller limited to owned records in Data Observability, with project-wide ReadAlert.
    resolver().set_user_tenant_permissions(
        sales_user,
        platform.project,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ReadAlert"),
                UserPermission {
                    scope: Some(PermissionScope::Owned),
                    ..UserPermission::allow("DataObservabilityViewer")
                },
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let sales_caller = vec![
        ("authorization", bearer(sales_user)),
        ("tenantid", platform.project),
    ];

    // 1. Alert on readable `public.orders`: only Sales pipelines/tables appear; HR pipelines,
    // HR tables, marts.exec (reachable only through hr.headcount), hr-portal and HR Team are hidden.
    let orders_explanation = platform
        .ask(
            &sales_caller,
            &format!("/alerts/{alert_orders}/explanation"),
            json!({}),
        )
        .await?;
    let serialized = orders_explanation.to_string();
    for forbidden in [
        "payroll_sync",
        "hr_extract",
        "payroll secret",
        "salaries",
        "hr.headcount",
        "marts.exec",
        "hr-portal",
        "HR Team",
    ] {
        assert!(
            !serialized.contains(forbidden),
            "leaked {forbidden} in {serialized}"
        );
    }
    assert_eq!(
        orders_explanation["explanation"]["causes"],
        json!([{
            "kind": "Failed Run",
            "title": "orders_etl failed",
            "titleWords": { "code": "PipelineFailed", "values": { "pipeline": "orders_etl" } },
            "detail": "connection reset",
            "at": "2026-11-04T08:00:00.000Z",
        }])
    );
    assert_eq!(
        orders_explanation["explanation"]["impact"],
        json!({
            "tables": [{ "name": "marts.revenue", "dependents": 0 }],
            "dashboards": [],
            "services": ["billing-api"],
            "people": ["Revenue Team", "Sales Reader"],
        })
    );

    // 2. Alert on unreadable `hr.headcount`: explained by its upstream alert alone, empty impact.
    let headcount_explanation = platform
        .ask(
            &sales_caller,
            &format!("/alerts/{alert_headcount}/explanation"),
            json!({}),
        )
        .await?;
    assert_eq!(
        headcount_explanation["explanation"],
        json!({
            "causes": [{
                "kind": "Upstream Alert",
                "title": "ALT-3 warehouse load failed",
                "at": "2026-11-04T08:00:00.000Z",
            }],
            "impact": {
                "tables": [],
                "dashboards": [],
                "services": [],
                "people": [],
            },
            "feedback": null,
            "isCauseConfirmed": null,
        })
    );

    Ok(())
}
