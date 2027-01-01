//! What Data Observability's own pages show and change follows the permission their reader has for
//! each record they name: the telemetry of the services that write a table, the records a likely
//! cause names, and the databases, buckets and database servers of the project. Asked with both
//! kinds of limit: grants limited to labels, and grants limited to what their holder owns.

use crate::common::TestResult;
use crate::support::{refused, Caller, Limit, Platform};
use axum::http::StatusCode;
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::data_observability::alert_explanation::read_alert_explanation;
use ou_domain_platform::data_observability::read_scope::ReadScope;
use ou_domain_platform::state::{CallerPrincipal, CredentialKind};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

const OUT_OF_REACH: &str = "Removing or deleting this database takes every one of its tables with it, and your permission does not reach all of them. Ask someone whose permission does.";

/// Each of the texts `key` holds in the rows of `list`, sorted.
fn texts(list: &Value, key: &str) -> Vec<String> {
    let mut texts: Vec<String> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row[key].as_str())
        .map(str::to_string)
        .collect();
    texts.sort();
    texts
}

async fn error_log(
    clickhouse: &ClickHouseClient,
    project: &str,
    service: Uuid,
    body: &str,
    at: DateTime<Utc>,
) -> TestResult {
    let row = json!({
        "projectId": project,
        "primaryEntityId": service.to_string(),
        "primaryEntityType": "OpenTelemetry",
        "time": format_clickhouse_datetime64(at),
        "timeUnixNano": u64::try_from(at.timestamp_nanos_opt().unwrap_or(0))?,
        "severityText": "ERROR",
        "severityNumber": 17,
        "attributes": {},
        "body": body,
        "retentionDate": format_clickhouse_datetime(at + Duration::days(15)),
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(at),
    });
    clickhouse
        .insert_json_each_row_bytes("LogItemV3Local", format!("{row}\n").as_bytes())
        .await?;
    Ok(())
}

#[tokio::test]
async fn errors_naming_a_table_are_of_the_services_whose_telemetry_the_reader_may_read(
) -> TestResult {
    let Some((_database, clickhouse)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    let Some(platform) = Platform::start(Some(clickhouse.clone())).await? else {
        return Ok(());
    };
    let production = platform.label().await?;
    let [store, orders, checkout, payroll] = [(); 4].map(|()| Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
                   VALUES ('{store}', 1, '{{project}}', 'Shop', 'manual:1', 'PostgreSQL')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "name")
                   VALUES ('{orders}', 1, '{{project}}', '{store}', 'public.orders', 'orders')"#
            ),
            &format!(
                r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{checkout}', 1, '{{project}}', 'checkout', 'checkout'),
                          ('{payroll}', 1, '{{project}}', 'payroll', 'payroll')"#
            ),
            &format!(
                r#"INSERT INTO "ServiceLabel" ("serviceId", "labelId")
                   VALUES ('{checkout}', '{production}')"#
            ),
            &format!(
                r#"INSERT INTO "DataAssetUsage" ("version", "projectId", "dataAssetId", "dataStoreId",
                                                 "serviceId", "serviceName", "accessKind", "usageKey",
                                                 "callCount", "errorCount", "firstSeenAt", "lastSeenAt")
                   VALUES (1, '{{project}}', '{orders}', '{store}', '{checkout}', 'checkout', 'Write',
                           'a', 1, 0, now(), now()),
                          (1, '{{project}}', '{orders}', '{store}', '{payroll}', 'payroll', 'Write',
                           'b', 1, 0, now(), now())"#
            ),
            &format!(
                r#"INSERT INTO "TelemetryException" ("version", "projectId", "primaryEntityId", "message",
                                                     "exceptionType", "occuranceCount", "lastSeenAt")
                   VALUES (1, '{{project}}', '{checkout}', 'insert into orders failed', 'PgError', 4, now()),
                          (1, '{{project}}', '{payroll}', 'bonus of orders is missing', 'Missing', 2, now())"#
            ),
        ])
        .await?;
    let at = Utc::now() - Duration::hours(1);
    for (service, body) in [
        (checkout, "orders is locked"),
        (payroll, "salary run waits for orders"),
    ] {
        error_log(&clickhouse, platform.project, service, body, at).await?;
    }

    let every = || vec!["checkout".to_string(), "payroll".to_string()];
    let one = || vec!["checkout".to_string()];
    let none = Vec::<String>::new;
    let tables = ("DataObservabilityViewer", Limit::Project);
    for (grants, exceptions, logs, left_out) in [
        (vec![("ProjectMember", Limit::Project)], every(), every(), 0),
        (vec![tables], none(), none(), 2),
        (
            vec![tables, ("TelemetryViewer", Limit::Label(production))],
            one(),
            one(),
            1,
        ),
        (
            vec![tables, ("ReadTelemetryException", Limit::Project)],
            every(),
            none(),
            2,
        ),
    ] {
        let (reader, _) = platform.limited_member(&grants).await?;
        let errors = platform
            .ask(&reader, "/tables/errors", json!({ "dataAssetId": orders }))
            .await?;
        assert_eq!(
            (
                texts(&errors["exceptions"], "serviceName"),
                texts(&errors["logs"], "serviceName"),
                errors["servicesLeftOut"].as_u64(),
            ),
            (exceptions, logs, Some(left_out)),
            "{errors}"
        );
        // The table's own usage names the services that write it.
        assert_eq!(errors["services"].as_array().map(Vec::len), Some(2));
    }
    Ok(())
}

/// A data alert whose likely causes name an alert, an exception, a change of a service and a
/// database server.
struct AlertedTable {
    alert: Uuid,
    /// Carried by the alert, not by the one upstream of it.
    label: Uuid,
    /// An alert about the whole database: no table and no pipeline.
    database_alert: Uuid,
}

async fn alerted_table(
    platform: &Platform,
    clickhouse: &ClickHouseClient,
) -> TestResult<AlertedTable> {
    let label = platform.label().await?;
    let [state, severity, server, store, orders, service] = [(); 6].map(|()| Uuid::new_v4());
    let [alert, upstream, database_alert] = [(); 3].map(|()| Uuid::new_v4());
    let alerted_at = "2026-11-04T09:00:00Z";
    let before = "2026-11-04T08:00:00Z";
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
            &format!(
                r#"INSERT INTO "DatabaseServer" ("_id", "version", "projectId", "name", "slug",
                                                 "databaseIdentifier", "dbSystem", "engineHealth", "engineReadingsAt")
                   VALUES ('{server}', 1, '{{project}}', 'pg-main', 'pg-main', 'pg-main:5432',
                           'postgresql', 'degraded', '{before}')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                            "tableHealthStatus", "tableHealthMessage", "tableHealthCollectedAt",
                                            "databaseServerId")
                   VALUES ('{store}', 1, '{{project}}', 'orders-db', 'manual:1', 'PostgreSQL', 'Failed',
                           'password authentication failed', '{before}', '{server}')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "name")
                   VALUES ('{orders}', 1, '{{project}}', '{store}', 'public.orders', 'orders')"#
            ),
            &format!(
                r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{service}', 1, '{{project}}', 'orders-api', 'orders-api')"#
            ),
            &format!(
                r#"INSERT INTO "DataAssetUsage" ("version", "projectId", "dataAssetId", "dataStoreId",
                                                 "serviceId", "serviceName", "accessKind", "usageKey",
                                                 "callCount", "errorCount", "firstSeenAt", "lastSeenAt")
                   VALUES (1, '{{project}}', '{orders}', '{store}', '{service}', 'orders-api', 'Write',
                           'a', 120, 3, '{before}', '{before}')"#
            ),
            &format!(
                r#"INSERT INTO "TelemetryException" ("version", "projectId", "primaryEntityId", "message",
                                                     "exceptionType", "occuranceCount", "lastSeenAt")
                   VALUES (1, '{{project}}', '{service}', 'duplicate key in orders', 'PSQLException', 12, '{before}'),
                          (1, '{{project}}', '{service}', 'orders is locked', 'LockError', 2, '{before}')"#
            ),
            &format!(
                r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "alertNumberWithPrefix",
                                        "currentAlertStateId", "alertSeverityId", "createdAt")
                   VALUES ('{upstream}', 1, '{{project}}', 'Export is late', 'ALT-3', '{state}', '{severity}', '{before}'),
                          ('{alert}', 1, '{{project}}', 'orders is late', 'ALT-4', '{state}', '{severity}', '{alerted_at}'),
                          ('{database_alert}', 1, '{{project}}', 'orders-db is unread', 'ALT-5', '{state}', '{severity}', '{alerted_at}')"#
            ),
            &format!(
                r#"INSERT INTO "AlertLabel" ("alertId", "labelId")
                   VALUES ('{alert}', '{label}'), ('{database_alert}', '{label}')"#
            ),
            &format!(
                r#"INSERT INTO "DataAlert" ("version", "projectId", "alertId", "dataAssetId", "dataStoreId", "causeAlertId")
                   VALUES (1, '{{project}}', '{alert}', '{orders}', '{store}', '{upstream}'),
                          (1, '{{project}}', '{database_alert}', NULL, '{store}', NULL)"#
            ),
        ])
        .await?;
    let changed_at = Utc::now();
    let deployed_at = DateTime::parse_from_rfc3339("2026-11-04T07:30:00Z")?.with_timezone(&Utc);
    let change = json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": platform.project,
        "primaryEntityId": service.to_string(),
        "primaryEntityType": "Service",
        "time": format_clickhouse_datetime64(deployed_at),
        "eventType": "deployment",
        "title": "v1.4.2 went out",
        "description": null,
        "attributes": {},
        "attributeKeys": [],
        "retentionDate": format_clickhouse_datetime(changed_at + Duration::days(30)),
        "createdAt": format_clickhouse_datetime(changed_at),
    });
    clickhouse
        .insert_json_each_row_bytes("ChangeEventV1Local", format!("{change}\n").as_bytes())
        .await?;
    Ok(AlertedTable {
        alert,
        label,
        database_alert,
    })
}

/// Each cause's kind, title and detail.
fn told(causes: &Value) -> Vec<(String, String, Option<String>)> {
    let text = |value: &Value| value.as_str().map(str::to_string);
    causes
        .as_array()
        .into_iter()
        .flatten()
        .map(|cause| {
            (
                text(&cause["kind"]).unwrap_or_default(),
                text(&cause["title"]).unwrap_or_default(),
                text(&cause["detail"]),
            )
        })
        .collect()
}

const UPSTREAM: (&str, &str, Option<&str>) = ("Upstream Alert", "ALT-3 Export is late", None);
const DEPLOY: (&str, &str, Option<&str>) = ("Deploy", "orders-api: v1.4.2 went out", None);
const DUPLICATE: (&str, &str, Option<&str>) = (
    "Failing Writes",
    "orders-api keeps raising PSQLException naming this table",
    Some("duplicate key in orders"),
);
const LOCKED: (&str, &str, Option<&str>) = (
    "Failing Writes",
    "orders-api keeps raising LockError naming this table",
    Some("orders is locked"),
);
const WRITES: (&str, &str, Option<&str>) =
    ("Failing Writes", "orders-api: 3 of 120 writes failed", None);
const UNREADABLE: (&str, &str, Option<&str>) = (
    "Database",
    "orders-db could not be read",
    Some("password authentication failed"),
);
const DEGRADED: (&str, &str, Option<&str>) = ("Database", "pg-main is degraded", None);
/// The causes a reader may not open, in general words.
const SOME_UPSTREAM: (&str, &str, Option<&str>) = ("Upstream Alert", "An alert upstream", None);
const SOME_CHANGE: (&str, &str, Option<&str>) = (
    "Deploy",
    "A change to a service that writes this table",
    None,
);
const SOME_ERROR: (&str, &str, Option<&str>) = (
    "Failing Writes",
    "A service keeps raising an error naming this table",
    None,
);
const SOME_SERVER: (&str, &str, Option<&str>) =
    ("Database", "The database server is degraded", None);

/// `causes` in an order of their own: two of a kind stand by their time, and one told in general
/// words has none.
fn sorted(causes: &[(&str, &str, Option<&str>)]) -> Vec<(String, String, Option<String>)> {
    let mut causes: Vec<_> = causes
        .iter()
        .map(|(kind, title, detail)| {
            (
                (*kind).to_string(),
                (*title).to_string(),
                detail.map(str::to_string),
            )
        })
        .collect();
    causes.sort();
    causes
}

#[tokio::test]
async fn a_cause_names_a_record_only_to_who_may_read_it() -> TestResult {
    let Some((_database, clickhouse)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    let Some(platform) = Platform::start(Some(clickhouse.clone())).await? else {
        return Ok(());
    };
    let table = alerted_table(&platform, &clickhouse).await?;
    let path = format!("/alerts/{}/explanation", table.alert);
    let viewer = ("DataObservabilityViewer", Limit::Project);
    let this_alert = ("ReadAlert", Limit::Label(table.label));
    for (grants, causes) in [
        (
            vec![viewer, this_alert],
            sorted(&[
                SOME_UPSTREAM,
                SOME_CHANGE,
                SOME_ERROR,
                WRITES,
                UNREADABLE,
                SOME_SERVER,
            ]),
        ),
        (
            vec![viewer, ("ReadAlert", Limit::Project)],
            sorted(&[
                UPSTREAM,
                SOME_CHANGE,
                SOME_ERROR,
                WRITES,
                UNREADABLE,
                SOME_SERVER,
            ]),
        ),
        (
            vec![viewer, this_alert, ("TelemetryViewer", Limit::Project)],
            sorted(&[
                SOME_UPSTREAM,
                DEPLOY,
                DUPLICATE,
                LOCKED,
                WRITES,
                UNREADABLE,
                SOME_SERVER,
            ]),
        ),
        (
            vec![viewer, this_alert, ("ReadDatabaseServer", Limit::Project)],
            sorted(&[
                SOME_UPSTREAM,
                SOME_CHANGE,
                SOME_ERROR,
                WRITES,
                UNREADABLE,
                DEGRADED,
            ]),
        ),
        (
            vec![("ProjectOwner", Limit::Project)],
            sorted(&[
                UPSTREAM, DEPLOY, DUPLICATE, LOCKED, WRITES, UNREADABLE, DEGRADED,
            ]),
        ),
    ] {
        let (reader, _) = platform.limited_member(&grants).await?;
        let answer = platform.ask(&reader, &path, json!({})).await?;
        let mut told = told(&answer["explanation"]["causes"]);
        told.sort();
        assert_eq!(told, causes, "{answer}");
        // What is told in general words has no time either.
        for cause in answer["explanation"]["causes"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let is_general = cause["titleWords"]["values"] == json!({});
            assert_eq!(cause.get("at").is_none(), is_general, "{cause}");
        }
    }

    // The database of an alert about all of it, to a reader of no table it holds.
    let (owner_of_none, _) = platform
        .limited_member(&[("DataObservabilityViewer", Limit::Owned), this_alert])
        .await?;
    let answer = platform
        .ask(
            &owner_of_none,
            &format!("/alerts/{}/explanation", table.database_alert),
            json!({}),
        )
        .await?;
    let mut causes = told(&answer["explanation"]["causes"]);
    causes.sort();
    assert_eq!(
        causes,
        sorted(&[
            ("Database", "The database could not be read", None),
            SOME_SERVER
        ])
    );
    Ok(())
}

#[tokio::test]
async fn oneuptime_itself_reads_every_cause_as_it_is() -> TestResult {
    let Some((_database, clickhouse)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    let Some(platform) = Platform::start(Some(clickhouse.clone())).await? else {
        return Ok(());
    };
    let table = alerted_table(&platform, &clickhouse).await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(platform.pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let project = Uuid::parse_str(platform.project)?;
    let props = InteractionProps::root();
    let oneuptime = CallerPrincipal {
        kind: CredentialKind::MasterApiKey,
        user_id: None,
        user_name: None,
        project_id: Some(platform.project.to_string()),
        permissions: HashSet::new(),
        project_wide_permissions: HashSet::new(),
        blocked_permissions: HashSet::new(),
        label_blocked_permissions: HashSet::new(),
        is_master_admin: true,
        is_project_member: true,
        is_read_only: false,
    };
    let scope = ReadScope::of(&service, project, &props, &oneuptime)?;
    let explanation = read_alert_explanation(
        &service,
        &platform.pool,
        Some(&clickhouse),
        &scope,
        table.alert,
        Utc::now(),
    )
    .await?
    .ok_or("an explanation")?;
    let mut causes = told(&explanation.to_json()["causes"]);
    causes.sort();
    assert_eq!(
        causes,
        sorted(&[UPSTREAM, DEPLOY, DUPLICATE, LOCKED, WRITES, UNREADABLE, DEGRADED])
    );
    Ok(())
}

/// What one of the two sides of the project holds: the side the callers below reach, and the
/// other.
#[derive(Clone, Copy)]
struct Side {
    database: Uuid,
    second_database: Uuid,
    bucket: Uuid,
    seen: Uuid,
    table: Uuid,
}

struct TwoSides {
    label: Uuid,
    reached: Side,
    other: Side,
    server_of_reached: Uuid,
    own_server: Uuid,
    other_server: Uuid,
}

/// Two sides of a project, alike but for the label on the databases of the first.
async fn two_sides(platform: &Platform) -> TestResult<TwoSides> {
    let label = platform.label().await?;
    let [server_of_reached, own_server, other_server] = [(); 3].map(|()| Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DatabaseServer" ("_id", "version", "projectId", "name", "slug",
                                                 "databaseIdentifier", "dbSystem")
                   VALUES ('{server_of_reached}', 1, '{{project}}', 'pg-reached', 'a', 'a', 'postgresql'),
                          ('{own_server}', 1, '{{project}}', 'pg-own', 'b', 'b', 'postgresql'),
                          ('{other_server}', 1, '{{project}}', 'pg-other', 'c', 'c', 'postgresql')"#
            ),
            &format!(
                r#"INSERT INTO "DatabaseServerLabel" ("databaseServerId", "labelId")
                   VALUES ('{own_server}', '{label}')"#
            ),
            &format!(
                r#"INSERT INTO "ResourceAiAgent" ("version", "projectId", "resourceType", "resourceId",
                                                  "agentVersion", "connectionStatus", "lastAliveAt")
                   VALUES (1, '{{project}}', 'DatabaseServer', '{server_of_reached}', '18.8.0', 'connected', now()),
                          (1, '{{project}}', 'DatabaseServer', '{own_server}', '18.8.0', 'connected', now()),
                          (1, '{{project}}', 'DatabaseServer', '{other_server}', '18.8.0', 'connected', now())"#
            ),
        ])
        .await?;
    let mut sides = Vec::new();
    for (name, server, cost) in [
        ("reached", server_of_reached, 5),
        ("other", other_server, 50),
    ] {
        let [database, second_database, bucket, seen, table] = [(); 5].map(|()| Uuid::new_v4());
        platform
            .run(&[
                &format!(
                    r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                                "connectionString", "discoveredFrom", "databaseServerId",
                                                "isTableHealthEnabled", "isContentScanEnabled")
                       VALUES ('{database}', 1, '{{project}}', '{name}', '{name}:1', 'PostgreSQL', 'kept',
                               'Manual', '{server}', true, false),
                              ('{second_database}', 1, '{{project}}', '{name} two', '{name}:2', 'PostgreSQL',
                               'kept', 'Manual', NULL, true, false),
                              ('{bucket}', 1, '{{project}}', '{name} exports', '{name}:3', 'AWS S3 Bucket',
                               NULL, 'Cloud inventory', NULL, false, true),
                              ('{seen}', 1, '{{project}}', '{name} seen', '{name}:4', 'PostgreSQL', NULL,
                               'Service map', NULL, false, true)"#
                ),
                &format!(
                    r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey",
                                                "name", "writeCredits")
                       VALUES ('{table}', 1, '{{project}}', '{database}', '{name}.orders', 'orders', {cost}),
                              (gen_random_uuid(), 1, '{{project}}', '{second_database}', 'a', 'a', NULL),
                              (gen_random_uuid(), 1, '{{project}}', '{bucket}', 'daily/', 'daily/', NULL),
                              (gen_random_uuid(), 1, '{{project}}', '{seen}', 'b', 'b', NULL)"#
                ),
            ])
            .await?;
        sides.push(Side {
            database,
            second_database,
            bucket,
            seen,
            table,
        });
    }
    let (reached, other) = (sides[0], sides[1]);
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId")
               VALUES ('{}', '{label}'), ('{}', '{label}'), ('{}', '{label}'), ('{}', '{label}')"#,
            reached.database, reached.second_database, reached.bucket, reached.seen
        )])
        .await?;
    Ok(TwoSides {
        label,
        reached,
        other,
        server_of_reached,
        own_server,
        other_server,
    })
}

/// The two callers whose role to manage Data Observability is limited: to the label of the first
/// side, and to what they own, which is the tables of that side.
async fn limited_callers(
    platform: &Platform,
    sides: &TwoSides,
) -> TestResult<[(&'static str, Caller); 2]> {
    let of = |limit: Limit| {
        [
            ("DataObservabilityAdmin", limit),
            ("ReadDatabaseServer", limit),
        ]
    };
    let (by_label, _) = platform
        .limited_member(&of(Limit::Label(sides.label)))
        .await?;
    let (by_owner, owner) = platform.limited_member(&of(Limit::Owned)).await?;
    let Side {
        database,
        second_database,
        bucket,
        seen,
        ..
    } = sides.reached;
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataAssetOwnerUser" ("version", "projectId", "userId", "dataAssetId")
                   SELECT 1, '{{project}}', '{owner}', "_id" FROM "DataAsset"
                   WHERE "dataStoreId" IN ('{database}', '{second_database}', '{bucket}', '{seen}')"#
            ),
            &format!(
                r#"INSERT INTO "DatabaseServerOwnerUser" ("version", "projectId", "userId", "databaseServerId")
                   VALUES (1, '{{project}}', '{owner}', '{}')"#,
                sides.own_server
            ),
        ])
        .await?;
    Ok([("a label", by_label), ("what they own", by_owner)])
}

#[tokio::test]
async fn each_list_names_what_its_reader_reaches() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let sides = two_sides(&platform).await?;
    let ada = platform.member("DataObservabilityAdmin").await?;
    // Each list: its path, where it stands in the answer, and what names a row of it.
    let lists = [
        ("/stores", "stores", "name"),
        ("/storage-paths", "stores", "name"),
        ("/stores/suggestions", "suggestions", "name"),
        ("/database-agents", "agents", "name"),
        ("/spend/summary", "topTables", "table"),
    ];
    let mut every = Vec::new();
    for (path, list, name) in lists {
        let answer = platform.ask(&ada, path, json!({})).await?;
        every.push(texts(&answer[list], name));
    }
    assert_eq!(
        every,
        [
            vec!["other", "other two", "reached", "reached two"],
            vec!["other exports", "reached exports"],
            vec!["other seen", "reached seen"],
            vec!["pg-other", "pg-own", "pg-reached"],
            vec!["other.orders", "reached.orders"],
        ]
    );
    for (limit, caller) in limited_callers(&platform, &sides).await? {
        let mut named = Vec::new();
        for (path, list, name) in lists {
            let answer = platform.ask(&caller, path, json!({})).await?;
            named.push(texts(&answer[list], name));
        }
        assert_eq!(
            named,
            [
                vec!["reached", "reached two"],
                vec!["reached exports"],
                vec!["reached seen"],
                vec!["pg-own", "pg-reached"],
                vec!["reached.orders"],
            ],
            "limited to {limit}"
        );
        // A page of the buckets holds and counts only those.
        let page = platform
            .ask(&caller, "/storage-paths", json!({ "limit": 1 }))
            .await?;
        assert_eq!(texts(&page["stores"], "name"), ["reached exports"]);
        assert_eq!(page["count"], 1, "limited to {limit}");
    }
    Ok(())
}

/// A pipeline has no labels, so a role limited to one is told of each that needs someone, and a role
/// limited to what its holder owns of theirs. No role reads why a breaker stopped a pipeline, since
/// that names tables: it is told to each of them, about the tables they reach.
#[tokio::test]
async fn a_limited_role_is_told_of_the_pipelines_it_reaches() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let sides = two_sides(&platform).await?;
    let viewer = async |limit| {
        platform
            .limited_member(&[("DataObservabilityViewer", limit)])
            .await
    };
    let (by_owner, owner) = viewer(Limit::Owned).await?;
    let stopped = Uuid::new_v4();
    let reasons = json!([
        { "kind": "Table Late", "table": "other.orders", "dataAssetId": sides.other.table,
          "lateBySeconds": 7_200 },
        { "kind": "Table Late", "table": "reached.orders", "dataAssetId": sides.reached.table,
          "lateBySeconds": 7_200 },
    ]);
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataPipeline" ("_id", "version", "projectId", "jobNamespace", "jobName",
                                               "pipelineKey", "lastRunState", "lastRunStartedAt",
                                               "circuitBreakerStoppedAt", "circuitBreakerReasons")
                   VALUES ('{stopped}', 1, '{{project}}', 'airflow', 'load_orders', 'airflow/load_orders',
                           'COMPLETE', now() - interval '3 hours', now() - interval '2 hours', '{reasons}'),
                          (gen_random_uuid(), 1, '{{project}}', 'airflow', 'load_refunds', 'airflow/load_refunds',
                           'FAIL', now() - interval '1 hour', NULL, NULL)"#
            ),
            &format!(
                r#"INSERT INTO "DataPipelineOwnerUser" ("version", "projectId", "userId", "dataPipelineId")
                   VALUES (1, '{{project}}', '{owner}', '{stopped}')"#
            ),
            &format!(
                r#"INSERT INTO "DataAssetOwnerUser" ("version", "projectId", "userId", "dataAssetId")
                   VALUES (1, '{{project}}', '{owner}', '{}')"#,
                sides.reached.table
            ),
        ])
        .await?;
    let every = "other.orders is late by 2\u{a0}hours. 1 more reason.";
    let reached = "reached.orders is late by 2\u{a0}hours.";
    let (everything, _) = viewer(Limit::Project).await?;
    let (by_label, _) = viewer(Limit::Label(sides.label)).await?;
    let both = ["load_orders", "load_refunds"];
    for (limit, caller, pipelines, why) in [
        ("nothing", everything, &both[..], every),
        ("a label", by_label, &both, reached),
        ("what they own", by_owner, &both[..1], reached),
    ] {
        let items = json!(platform.told(&caller).await?);
        assert_eq!(texts(&items, "name"), pipelines, "limited to {limit}");
        assert_eq!(texts(&items, "message"), [why], "limited to {limit}");
    }
    Ok(())
}

/// A comparison of two tables belongs to the databases of both, and a data product to the monitor
/// that watches it: a role limited to a label is told of those the label reaches, and of those that
/// name no record with labels, as the lists of them are read.
#[tokio::test]
async fn a_limited_role_is_told_of_the_comparisons_and_data_products_it_reaches() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let sides = two_sides(&platform).await?;
    let [reached, other] = [sides.reached, sides.other].map(|side| format!("'{}'", side.table));
    let [status, labelled, unlabelled] = [(); 3].map(|()| Uuid::new_v4());
    let comparison = |name: &str, source: &str, target: &str| {
        format!(
            r#"INSERT INTO "DataReconciliation" ("version", "projectId", "name", "sourceDataAssetId",
                                                 "targetDataAssetId", "sourceMeasure", "targetMeasure",
                                                 "tolerance", "toleranceType", "status", "statusChangedAt")
               VALUES (1, '{{project}}', '{name}', {source}, {target}, '{{}}', '{{}}', 1, 'Percent',
                       'Drifted', now())"#
        )
    };
    platform
        .run(&[
            &comparison("compares both", &reached, &other),
            &comparison("compares no table", "NULL", "NULL"),
            &comparison("compares the other", &other, &other),
            &comparison("compares the reached", &reached, "NULL"),
            &format!(
                r##"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color",
                                                 "priority")
                    VALUES ('{status}', 1, '{{project}}', 'Operational', 'operational', '#00ff00', 1)"##
            ),
            &format!(
                r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
                                          "currentMonitorStatusId")
                   VALUES ('{labelled}', 1, '{{project}}', 'Labelled', 'labelled', 'Manual', '{status}'),
                          ('{unlabelled}', 1, '{{project}}', 'Unlabelled', 'unlabelled', 'Manual', '{status}')"#
            ),
            &format!(
                r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ('{labelled}', '{}')"#,
                sides.label
            ),
            &format!(
                r#"INSERT INTO "DataProduct" ("version", "projectId", "name", "monitorId", "status",
                                              "statusChangedAt")
                   VALUES (1, '{{project}}', 'product of no monitor', NULL, 'Late', now()),
                          (1, '{{project}}', 'product of the other', '{unlabelled}', 'Late', now()),
                          (1, '{{project}}', 'product of the reached', '{labelled}', 'Late', now())"#
            ),
        ])
        .await?;
    let every = [
        "compares both",
        "compares no table",
        "compares the other",
        "compares the reached",
        "product of no monitor",
        "product of the other",
        "product of the reached",
    ];
    for (limit, names) in [
        (Limit::Project, every.to_vec()),
        (
            Limit::Label(sides.label),
            every
                .into_iter()
                .filter(|name| !name.ends_with("the other"))
                .collect(),
        ),
    ] {
        let (caller, _) = platform
            .limited_member(&[("DataObservabilityViewer", limit)])
            .await?;
        assert_eq!(texts(&json!(platform.told(&caller).await?), "name"), names);
    }
    Ok(())
}

/// At most 20 late tables that AI apps read are told of: a limited role is told of 20 it reaches, not
/// of what it reaches among the first 20 of the project.
#[tokio::test]
async fn a_limited_role_is_told_of_the_late_tables_of_ai_apps_it_reaches() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let sides = two_sides(&platform).await?;
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataAsset" ("version", "projectId", "dataStoreId", "assetKey", "name", "lateAt")
                   SELECT 1, '{{project}}', '{}', 'late_' || n, 'late_' || n, now() - interval '1 hour'
                   FROM generate_series(1, 25) AS n"#,
                sides.other.database
            ),
            &format!(
                r#"UPDATE "DataAsset" SET "lateAt" = now() - interval '1 hour' WHERE "_id" = '{}'"#,
                sides.reached.table
            ),
            r#"INSERT INTO "Service" ("version", "projectId", "name", "slug")
               VALUES (1, '{project}', 'assistant', 'assistant')"#,
            // The app has read those of the other side since.
            r#"INSERT INTO "DataAssetUsage" ("version", "projectId", "dataAssetId", "dataStoreId", "serviceId",
                                             "serviceName", "accessKind", "usageKey", "firstSeenAt",
                                             "lastSeenAt", "isAiApp", "createdAt")
               SELECT 1, late."projectId", late."_id", late."dataStoreId", app."_id", app."name", 'Read', 'r',
                      now(), now(), true,
                      CASE WHEN late."name" = 'orders' THEN now() - interval '1 day' ELSE now() END
               FROM "DataAsset" late, "Service" app WHERE late."lateAt" IS NOT NULL"#,
        ])
        .await?;
    let ada = platform.member("DataObservabilityViewer").await?;
    let late = platform.ask(&ada, "/tables/ai-apps", json!({})).await?;
    assert_eq!(texts(&late["tables"], "table").len(), 20);
    for (limit, caller) in limited_callers(&platform, &sides).await? {
        let late = platform.ask(&caller, "/tables/ai-apps", json!({})).await?;
        assert_eq!(
            texts(&late["tables"], "table"),
            ["orders"],
            "limited to {limit}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_limited_role_changes_only_the_databases_it_reaches() -> TestResult {
    let Some((_database, clickhouse)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    for limit in 0..2 {
        let Some(platform) = Platform::start(Some(clickhouse.clone())).await? else {
            return Ok(());
        };
        let sides = two_sides(&platform).await?;
        let (limited_to, caller) = limited_callers(&platform, &sides).await?[limit].clone();
        let actions = |side: Side| {
            let store = |id: Uuid, action: &str| format!("/stores/{id}/{action}");
            [
                (store(side.database, "settings"), json!({})),
                (store(side.database, "update"), json!({ "name": "Orders" })),
                (store(side.database, "watch"), json!({ "isWatched": false })),
                (store(side.database, "collect-now"), json!({})),
                (
                    format!("/storage-paths/{}", side.bucket),
                    json!({ "watchedPaths": "raw" }),
                ),
                (
                    "/stores/connect".to_string(),
                    json!({
                        "name": "Seen", "kind": "PostgreSQL", "dataStoreId": side.seen,
                        "connectionString": "postgres://ro:pw@db.example.com:5432/shop",
                    }),
                ),
                (store(side.database, "remove"), json!({})),
                (store(side.second_database, "delete"), json!({})),
            ]
        };
        // For any other database the answer is that of one the project does not have.
        let unknown = Uuid::new_v4();
        let unknown = Side {
            database: unknown,
            second_database: unknown,
            bucket: unknown,
            seen: unknown,
            table: unknown,
        };
        let kept = r#"SELECT "_id", "name", "isTableHealthEnabled", "watchedPaths", "connectionString",
                             "tableHealthRemovedAt", "nextTableHealthCollectionAt", "deletedAt"
                      FROM "DataStore" WHERE "name" LIKE 'other%' ORDER BY "name""#;
        let before = platform.read(kept).await?;
        for ((path, body), (no_such, _)) in actions(sides.other).into_iter().zip(actions(unknown)) {
            let not_reached = platform.post(&caller, &path, body.clone()).await?;
            let body = if path == "/stores/connect" {
                actions(unknown)[5].1.clone()
            } else {
                body
            };
            assert_eq!(
                not_reached,
                platform.post(&caller, &no_such, body).await?,
                "{path}, limited to {limited_to}"
            );
            assert_eq!(not_reached.0, StatusCode::BAD_REQUEST, "{path}");
        }
        assert_eq!(platform.read(kept).await?, before);

        for (path, body) in actions(sides.reached) {
            platform
                .ask(&caller, &path, body)
                .await
                .map_err(|error| format!("limited to {limited_to}: {error}"))?;
        }
        // Read by the Database Agent of a server they are told of, and of no other.
        let by_agent = |server: Uuid| {
            json!({
                "name": "By agent", "kind": "PostgreSQL",
                "databaseServerId": server, "databaseName": "shop",
            })
        };
        for server in [sides.server_of_reached, sides.other_server] {
            let (status, answer) = platform
                .post(&caller, "/stores/connect", by_agent(server))
                .await?;
            assert_eq!(
                (status, answer),
                (
                    StatusCode::BAD_REQUEST,
                    refused("Choose the database server whose Database Agent reads this database.")
                ),
                "limited to {limited_to}"
            );
        }
        platform
            .ask(&caller, "/stores/connect", by_agent(sides.own_server))
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn removing_a_database_asks_for_a_permission_that_reaches_each_of_its_tables() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let sides = two_sides(&platform).await?;
    let database = sides.reached.database;
    let (caller, owner) = platform
        .limited_member(&[("DataObservabilityAdmin", Limit::Owned)])
        .await?;
    let ledger = Uuid::new_v4();
    let owns = |table: Uuid| {
        format!(
            r#"INSERT INTO "DataAssetOwnerUser" ("version", "projectId", "userId", "dataAssetId")
               VALUES (1, '{{project}}', '{owner}', '{table}')"#
        )
    };
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "name")
                   VALUES ('{ledger}', 1, '{{project}}', '{database}', 'ledger', 'ledger')"#
            ),
            &owns(sides.reached.table),
        ])
        .await?;
    let settings = format!("/stores/{database}/settings");
    let told = |settings: &Value| {
        ["canEdit", "canRemove", "removeRefusal", "deleteRefusal"].map(|key| settings[key].clone())
    };

    // One of its two tables is theirs: they change the database, and take neither table away.
    assert_eq!(
        told(&platform.ask(&caller, &settings, json!({})).await?),
        [
            json!(true),
            json!(false),
            json!("TablesOutOfReach"),
            json!("TablesOutOfReach")
        ]
    );
    for action in ["remove", "delete"] {
        assert_eq!(
            platform
                .post(&caller, &format!("/stores/{database}/{action}"), json!({}))
                .await?,
            (StatusCode::UNPROCESSABLE_ENTITY, refused(OUT_OF_REACH)),
            "{action}"
        );
    }

    platform.run(&[&owns(ledger)]).await?;
    assert_eq!(
        told(&platform.ask(&caller, &settings, json!({})).await?),
        [json!(true), json!(true), json!(null), json!(null)]
    );
    platform
        .ask(&caller, &format!("/stores/{database}/remove"), json!({}))
        .await?;

    // Whoever reads every database and may change those of a label is told so of any other.
    let (mixed, _) = platform
        .limited_member(&[
            ("DataObservabilityViewer", Limit::Project),
            ("DataObservabilityAdmin", Limit::Label(sides.label)),
        ])
        .await?;
    let other = sides.other.database;
    assert_eq!(
        told(
            &platform
                .ask(&mixed, &format!("/stores/{other}/settings"), json!({}))
                .await?
        ),
        [
            json!(false),
            json!(false),
            json!("NotPermitted"),
            json!("NotPermitted")
        ]
    );
    assert_eq!(
        platform
            .post(&mixed, &format!("/stores/{other}/remove"), json!({}))
            .await?,
        (StatusCode::BAD_REQUEST, refused("Database not found."))
    );
    Ok(())
}
