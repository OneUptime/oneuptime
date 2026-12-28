//! End-to-end PostgreSQL + ClickHouse tests for `/telemetry/exceptions/monitor-preview`,
//! `/telemetry/exceptions/monitor-preview/list`, and dashboard `resourceScope` attribute reads
//! (#21140).

use crate::common::{owner_headers, send_json, HeaderCallers, TEST_TENANT_ID};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, SecondsFormat, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::ClickHouseClient;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SVC_A: &str = "33333333-3333-4000-8000-000000002141";
const SVC_B: &str = "33333333-3333-4000-8000-000000002142";

fn router_with(ch: ClickHouseClient, pool: PgPool) -> Router {
    let state = AnalyticsApiState::new(ch, Arc::new(HeaderCallers)).with_pg_pool(pool);
    analytics_router(Arc::new(state))
}

struct PgExceptionFlags {
    is_resolved: bool,
    is_archived: bool,
    merged_into: Option<Uuid>,
    is_deleted: bool,
}

async fn seed_pg_exception(
    pool: &PgPool,
    id: Uuid,
    service_id: &str,
    fingerprint: &str,
    flags: PgExceptionFlags,
) -> TestResult {
    let PgExceptionFlags {
        is_resolved,
        is_archived,
        merged_into,
        is_deleted,
    } = flags;
    sqlx::query(
        r#"INSERT INTO "TelemetryException"
               ("_id", "createdAt", "updatedAt", "deletedAt", "version", "projectId",
                "primaryEntityId", "primaryEntityType", "fingerprint", "exceptionType",
                "message", "occuranceCount", "firstSeenAt", "lastSeenAt",
                "isResolved", "isArchived", "mergedIntoTelemetryExceptionId")
           VALUES ($1, NOW(), NOW(), CASE WHEN $8 THEN NOW() ELSE NULL END, 1, $2::uuid,
                   $3::uuid, 'Service', $4, 'RuntimeError', 'boom', 1, NOW(), NOW(),
                   $5, $6, $7)"#,
    )
    .bind(id)
    .bind(TEST_TENANT_ID)
    .bind(service_id)
    .bind(fingerprint)
    .bind(is_resolved)
    .bind(is_archived)
    .bind(merged_into)
    .bind(is_deleted)
    .execute(pool)
    .await?;
    Ok(())
}

async fn post_json(
    router: &Router,
    path: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let (status, raw) = send_json(router, Method::POST, path, &owner_headers(), Some(body)).await?;
    let parsed: Value = serde_json::from_str(&raw)?;
    Ok((status, parsed))
}

fn fingerprints_of(answer: &Value) -> Vec<String> {
    let mut fps: Vec<String> = answer["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["fingerprint"].as_str().map(ToString::to_string))
        .collect();
    fps.sort();
    fps
}

#[tokio::test]
async fn exception_monitor_preview_excludes_resolved_archived_and_contradictory_filters(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&["ExceptionItemV3"]).await?
    );

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1::uuid, 1, 'Preview', 'preview', NOW(), NOW())
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(TEST_TENANT_ID)
    .execute(&pool)
    .await?;

    let resolved_a_id = Uuid::new_v4();
    let archived_a_id = Uuid::new_v4();
    let resolved_b_id = Uuid::new_v4();

    // Service A: open, resolved, archived, merged-into-resolved, merged-into-archived, deleted-resolved.
    seed_pg_exception(
        &pool,
        Uuid::new_v4(),
        SVC_A,
        "fp-open-a",
        PgExceptionFlags {
            is_resolved: false,
            is_archived: false,
            merged_into: None,
            is_deleted: false,
        },
    )
    .await?;
    seed_pg_exception(
        &pool,
        resolved_a_id,
        SVC_A,
        "fp-resolved-a",
        PgExceptionFlags {
            is_resolved: true,
            is_archived: false,
            merged_into: None,
            is_deleted: false,
        },
    )
    .await?;
    seed_pg_exception(
        &pool,
        archived_a_id,
        SVC_A,
        "fp-archived-a",
        PgExceptionFlags {
            is_resolved: false,
            is_archived: true,
            merged_into: None,
            is_deleted: false,
        },
    )
    .await?;
    seed_pg_exception(
        &pool,
        Uuid::new_v4(),
        SVC_A,
        "fp-merged-res-a",
        PgExceptionFlags {
            is_resolved: false,
            is_archived: false,
            merged_into: Some(resolved_a_id),
            is_deleted: false,
        },
    )
    .await?;
    seed_pg_exception(
        &pool,
        Uuid::new_v4(),
        SVC_A,
        "fp-merged-arc-a",
        PgExceptionFlags {
            is_resolved: false,
            is_archived: false,
            merged_into: Some(archived_a_id),
            is_deleted: false,
        },
    )
    .await?;
    seed_pg_exception(
        &pool,
        Uuid::new_v4(),
        SVC_A,
        "fp-deleted-res-a",
        PgExceptionFlags {
            is_resolved: true,
            is_archived: false,
            merged_into: None,
            is_deleted: true,
        },
    )
    .await?;
    // Service B: open and resolved.
    seed_pg_exception(
        &pool,
        Uuid::new_v4(),
        SVC_B,
        "fp-open-b",
        PgExceptionFlags {
            is_resolved: false,
            is_archived: false,
            merged_into: None,
            is_deleted: false,
        },
    )
    .await?;
    seed_pg_exception(
        &pool,
        resolved_b_id,
        SVC_B,
        "fp-resolved-b",
        PgExceptionFlags {
            is_resolved: true,
            is_archived: false,
            merged_into: None,
            is_deleted: false,
        },
    )
    .await?;

    let now = Utc::now() - ChronoDuration::seconds(30);
    let ch64 = now.format("%Y-%m-%d %H:%M:%S%.9f").to_string();
    let ch_created = now.format("%Y-%m-%d %H:%M:%S").to_string();
    let nanos = now.timestamp_nanos_opt().unwrap_or(0).max(0) as u64;

    let make_row = |id: &str,
                    svc: &str,
                    fp: &str,
                    ex_type: &str,
                    env: &str,
                    escaped: bool,
                    msg: &str,
                    dup: &str| {
        json!({
            "_id": id,
            "projectId": TEST_TENANT_ID,
            "primaryEntityId": svc,
            "primaryEntityType": "Service",
            "time": ch64,
            "timeUnixNano": nanos,
            "fingerprint": fp,
            "exceptionType": ex_type,
            "environment": env,
            "escaped": escaped,
            "message": msg,
            "stackTrace": "at main",
            "duplicateOf": dup,
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": ch_created,
        })
    };

    let rows = vec![
        make_row(
            "e1",
            SVC_A,
            "fp-open-a",
            "TypeError",
            "prod",
            true,
            "timeout in checkout",
            "",
        ),
        make_row(
            "e2",
            SVC_A,
            "fp-resolved-a",
            "TypeError",
            "prod",
            true,
            "old resolved",
            "",
        ),
        make_row(
            "e3",
            SVC_A,
            "fp-archived-a",
            "RangeError",
            "staging",
            false,
            "old archived",
            "",
        ),
        make_row(
            "e4",
            SVC_A,
            "fp-merged-res-a",
            "TypeError",
            "prod",
            true,
            "merged into resolved",
            "",
        ),
        make_row(
            "e5",
            SVC_A,
            "fp-merged-arc-a",
            "TypeError",
            "prod",
            true,
            "merged into archived",
            "",
        ),
        make_row(
            "e6",
            SVC_A,
            "fp-deleted-res-a",
            "TypeError",
            "prod",
            true,
            "deleted resolved",
            "",
        ),
        make_row(
            "e7",
            SVC_B,
            "fp-open-b",
            "RangeError",
            "staging",
            false,
            "service b open",
            "",
        ),
        make_row(
            "e8",
            SVC_B,
            "fp-resolved-b",
            "RangeError",
            "staging",
            true,
            "service b resolved",
            "",
        ),
        // Duplicate occurrence must never appear in monitor preview.
        make_row(
            "e9",
            SVC_A,
            "fp-open-a",
            "TypeError",
            "prod",
            true,
            "duplicate copy",
            "e1",
        ),
    ];
    let ndjson: String = rows.iter().map(|row| format!("{row}\n")).collect();
    ch.insert_json_each_row_bytes("ExceptionItemV3", ndjson.as_bytes())
        .await?;

    let router = router_with(ch.clone(), pool);
    let list_path = "/telemetry/exceptions/monitor-preview/list";
    let chart_path = "/telemetry/exceptions/monitor-preview";

    // Caller-supplied query.fingerprint is refused (400).
    let (status, _) = post_json(
        &router,
        list_path,
        json!({ "query": { "fingerprint": "fp-open-a" }, "exceptionMonitor": {} }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Caller-supplied $or, __BoundWatchlist, MultiSearch, synthetic scopes, and unknown columns
    // are refused (400), and denied column `retentionDate` is refused (403) in query/select/sort.
    for bad_body in [
        json!({
            "query": { "$or": [{ "fingerprint": "fp-open-a" }] },
            "exceptionMonitor": {}
        }),
        json!({
            "query": {
                "exceptionType": {
                    "_type": "__BoundWatchlist",
                    "negated": false,
                    "exactValues": ["TypeError"],
                    "patterns": [],
                    "ranges": [],
                    "threatIntelFeed": {
                        "projectId": "00000000-0000-4000-8000-000000000099",
                        "feedId": "feed-victim",
                        "indicatorTypes": ["ipv4-addr"]
                    }
                }
            },
            "exceptionMonitor": {}
        }),
        json!({
            "query": {
                "message": { "_type": "MultiSearch", "value": "oops", "fields": ["message"] }
            },
            "exceptionMonitor": {}
        }),
        json!({
            "query": { "securityEventScope": {} },
            "exceptionMonitor": {}
        }),
        json!({
            "query": { "noSuchColumn": "x" },
            "exceptionMonitor": {}
        }),
    ] {
        let (status, ans) = post_json(&router, list_path, bad_body.clone()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad_body}: {ans}");
    }

    for denied_body in [
        json!({
            "query": { "retentionDate": { "_type": "GreaterThan", "value": "2020-01-01T00:00:00Z" } },
            "exceptionMonitor": {}
        }),
        json!({
            "select": { "retentionDate": true, "fingerprint": true },
            "exceptionMonitor": {}
        }),
        json!({
            "sort": { "retentionDate": -1 },
            "exceptionMonitor": {}
        }),
    ] {
        let (status, ans) = post_json(&router, list_path, denied_body.clone()).await?;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{denied_body}: {ans}"
        );
    }

    // Caller-supplied out-of-window query.time is clamped to the preview window (never returns
    // exceptions from outside `lastXSecondsOfExceptions`).
    let old_time = Utc::now() - ChronoDuration::days(10);
    let old_row = json!({
        "_id": "e-too-old",
        "projectId": TEST_TENANT_ID,
        "primaryEntityId": SVC_A,
        "primaryEntityType": "Service",
        "time": old_time.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
        "timeUnixNano": old_time.timestamp_nanos_opt().unwrap_or(0).max(0) as u64,
        "fingerprint": "fp-too-old",
        "exceptionType": "TypeError",
        "environment": "prod",
        "escaped": true,
        "message": "ten days ago",
        "duplicateOf": "",
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": old_time.format("%Y-%m-%d %H:%M:%S").to_string(),
    });
    ch.insert_json_each_row_bytes("ExceptionItemV3", format!("{old_row}\n").as_bytes())
        .await?;
    let (status, ans) = post_json(
        &router,
        list_path,
        json!({
            "query": {
                "time": {
                    "_type": "InBetween",
                    "startValue": (Utc::now() - ChronoDuration::days(30)).to_rfc3339_opts(SecondsFormat::Secs, true),
                    "endValue": (Utc::now() + ChronoDuration::minutes(5)).to_rfc3339_opts(SecondsFormat::Secs, true),
                }
            },
            "exceptionMonitor": { "lastXSecondsOfExceptions": 3600 }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    assert!(
        !fingerprints_of(&ans).contains(&"fp-too-old".to_string()),
        "out-of-window exception must not bypass preview window: {ans}"
    );

    // 1. Default (exclude both resolved & archived, all services): keeps open + deleted-resolved.
    let (status, ans) = post_json(
        &router,
        list_path,
        json!({ "exceptionMonitor": { "lastXSecondsOfExceptions": 3600 } }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    assert_eq!(
        fingerprints_of(&ans),
        vec!["fp-deleted-res-a", "fp-open-a", "fp-open-b"]
    );

    // 2. Include resolved only (still excludes archived & merged-into-archived).
    let (status, ans) = post_json(
        &router,
        list_path,
        json!({
            "exceptionMonitor": {
                "lastXSecondsOfExceptions": 3600,
                "includeResolved": true,
                "includeArchived": false,
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    assert_eq!(
        fingerprints_of(&ans),
        vec![
            "fp-deleted-res-a",
            "fp-merged-res-a",
            "fp-open-a",
            "fp-open-b",
            "fp-resolved-a",
            "fp-resolved-b",
        ]
    );

    // 3. Include archived only, scoped to SVC_A (still excludes resolved & merged-into-resolved).
    let (status, ans) = post_json(
        &router,
        list_path,
        json!({
            "exceptionMonitor": {
                "lastXSecondsOfExceptions": 3600,
                "telemetryServiceIds": [SVC_A],
                "includeResolved": false,
                "includeArchived": true,
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    assert_eq!(
        fingerprints_of(&ans),
        vec![
            "fp-archived-a",
            "fp-deleted-res-a",
            "fp-merged-arc-a",
            "fp-open-a"
        ]
    );

    // 4. Include both resolved and archived, scoped to SVC_B.
    let (status, ans) = post_json(
        &router,
        list_path,
        json!({
            "exceptionMonitor": {
                "lastXSecondsOfExceptions": 3600,
                "telemetryServiceIds": [SVC_B],
                "includeResolved": true,
                "includeArchived": true,
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    assert_eq!(fingerprints_of(&ans), vec!["fp-open-b", "fp-resolved-b"]);

    // 5. Regression #21140: contradictory exceptionTypes + excludedExceptionTypes returns empty,
    // not all exception types.
    let (status, ans) = post_json(
        &router,
        list_path,
        json!({
            "exceptionMonitor": {
                "lastXSecondsOfExceptions": 3600,
                "exceptionTypes": ["TypeError"],
                "excludedExceptionTypes": ["TypeError"],
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    assert_eq!(fingerprints_of(&ans), Vec::<String>::new());
    assert_eq!(ans["count"], json!(0));

    // 6. Regression #21140: environments + excludedEnvironments subtracts excluded environments,
    // and returns empty when none remain.
    let (status, ans) = post_json(
        &router,
        list_path,
        json!({
            "exceptionMonitor": {
                "lastXSecondsOfExceptions": 3600,
                "environments": ["prod", "staging"],
                "excludedEnvironments": ["staging"],
                "messageSearchText": "timeout",
                "unhandledOnly": true,
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    assert_eq!(fingerprints_of(&ans), vec!["fp-open-a"]);

    let (status, ans) = post_json(
        &router,
        list_path,
        json!({
            "exceptionMonitor": {
                "lastXSecondsOfExceptions": 3600,
                "environments": ["prod"],
                "excludedEnvironments": ["prod"],
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{ans}");
    assert_eq!(fingerprints_of(&ans), Vec::<String>::new());

    // 7. Bucketed monitor-preview also excludes resolved/archived and merged members.
    let (status, chart) = post_json(
        &router,
        chart_path,
        json!({
            "exceptionMonitor": {
                "lastXSecondsOfExceptions": 3600,
                "telemetryServiceIds": [SVC_A],
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{chart}");
    let total: u64 = chart["buckets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| b["value"].as_u64())
        .sum();
    // Only fp-open-a and fp-deleted-res-a count on SVC_A (duplicates, resolved, archived, merged excluded).
    assert_eq!(total, 2, "{chart}");

    Ok(())
}

#[tokio::test]
async fn dashboard_resource_scope_parses_all_scopes_and_rejects_unknown() -> TestResult {
    let (_ch_db, ch) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let now = Utc::now() - ChronoDuration::minutes(2);
    let rows = [
        json!({
            "_id": "log-scope-1",
            "projectId": TEST_TENANT_ID,
            "primaryEntityId": SVC_A,
            "primaryEntityType": "Service",
            "time": now.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
            "timeUnixNano": now.timestamp_nanos_opt().unwrap_or(0).max(0) as u64,
            "body": "hello",
            "severityText": "INFO",
            "severityNumber": 9,
            "attributes": {
                "resource.k8s.cluster.name": "k8s-1",
                "resource.host.name": "host-1",
                "resource.docker.swarm.cluster.name": "swarm-1",
                "resource.proxmox.cluster.name": "pve-1",
                "resource.openstack.cloud.name": "os-1",
                "resource.vmware.vcenter.name": "vc-1",
                "resource.xcp_ng.pool.id": "xcp-1",
                "resource.ceph.cluster.name": "ceph-1",
                "resource.storage.array.name": "san-1",
                "custom.tag": "alpha",
            },
            "attributeKeys": [
                "resource.k8s.cluster.name",
                "resource.host.name",
                "resource.docker.swarm.cluster.name",
                "resource.proxmox.cluster.name",
                "resource.openstack.cloud.name",
                "resource.vmware.vcenter.name",
                "resource.xcp_ng.pool.id",
                "resource.ceph.cluster.name",
                "resource.storage.array.name",
                "custom.tag",
            ],
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": now.format("%Y-%m-%d %H:%M:%S").to_string(),
        }),
        json!({
            "_id": "log-scope-host-only",
            "projectId": TEST_TENANT_ID,
            "primaryEntityId": SVC_A,
            "primaryEntityType": "Service",
            "time": now.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
            "timeUnixNano": now.timestamp_nanos_opt().unwrap_or(0).max(0) as u64,
            "body": "host log",
            "severityText": "INFO",
            "severityNumber": 9,
            "attributes": {
                "resource.host.name": "bare-host-1",
                "custom.tag": "host-only",
            },
            "attributeKeys": ["resource.host.name", "custom.tag"],
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": now.format("%Y-%m-%d %H:%M:%S").to_string(),
        }),
    ];
    let ndjson: String = rows.iter().map(|row| format!("{row}\n")).collect();
    ch.insert_json_each_row_bytes("LogItemV3", ndjson.as_bytes())
        .await?;

    let state = AnalyticsApiState::new(ch, Arc::new(HeaderCallers));
    let router = analytics_router(Arc::new(state));
    let start = (Utc::now() - ChronoDuration::hours(1)).to_rfc3339_opts(SecondsFormat::Secs, true);
    let end = (Utc::now() + ChronoDuration::minutes(5)).to_rfc3339_opts(SecondsFormat::Secs, true);

    for (scope, expected) in [
        ("KubernetesCluster", json!(["alpha"])),
        ("Host", json!(["host-only"])),
        ("DockerSwarmCluster", json!(["alpha"])),
        ("ProxmoxCluster", json!(["alpha"])),
        ("OpenStackCloud", json!(["alpha"])),
        ("VMwareVCenter", json!(["alpha"])),
        ("XcpNgPool", json!(["alpha"])),
        ("CephCluster", json!(["alpha"])),
        ("StorageArray", json!(["alpha"])),
    ] {
        let (status, ans) = post_json(
            &router,
            "/telemetry/logs/get-attribute-values",
            json!({
                "startTime": start,
                "endTime": end,
                "attributeKey": "custom.tag",
                "resourceScope": scope,
            }),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{scope}: {ans}");
        assert_eq!(ans["values"], expected, "{scope}: {ans}");
    }

    // Unknown string or non-string resourceScope is rejected with 400.
    for bad in [json!("NotAResourceScope"), json!(42)] {
        let (status, ans) = post_json(
            &router,
            "/telemetry/logs/get-attribute-values",
            json!({
                "startTime": start,
                "endTime": end,
                "attributeKey": "custom.tag",
                "resourceScope": bad,
            }),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {ans}");
    }
    Ok(())
}
