//! The Security product's own routes on the test PostgreSQL and ClickHouse, answered as Node's
//! answer them: what pasted log lines become, what the detection rules page says of events no
//! rule judged or could count, what the Protected Entities page lists of what OneUptime protects
//! by itself, and the security events kept on a case.
use crate::common;
use crate::common::{member_headers, send_json, HttpResponse, TestResult};
use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_db_pg::{PermissionScope, UserPermission, UserTenantAccessPermission};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_event_rows::telemetry_service_from_name;
use ou_domain_platform::state::*;
use ou_jobs::PgJobQueue;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The platform over `pool`.
fn pg_state(pool: &PgPool) -> Arc<PlatformDomainState> {
    state_over(PgPlatformStore::new(
        pool.clone(),
        &PlatformConfig::default(),
    ))
}

fn state_over(store: PgPlatformStore) -> Arc<PlatformDomainState> {
    Arc::new(PlatformDomainState::with_components(
        PlatformConfig::default(),
        Arc::new(store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
    ))
}

/// A project that trusts what `trusted_proxies` lists, and whose access logs end with the
/// X-Forwarded-For header when `reads_forwarded_for`.
async fn seed_project(
    pool: &PgPool,
    trusted_proxies: &str,
    reads_forwarded_for: bool,
) -> TestResult<String> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType",
               "securityTrustedProxies", "securityReadAccessLogForwardedFor",
               "createdAt", "updatedAt")
           VALUES ($1, 'Security', $2, 1, 'System', $3, $4, NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("security-{}", project.simple()))
    .bind(trusted_proxies)
    .bind(reads_forwarded_for)
    .execute(pool)
    .await?;
    Ok(project.to_string())
}

async fn ask(
    state: &Arc<PlatformDomainState>,
    (project, permissions): (&str, &str),
    path: &str,
    body: Value,
) -> TestResult<HttpResponse> {
    let user = Uuid::new_v4().to_string();
    send_json(
        &common::router(Arc::clone(state)),
        Method::POST,
        path,
        &member_headers(&user, project, permissions),
        &body,
    )
    .await
}

#[tokio::test]
async fn pasted_log_lines_are_read_as_the_projects_log_scan_reads_them() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let state = pg_state(&pool);
    let path = "/api/security-log-lines/check";
    let injection = |first: &str| {
        format!(
            r#"{first} - - [10/Oct/2026:13:55:36 +0000] "GET /?id=1' OR '1'='1 HTTP/1.1" 200 512 "-" "curl/8.0" "198.51.100.7""#
        )
    };
    let trusting = seed_project(&pool, "203.0.113.0/24", true).await?;
    let text = [injection("10.0.0.5"), injection("203.0.113.10")].join("\n");
    let checked = ask(
        &state,
        (&trusting, "SecurityViewer"),
        path,
        json!({ "text": format!("{text}\nan everyday line") }),
    )
    .await?;
    assert_eq!(checked.status, StatusCode::OK);
    assert_eq!(
        checked.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );
    let checked = checked.json()?;
    assert_eq!(
        (&checked["linesRead"], &checked["eventCount"]),
        (&json!(3), &json!(2))
    );
    assert_eq!(checked["events"][0]["principalIp"], "198.51.100.7");
    assert_eq!(checked["events"][1]["principalIp"], "198.51.100.7");
    assert_eq!(
        checked["trustedProxies"],
        json!([
            { "address": "10.0.0.5", "source": "private", "edgeName": "" },
            { "address": "203.0.113.10", "source": "listed", "edgeName": "" },
        ])
    );

    // A project whose logs do not end with the header: the line's first field is its client.
    let direct = seed_project(&pool, "", false).await?;
    let checked = ask(
        &state,
        (&direct, "SecurityViewer"),
        path,
        json!({ "text": injection("10.0.0.5") }),
    )
    .await?
    .json()?;
    assert_eq!(checked["events"][0]["principalIp"], "10.0.0.5");
    assert_eq!(checked["trustedProxies"], json!([]));

    for body in [json!({}), json!({ "text": 42 }), json!(["a line"])] {
        let refused = ask(&state, (&direct, "SecurityViewer"), path, body).await?;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            refused.json()?,
            json!({ "error": "Send the log lines to check as text, one line a line." })
        );
    }
    let refused = ask(
        &state,
        (&direct, "MonitorViewer"),
        path,
        json!({ "text": text }),
    )
    .await?;
    assert_eq!(
        refused.json()?,
        json!({ "error": "Checking a log line takes a role that can read security events." })
    );
    Ok(())
}

/// An event of `client`'s failed sign-in, as ingest stores it.
fn failed_sign_in(
    project: &str,
    client: &str,
    happened: DateTime<Utc>,
    arrived: DateTime<Utc>,
    attributes: Value,
) -> Value {
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(arrived),
        "projectId": project,
        "primaryEntityId": project,
        "time": format_clickhouse_datetime64(happened),
        "eventUid": Uuid::new_v4().to_string(),
        "className": "Authentication",
        "statusName": "Failure",
        "vendorName": "OpenSSH",
        "productName": "SSH",
        "principalIp": client,
        "principalUser": "alice",
        "attributes": attributes,
        "retentionDate": format_clickhouse_datetime(arrived + Duration::days(30)),
    })
}

async fn store_events(ch: &ClickHouseClient, rows: &[Value]) -> TestResult {
    let body: String = rows.iter().map(|row| format!("{row}\n")).collect();
    ch.insert_json_each_row_bytes("SecurityEventItemV1", body.as_bytes())
        .await?;
    Ok(())
}

async fn save_rule(
    pool: &PgPool,
    project: &str,
    (name, yaml): (&str, &str),
    threshold: i32,
) -> TestResult<String> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DetectionRule" (
               "_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled", "isRealTime",
               "evaluationIntervalInMinutes", "groupByField", "matchCountThreshold",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2::uuid, $3, $4, true, false, 5, 'principalIp', $5, 'System', NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(yaml)
    .bind(threshold)
    .execute(pool)
    .await?;
    Ok(id.to_string())
}

const FAILED_SIGN_IN: &str = "title: Failed sign-in
name: failed_sign_in
detection:
  selection: {className: Authentication, statusName: Failure}
  condition: selection";

#[tokio::test]
async fn the_rules_page_is_told_of_events_no_rule_judged_or_could_count() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = [
        "SecurityEventItemV1",
        "SecurityEventLateArrivalV1",
        "SecurityEventLateArrivalV1_mv",
    ];
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let state = state_over(
        PgPlatformStore::new(pool.clone(), &PlatformConfig::default()).with_clickhouse(ch.clone()),
    );
    let project = seed_project(&pool, "", false).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "defaultTelemetryRetentionInDays" = 5 WHERE "_id" = $1::uuid"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    let reads = |path: &'static str, body: Value| {
        let (state, project) = (Arc::clone(&state), project.clone());
        async move {
            let path = format!("/api/detection-rule/{path}");
            let answer = ask(&state, (&project, "SecurityViewer"), &path, body).await?;
            assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.text());
            answer.json()
        }
    };

    // The rules that look further back than the project keeps events.
    let each = save_rule(&pool, &project, ("Failed sign-in", FAILED_SIGN_IN), 1).await?;
    let counting = save_rule(&pool, &project, ("Brute force", FAILED_SIGN_IN), 3).await?;
    // Only a new value's history may reach back further than a day (an event count's timespan is
    // at most 24h, as Node holds it).
    let week = format!("title: New address\ncorrelation:\n  type: new_value\n  rules: [failed_sign_in]\n  group-by: principalUser\n  timespan: 7d\n  condition: {{field: principalIp}}\n---\n{FAILED_SIGN_IN}");
    let slow = save_rule(&pool, &project, ("New address", &week), 1).await?;
    assert_eq!(
        reads("retention", json!({})).await?,
        json!({
            "retentionInDays": 5,
            "rulesPastRetention": [{
                "id": slow, "name": "New address", "type": "new-value",
                "lookbackInSeconds": 7 * 24 * 60 * 60,
            }],
            "hasMoreRulesPastRetention": false,
        })
    );
    // One who may not read the rules is told the days, and not that no rule looks too far back.
    let told = ask(
        &state,
        (&project, "MonitorViewer"),
        "/api/detection-rule/retention",
        json!({}),
    )
    .await?
    .json()?;
    assert_eq!(told["retentionInDays"], 5);
    assert_eq!(told["rulesPastRetention"], Value::Null);
    // The project keeps them no longer than the installation allows, unless it has an exception.
    // So do the services that OneUptime files its own security events under.
    for (setting, days) in [
        (
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "maxTelemetryRetentionInDays")
               VALUES ('00000000-0000-0000-0000-000000000000', 1, 3)
               ON CONFLICT ("_id") DO UPDATE SET "maxTelemetryRetentionInDays" = 3"#,
            3,
        ),
        (
            r#"UPDATE "Project" SET "maxTelemetryRetentionInDays" = 4"#,
            4,
        ),
        (
            r#"UPDATE "Project" SET "maxTelemetryRetentionInDays" = 0"#,
            5,
        ),
    ] {
        sqlx::query(setting).execute(&pool).await?;
        let told = reads("retention", json!({})).await?;
        assert_eq!(told["retentionInDays"], days, "{setting}");
        let project = Uuid::parse_str(&project)?;
        let filed = telemetry_service_from_name(&pool, project, "OneUptime Detections").await?;
        assert_eq!(filed.retention_days, days, "{setting}");
    }

    // Events that arrived more than a day after they happened, and events of a client a scrub
    // rule hid: from a log, and from a request's trace.
    let now = Utc::now();
    let hidden = |place: &str| {
        json!({
            "oneuptime.request.client_address_hidden": "scrub-rule",
            "oneuptime.request.client_address_scrubbed_in": place,
        })
    };
    let at = now - Duration::hours(2);
    store_events(
        &ch,
        &[
            failed_sign_in(&project, "203.0.113.7", at, at, json!({})),
            failed_sign_in(&project, "", at, at, hidden("log")),
            failed_sign_in(&project, "", at, at, hidden("log")),
            failed_sign_in(&project, "", at, at, hidden("span-attributes")),
            failed_sign_in(&project, "", at, at, json!({})),
            failed_sign_in(
                &project,
                "203.0.113.8",
                now - Duration::days(3),
                now,
                json!({}),
            ),
        ],
    )
    .await?;
    let late = reads("late-arrivals", json!({})).await?;
    assert_eq!(late["eventCount"], 1, "{late}");
    let source = &late["sources"][0];
    assert_eq!(
        (
            &source["productName"],
            &source["vendorName"],
            &source["eventCount"]
        ),
        (&json!("SSH"), &json!("OpenSSH"), &json!(1))
    );
    assert!(
        source["happenedFrom"]
            .as_str()
            .is_some_and(|at| at < source["arrivedFrom"].as_str().unwrap_or("")),
        "{source}"
    );

    // Only the rule that counts by a field leaves events out; the one that fires on each match
    // judges them all.
    let uncounted = reads("uncounted", json!({ "detectionRuleIds": [each, counting] })).await?;
    assert_eq!(
        uncounted,
        json!({
            "periodInHours": 24,
            "rules": [{
                "detectionRuleId": counting,
                "field": "principalIp",
                "matchedCount": 5,
                "uncountedCount": 4,
                "hiddenInLogsCount": 2,
                "hiddenInTracesCount": 1,
            }],
        })
    );
    for path in ["late-arrivals", "uncounted"] {
        let refused = ask(
            &state,
            (&project, "MonitorViewer"),
            &format!("/api/detection-rule/{path}"),
            json!({ "detectionRuleIds": [counting] }),
        )
        .await?;
        assert_ne!(refused.status, StatusCode::OK);
        let said = refused.text()?;
        assert!(said.contains("takes a role that can read"), "{said}");
    }
    Ok(())
}

/// The network device core-switch of `project`, polled at 192.0.2.250, which its endpoints are
/// seen on.
async fn seed_switch(pool: &PgPool, project: Uuid) -> TestResult<Uuid> {
    let device = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname",
               "isReachable")
           VALUES ($1, 1, $2, 'core-switch', $3, '192.0.2.250', true)"#,
    )
    .bind(device)
    .bind(project)
    .bind(format!("core-switch-{}", device.simple()))
    .execute(pool)
    .await?;
    Ok(device)
}

/// An endpoint `hostname` at `address`, by its MAC address `mac`, seen on `device`.
async fn seed_endpoint(
    pool: &PgPool,
    project: Uuid,
    device: Uuid,
    (mac, address, hostname): (&str, &str, &str),
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "NetworkEndpoint" ("_id", "version", "projectId", "attachedNetworkDeviceId",
               "macAddress", "ipAddress", "hostname")
           VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(device)
    .bind(mac)
    .bind(address)
    .bind(hostname)
    .execute(pool)
    .await?;
    Ok(())
}

/// A project that trusts 198.51.100.200 as its proxy, with a host web-3 at 203.0.113.7 and
/// 10.0.0.5, a probe checking from 198.51.100.77, an Address Name "Office" for 192.0.2.0/25, a
/// network device core-switch at 192.0.2.250 and a network endpoint printer-1 at 192.0.2.44.
async fn seed_protected_project(pool: &PgPool) -> TestResult<String> {
    let project = seed_project(pool, "198.51.100.200", false).await?;
    let project_id = Uuid::parse_str(&project)?;
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier",
               "hostIpAddresses")
           VALUES ($1, 1, $2, 'web-3', 'web-3', 'host-web-3', '203.0.113.7, 10.0.0.5')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "key", "name", "slug",
               "probeVersion", "egressIpAddress")
           VALUES ($1, 1, $2, 'probe-key', 'Edge probe', 'edge-probe', '1.0.0', '198.51.100.77')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkAddressName" ("_id", "version", "projectId", "name", "address")
           VALUES ($1, 1, $2, 'Office', '192.0.2.0/25')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;
    let switch = seed_switch(pool, project_id).await?;
    seed_endpoint(
        pool,
        project_id,
        switch,
        ("02:00:00:00:00:2c", "192.0.2.44", "printer-1"),
    )
    .await?;
    Ok(project)
}

/// The group of `source` in what the route answered.
fn group_of<'a>(body: &'a Value, source: &str) -> TestResult<&'a Value> {
    body["groups"]
        .as_array()
        .and_then(|groups| groups.iter().find(|group| group["source"] == source))
        .ok_or_else(|| format!("no {source} group in {body}").into())
}

#[tokio::test]
async fn the_protected_entities_page_lists_what_oneuptime_protects_as_the_reader_may_read_it(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_protected_project(&pool).await?;
    let state = pg_state(&pool);
    let path = "/api/security-protected-entity/automatic";

    // A Project Admin is told every source, in Node's order, with the record that holds each
    // address.
    let admin = ask(&state, (&project, "ProjectAdmin"), path, json!({})).await?;
    assert_eq!(admin.status, StatusCode::OK, "{}", admin.text()?);
    let body: Value = admin.json()?;
    let sources: Vec<&str> = body["groups"]
        .as_array()
        .ok_or("groups")?
        .iter()
        .filter_map(|group| group["source"].as_str())
        .collect();
    assert_eq!(
        sources,
        [
            "LocalRange",
            "OneUptimeCloud",
            "Probe",
            "GlobalProbe",
            "AddressName",
            "Host",
            "KubernetesNode",
            "CloudResource",
            "NetworkDevice",
            "NetworkEndpoint",
            "Edge",
            "GoogleFrontEnd",
            "TrustedProxy",
        ]
    );
    let host = group_of(&body, "Host")?;
    assert_eq!(host["isRead"], true);
    assert_eq!(host["hasMore"], false);
    assert_eq!(
        host["protections"],
        json!([
            { "protectedValue": "203.0.113.7", "name": "web-3" },
            { "protectedValue": "10.0.0.5", "name": "web-3" },
        ])
    );
    assert_eq!(
        group_of(&body, "Probe")?["protections"],
        json!([{ "protectedValue": "198.51.100.77", "name": "Edge probe" }])
    );
    assert_eq!(
        group_of(&body, "AddressName")?["protections"],
        json!([{ "protectedValue": "192.0.2.0/25", "name": "Office" }])
    );
    assert_eq!(
        group_of(&body, "NetworkDevice")?["protections"],
        json!([{ "protectedValue": "192.0.2.250", "name": "core-switch" }])
    );
    assert_eq!(
        group_of(&body, "NetworkEndpoint")?["protections"],
        json!([{ "protectedValue": "192.0.2.44", "name": "printer-1" }])
    );
    assert_eq!(
        group_of(&body, "TrustedProxy")?["protections"],
        json!([{ "protectedValue": "198.51.100.200" }])
    );
    let local = group_of(&body, "LocalRange")?;
    assert_eq!(local["protections"].as_array().map(Vec::len), Some(16));
    assert_eq!(
        local["protections"][0],
        json!({ "protectedValue": "0.0.0.0/8" })
    );
    // No Google Cloud load balancer of the project: Google's front ends are named by no record.
    let google = group_of(&body, "GoogleFrontEnd")?;
    assert_eq!(google["protections"].as_array().map(Vec::len), Some(11));
    assert_eq!(google["protections"][0].get("name"), None);
    // Nothing connected in front of the app, no cloud resources: read, and empty.
    for empty in ["Edge", "CloudResource", "KubernetesNode", "OneUptimeCloud"] {
        let group = group_of(&body, empty)?;
        assert_eq!(group["isRead"], true, "{empty}");
        assert_eq!(group["protections"], json!([]), "{empty}");
    }

    // A Security Member reads Protected Entities, but not the project's hosts: the hosts are
    // listed as not read, never by their records; what no record holds is listed all the same.
    let member = ask(&state, (&project, "SecurityMember"), path, json!({})).await?;
    assert_eq!(member.status, StatusCode::OK, "{}", member.text()?);
    let body: Value = member.json()?;
    let host = group_of(&body, "Host")?;
    assert_eq!(host["isRead"], false);
    assert_eq!(host["protections"], json!([]));
    assert_eq!(host["hasMore"], false);
    assert_eq!(group_of(&body, "LocalRange")?["isRead"], true);
    assert_eq!(
        group_of(&body, "TrustedProxy")?["protections"],
        json!([{ "protectedValue": "198.51.100.200" }])
    );
    assert!(!body.to_string().contains("web-3"), "{body}");

    // One who may not read Protected Entities is refused in Node's words.
    let refused = ask(&state, (&project, "StatusPageAdmin"), path, json!({})).await?;
    assert_eq!(
        refused.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        refused.text()?
    );
    assert_eq!(
        refused.json()?["error"],
        "Reading what OneUptime protects takes a role that can read Protected Entities."
    );
    Ok(())
}

#[tokio::test]
async fn the_protected_entities_page_lists_fifty_addresses_of_a_source_and_says_there_are_more(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool, "", false).await?;
    let project_id = Uuid::parse_str(&project)?;
    let switch = seed_switch(&pool, project_id).await?;
    for last in 1..=51 {
        let mac = format!("02:00:00:00:01:{last:02x}");
        let (address, hostname) = (format!("192.0.2.{last}"), format!("camera-{last}"));
        seed_endpoint(&pool, project_id, switch, (&mac, &address, &hostname)).await?;
    }
    let state = pg_state(&pool);
    let answered = ask(
        &state,
        (&project, "ProjectAdmin"),
        "/api/security-protected-entity/automatic",
        json!({}),
    )
    .await?;
    assert_eq!(answered.status, StatusCode::OK, "{}", answered.text()?);
    let body: Value = answered.json()?;
    let endpoints = group_of(&body, "NetworkEndpoint")?;
    assert_eq!(endpoints["protections"].as_array().map(Vec::len), Some(50));
    assert_eq!(endpoints["hasMore"], true);
    assert_eq!(group_of(&body, "Host")?["hasMore"], false);
    Ok(())
}

/// A kept event as its evidence row holds it: name, id, snapshot, who kept it and when it was.
type KeptEvent = (String, String, Value, Option<Uuid>, Option<DateTime<Utc>>);

/// A case of `project` to keep events on, with the status and priority a case opens at.
async fn seed_case(pool: &PgPool, project: Uuid) -> TestResult<Uuid> {
    let case = Uuid::new_v4();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "projectId", "name", "slug", "color", "order", "isNewStatus", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{project}', 'New', 'new-{s}', '#ef4444', 1, true, 1, 'System', NOW(), NOW());
           INSERT INTO "SecurityCasePriority" ("_id", "projectId", "name", "slug", "color", "order", "isMediumPriority", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{project}', 'Medium', 'medium-{s}', '#eab308', 3, true, 1, 'System', NOW(), NOW());
           INSERT INTO "SecurityCase" ("_id", "projectId", "title", "source", "securityCaseStatusId", "securityCasePriorityId", "version", "createdByActorType", "createdAt", "updatedAt")
           SELECT '{case}'::uuid, '{project}', 'Encoded PowerShell on web-3', 'Manual', status."_id", priority."_id", 1, 'System', NOW(), NOW()
           FROM "SecurityCaseStatus" status, "SecurityCasePriority" priority
           WHERE status."projectId" = '{project}' AND priority."projectId" = '{project}';"#,
        s = project.simple()
    )))
    .execute(pool)
    .await?;
    Ok(case)
}

/// A security event of `source` at `at`, named by `uid`.
fn security_event(
    project: &str,
    source: Uuid,
    uid: &str,
    at: DateTime<Utc>,
    message: &str,
) -> Value {
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(at),
        "projectId": project,
        "primaryEntityId": source.to_string(),
        "time": format_clickhouse_datetime64(at),
        "eventUid": uid,
        "className": "Process Activity",
        "activityName": "Launch",
        "severityName": "High",
        "message": message,
        "vendorName": "Microsoft",
        "productName": "Defender",
        "principalHost": "web-3",
        "attributes": { "process.command_line": "powershell -enc ..." },
        "retentionDate": format_clickhouse_datetime(at + Duration::days(30)),
    })
}

/// What keeping `body` on a case answered, asked with `headers`.
async fn keep_events(
    state: &Arc<PlatformDomainState>,
    headers: &[(&str, &str)],
    body: Value,
) -> TestResult<Value> {
    let answered = send_json(
        &common::router(Arc::clone(state)),
        Method::POST,
        "/api/security-case-evidence/add-events",
        headers,
        &body,
    )
    .await?;
    assert_eq!(answered.status, StatusCode::OK, "{}", answered.text()?);
    answered.json()
}

#[tokio::test]
async fn events_are_kept_on_a_case_as_oneuptime_reads_them_for_the_person_keeping_them(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let state = state_over(
        PgPlatformStore::new(pool.clone(), &PlatformConfig::default()).with_clickhouse(ch.clone()),
    );
    let project = seed_project(&pool, "", false).await?;
    let project_id = Uuid::parse_str(&project)?;
    let case = seed_case(&pool, project_id).await?;
    // Two services; payments-api is labelled Payments.
    let label = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2, 'Payments', $3, '#000000')"#,
    )
    .bind(label)
    .bind(project_id)
    .bind(format!("payments-{}", label.simple()))
    .execute(&pool)
    .await?;
    let (payments, billing) = (Uuid::new_v4(), Uuid::new_v4());
    for (id, name) in [(payments, "payments-api"), (billing, "billing-api")] {
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("{name}-{}", id.simple()))
        .execute(&pool)
        .await?;
    }
    sqlx::query(r#"INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES ($1, $2)"#)
        .bind(payments)
        .bind(label)
        .execute(&pool)
        .await?;
    let hunt = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityHunt" ("_id", "version", "projectId", "name", "searchQuery", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Encoded PowerShell', 'powershell', NOW(), NOW())"#,
    )
    .bind(hunt)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let at = DateTime::from_timestamp_millis((Utc::now() - Duration::hours(1)).timestamp_millis())
        .ok_or("a time")?;
    let iso = |at: DateTime<Utc>| at.to_rfc3339_opts(SecondsFormat::Millis, true);
    store_events(
        &ch,
        &[
            security_event(
                &project,
                payments,
                "evt-1",
                at,
                "Encoded PowerShell from web-3",
            ),
            security_event(
                &project,
                billing,
                "evt-2",
                at,
                "Encoded PowerShell from billing-1",
            ),
            security_event(
                &project,
                payments,
                "evt-3",
                at - Duration::minutes(10),
                "Earlier",
            ),
            security_event(&project, payments, "evt-4", at, "Encoded PowerShell again"),
            security_event(
                &project,
                billing,
                "evt-5",
                at,
                "Encoded PowerShell on billing-2",
            ),
        ],
    )
    .await?;
    // A detection on the case kept two events it matched, both past their retention now.
    let detection = Uuid::new_v4();
    let copy = |uid: &str, source: Uuid, message: &str| {
        json!({
            "time": iso(at), "eventUid": uid, "sourceId": source.to_string(),
            "severityName": "Medium", "className": "Authentication", "message": message,
        })
    };
    sqlx::query(
        r#"INSERT INTO "SecurityDetection" ("_id", "projectId", "securityCaseId", "title",
               "ruleName", "severity", "source", "fingerprint", "eventCount", "fireCount",
               "firstSeenAt", "lastSeenAt", "matchedEvents", "version", "createdByActorType",
               "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'Brute force on web-3', 'Brute force', 'High', 'DetectionRule',
               'brute-force', 2, 1, NOW(), NOW(), $4, 1, 'System', NOW(), NOW())"#,
    )
    .bind(detection)
    .bind(project_id)
    .bind(case)
    .bind(json!({
        "events": [
            copy("evt-gone", payments, "Failed sign-in for alice"),
            copy("evt-gone-billing", billing, "Failed sign-in for bob"),
        ],
        "outcomes": {},
    }))
    .execute(&pool)
    .await?;
    let admin_user = Uuid::new_v4().to_string();
    let admin = member_headers(&admin_user, &project, "SecurityAdmin");

    // A Security Admin keeps four events by what the hunt found: two as OneUptime read them, one
    // named a little off its time, and none at another time or that nobody has.
    let kept = keep_events(
        &state,
        &admin,
        json!({
            "securityCaseId": case,
            "securityHuntId": hunt,
            "events": [
                { "eventUid": "evt-1", "time": iso(at) },
                { "eventUid": "evt-2", "time": iso(at + Duration::milliseconds(400)) },
                { "eventUid": "evt-3", "time": iso(at) },
                { "eventUid": "nobody", "time": iso(at) },
            ],
        }),
    )
    .await?;
    assert_eq!(
        kept,
        json!({ "added": ["evt-1", "evt-2"], "alreadyOnCase": [], "notFound": ["evt-3", "nobody"] })
    );
    let rows: Vec<KeptEvent> = sqlx::query_as(
        r#"SELECT "name", "eventUid", "eventSnapshot", "createdByUserId", "eventTime"
           FROM "SecurityCaseEvidence" WHERE "securityCaseId" = $1 AND "kind" = 'Event'
           ORDER BY "eventUid""#,
    )
    .bind(case)
    .fetch_all(&pool)
    .await?;
    assert_eq!(rows.len(), 2);
    let (name, uid, snapshot, by, time) = &rows[0];
    assert_eq!(
        (name.as_str(), uid.as_str()),
        ("Encoded PowerShell from web-3", "evt-1")
    );
    assert_eq!(snapshot["sourceId"], payments.to_string());
    assert_eq!(snapshot["severityName"], "High");
    assert_eq!(
        snapshot["hunt"],
        json!({ "id": hunt.to_string(), "name": "Encoded PowerShell" })
    );
    assert_eq!(snapshot["time"], iso(at));
    assert_eq!(snapshot.get("detection"), None);
    assert_eq!(by.map(|by| by.to_string()), Some(admin_user.clone()));
    assert_eq!(*time, Some(at));
    assert_eq!(rows[1].2["sourceId"], billing.to_string());
    // The case's timeline says it once for them all, with the hunt.
    let feed: Vec<(String, Option<String>, String, String)> = sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", "moreInformationInMarkdown", "securityCaseFeedEventType",
                  "displayColor"
           FROM "SecurityCaseFeed" WHERE "securityCaseId" = $1 ORDER BY "createdAt""#,
    )
    .bind(case)
    .fetch_all(&pool)
    .await?;
    assert_eq!(feed.len(), 1);
    assert_eq!(
        feed[0].0,
        "🔖 Kept 2 security events found by the hunt **Encoded PowerShell** as evidence."
    );
    assert!(
        feed[0]
            .1
            .as_deref()
            .is_some_and(|more| more.contains("High")
                && more.contains("Encoded PowerShell from web")
                && more.contains("Encoded PowerShell from billing")),
        "{:?}",
        feed[0].1
    );
    assert_eq!(
        (feed[0].2.as_str(), feed[0].3.as_str()),
        ("Evidence", "#6b7280")
    );

    // Kept already: left as it was.
    let again = keep_events(
        &state,
        &admin,
        json!({ "securityCaseId": case, "events": [{ "eventUid": "evt-1", "time": iso(at) }] }),
    )
    .await?;
    assert_eq!(
        again,
        json!({ "added": [], "alreadyOnCase": ["evt-1"], "notFound": [] })
    );

    // Kept from what the case's detection matched: the event past its retention is kept as the
    // detection kept it, named by it.
    let matched = keep_events(
        &state,
        &admin,
        json!({
            "securityCaseId": case,
            "securityDetectionId": detection,
            "events": [{ "eventUid": "evt-gone", "time": iso(at) }],
        }),
    )
    .await?;
    assert_eq!(matched["added"], json!(["evt-gone"]));
    let snapshot: Value = sqlx::query_scalar(
        r#"SELECT "eventSnapshot" FROM "SecurityCaseEvidence" WHERE "eventUid" = 'evt-gone'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(snapshot["message"], "Failed sign-in for alice");
    assert_eq!(
        snapshot["detection"],
        json!({ "id": detection.to_string(), "name": "Brute force" })
    );
    let said: String = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "SecurityCaseFeed" WHERE "securityCaseId" = $1
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(case)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        said,
        "🔖 Kept 1 security event matched by **Brute force** as evidence."
    );

    // Pat reads security events of the services labelled Payments only: billing's event and
    // the detection's copy of one are not found for him, said the same way, and payments' is
    // kept.
    let pat_user = Uuid::new_v4().to_string();
    let pat = member_headers(&pat_user, &project, "SecurityViewer");
    common::resolver().set_user_tenant_permissions(
        &pat_user,
        &project,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("CreateSecurityCaseEvidence"),
                UserPermission::allow("ReadSecurityCase"),
                UserPermission::allow("ReadSecurityEvent")
                    .with_scope(PermissionScope::Labels)
                    .with_labels([label.to_string()]),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let pats = keep_events(
        &state,
        &pat,
        json!({
            "securityCaseId": case,
            "securityDetectionId": detection,
            "events": [
                { "eventUid": "evt-4", "time": iso(at) },
                { "eventUid": "evt-5", "time": iso(at) },
                { "eventUid": "evt-gone-billing", "time": iso(at) },
            ],
        }),
    )
    .await?;
    assert_eq!(
        pats,
        json!({ "added": ["evt-4"], "alreadyOnCase": [], "notFound": ["evt-5", "evt-gone-billing"] })
    );
    Ok(())
}

/// A change of a case writes what it changes alone: the evidence others keep on the case while the
/// change waits stays as they left it, and a case deleted meanwhile stays deleted.
#[tokio::test]
async fn a_change_of_a_case_leaves_the_evidence_kept_meanwhile_as_it_was_kept() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let state = state_over(
        PgPlatformStore::new(pool.clone(), &PlatformConfig::default()).with_clickhouse(ch.clone()),
    );
    let router = common::router(Arc::clone(&state));
    let at = DateTime::from_timestamp_millis((Utc::now() - Duration::hours(1)).timestamp_millis())
        .ok_or("a time")?;
    for (change, role, is_deleted_meanwhile) in [
        ("ai-response/take-over", "SecurityMember", false),
        ("ai-response/page-now", "SecurityMember", false),
        ("declare-incident", "SecurityMember,IncidentMember", false),
        ("ai-response/take-over", "SecurityMember", true),
        ("ai-response/page-now", "SecurityMember", true),
        ("declare-incident", "SecurityMember,IncidentMember", true),
    ] {
        let project = seed_project(&pool, "", false).await?;
        let project_id = Uuid::parse_str(&project)?;
        let case = seed_case(&pool, project_id).await?;
        let [member, owner, severity, file] = [(); 4].map(|()| Uuid::new_v4());
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
               VALUES ('{member}', 1, '{member}@example.com', 'Member', 'user-{member}'),
                      ('{owner}', 1, '{owner}@example.com', 'Owner', 'user-{owner}');
               INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color",
                   "order", "isCreatedState")
               VALUES (gen_random_uuid(), 1, '{project}', 'Created', 'created-{severity}',
                   '#ef4444', 1, true);
               INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ('{severity}', 1, '{project}', 'High', 'high-{severity}', '#ef4444', 1);
               INSERT INTO "File" ("_id", "version", "projectId", "file", "name", "fileType", "slug")
               VALUES ('{file}', 1, '{project}', 'what was in memory', 'memory.dmp',
                   'application/octet-stream', 'file-{file}');
               UPDATE "SecurityCase" SET "aiResponseState" = 'Working', "aiHoldOutcome" = 'Holding'
               WHERE "_id" = '{case}';"#
        )))
        .execute(&pool)
        .await?;
        let (member, owner) = (member.to_string(), owner.to_string());
        let member = member_headers(&member, &project, role);
        let owner_headers = member_headers(&owner, &project, "ProjectOwner");

        // The owner keeps an event and a file on the case, as the Dashboard sends them.
        let events = ["evt-1", "evt-2"]
            .map(|uid| security_event(&project, project_id, uid, at, "Encoded PowerShell"));
        store_events(&ch, &events).await?;
        let keep = async |uid: &str| -> TestResult {
            let event = json!({ "eventUid": uid, "time": at.to_rfc3339() });
            let body = json!({ "securityCaseId": case, "events": [event] });
            let kept = keep_events(&state, &owner_headers, body).await?;
            assert_eq!(kept["added"], json!([uid]));
            sqlx::query(
                r#"INSERT INTO "SecurityCaseEvidence" ("_id", "version", "projectId",
                       "securityCaseId", "kind", "name", "description", "fileId", "fileName",
                       "createdByUserId", "createdByActorType")
                   VALUES (gen_random_uuid(), 1, $1, $2, 'File', $3, 'Taken before the reboot', $4,
                       'memory.dmp', $5::uuid, 'User')"#,
            )
            .bind(project_id)
            .bind(case)
            .bind(format!("The memory of web-3, with {uid}"))
            .bind(file)
            .bind(&owner)
            .execute(&pool)
            .await?;
            Ok(())
        };
        let evidence = async || -> TestResult<Vec<Value>> {
            let every_row = sqlx::query_scalar(
                r#"SELECT to_jsonb(kept) FROM "SecurityCaseEvidence" kept
                   WHERE "securityCaseId" = $1 ORDER BY "createdAt", "_id""#,
            );
            Ok(every_row.bind(case).fetch_all(&pool).await?)
        };
        keep("evt-1").await?;
        let kept_first = evidence().await?;

        // The member asks for the change, which has read the case when it waits to write it.
        let mut held = pool.begin().await?;
        sqlx::query(r#"SELECT 1 FROM "SecurityCase" WHERE "_id" = $1 FOR NO KEY UPDATE"#)
            .bind(case)
            .execute(&mut *held)
            .await?;
        let path = format!("/api/security-case/{case}/{change}");
        let body = json!({ "incidentSeverityId": severity });
        let changed = send_json(&router, Method::POST, &path, &member, &body);
        let meanwhile = async {
            ou_testkit::until_a_statement_waits(&pool).await?;
            keep("evt-2").await?;
            let kept = evidence().await?;
            if is_deleted_meanwhile {
                sqlx::query(r#"UPDATE "SecurityCase" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
                    .bind(case)
                    .execute(&mut *held)
                    .await?;
            }
            held.commit().await?;
            TestResult::Ok(kept)
        };
        let (changed, kept) = tokio::join!(changed, meanwhile);
        let (changed, kept) = (changed?, kept?);

        let expected = if is_deleted_meanwhile {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::OK
        };
        assert_eq!(changed.status, expected, "{change}: {}", changed.text()?);
        // Two events and two files, each once.
        assert_eq!(kept.len(), 4, "{change}");
        assert_eq!(kept.get(..2), Some(&kept_first[..]), "{change}");
        assert_eq!(evidence().await?, kept, "{change}");
        let is_deleted: bool = sqlx::query_scalar(
            r#"SELECT "deletedAt" IS NOT NULL FROM "SecurityCase" WHERE "_id" = $1"#,
        )
        .bind(case)
        .fetch_one(&pool)
        .await?;
        assert_eq!(is_deleted, is_deleted_meanwhile, "{change}");
    }
    Ok(())
}

/// An erasure request of `project`, filed `minutes_ago`, in `status`, with the worker's
/// `progress`, failed runs and why the last one failed.
async fn seed_erasure_request(
    pool: &PgPool,
    project: Uuid,
    (status, minutes_ago): (&str, i64),
    (progress, attempts, failure_reason): (Value, i32, Option<&str>),
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityUserErasureRequest" ("_id", "projectId", "tokens", "status",
               "requestedAt", "progress", "attempts", "failureReason", "version",
               "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, '[]'::jsonb, $3, NOW() - make_interval(mins => $4), $5, $6, $7, 1,
                   'System', NOW(), NOW() - INTERVAL '5 minutes')"#,
    )
    .bind(id)
    .bind(project)
    .bind(status)
    .bind(i32::try_from(minutes_ago)?)
    .bind(progress)
    .bind(attempts)
    .bind(failure_reason)
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn the_erasure_requests_page_is_told_how_far_each_open_request_has_got() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool, "", false).await?;
    let project_id = Uuid::parse_str(&project)?;
    let none = json!(null);
    let queued =
        seed_erasure_request(&pool, project_id, ("Pending", 1), (none.clone(), 0, None)).await?;
    // Reading the findings: the time of the last one read, never its id.
    let reading = seed_erasure_request(
        &pool,
        project_id,
        ("InProgress", 2),
        (
            json!({
                "toldAt": "2026-12-19T07:00:00.000Z",
                "findings": {
                    "number": 2,
                    "startedAt": "2026-12-19T07:10:00.000Z",
                    "after": { "time": "1766131200123456789", "id": "a-finding-id" },
                    "changed": 4,
                    "unnamed": 3,
                    "isFinal": false,
                    "endedAt": null,
                },
            }),
            0,
            None,
        ),
    )
    .await?;
    // A failed run, twice: it tries again twenty minutes after it was last written.
    let failed = seed_erasure_request(
        &pool,
        project_id,
        ("InProgress", 3),
        (none.clone(), 2, Some(" ClickHouse refused the mutation. ")),
    )
    .await?;
    let told = seed_erasure_request(
        &pool,
        project_id,
        ("InProgress", 4),
        (json!({ "toldAt": "2026-12-19T07:00:00.000Z" }), 0, None),
    )
    .await?;
    // Over, deleted, or another project's: no line.
    seed_erasure_request(&pool, project_id, ("Completed", 5), (none.clone(), 0, None)).await?;
    let deleted =
        seed_erasure_request(&pool, project_id, ("Pending", 6), (none.clone(), 0, None)).await?;
    sqlx::query(r#"UPDATE "SecurityUserErasureRequest" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(deleted)
        .execute(&pool)
        .await?;
    let other = seed_project(&pool, "", false).await?;
    seed_erasure_request(
        &pool,
        Uuid::parse_str(&other)?,
        ("Pending", 1),
        (none, 0, None),
    )
    .await?;

    let state = pg_state(&pool);
    let path = "/api/security-user-erasure-request/progress";
    let answered = ask(&state, (&project, "SecurityViewer"), path, json!({})).await?;
    assert_eq!(answered.status, StatusCode::OK, "{}", answered.text()?);
    assert_eq!(
        answered.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );
    let body: Value = answered.json()?;
    let requests = body["requests"].as_array().ok_or("requests")?;
    // The newest first, as the page lists them.
    let ids: Vec<&str> = requests
        .iter()
        .filter_map(|line| line["requestId"].as_str())
        .collect();
    let expected = [queued, reading, failed, told].map(|id| id.to_string());
    assert_eq!(ids, expected.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(
        requests[0],
        json!({ "requestId": queued.to_string(), "status": "Pending", "stage": null })
    );
    assert_eq!(
        requests[1],
        json!({
            "requestId": reading.to_string(),
            "status": "InProgress",
            "stage": "reading-findings",
            "pass": 2,
            "readUpTo": "2025-12-19T08:00:00.123Z",
        })
    );
    assert!(!body.to_string().contains("a-finding-id"), "{body}");
    assert_eq!(requests[2]["stage"], "retrying");
    assert_eq!(
        requests[2]["failureReason"],
        "ClickHouse refused the mutation."
    );
    let retry_at = requests[2]["retryAt"]
        .as_str()
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .ok_or("retryAt")?;
    // Written five minutes ago, two failed runs: in about fifteen minutes from now.
    let wait = retry_at.with_timezone(&Utc) - Utc::now();
    assert!(
        wait > Duration::minutes(13) && wait <= Duration::minutes(15),
        "{wait}"
    );
    assert_eq!(
        requests[3],
        json!({ "requestId": told.to_string(), "status": "InProgress", "stage": "applying" })
    );

    // One who may not read Erasure Requests is refused in Node's words.
    let refused = ask(&state, (&project, "StatusPageAdmin"), path, json!({})).await?;
    assert_eq!(
        refused.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        refused.text()?
    );
    assert_eq!(
        refused.json()?["error"],
        "Reading how far an erasure has got takes a role that can read Erasure Requests."
    );
    Ok(())
}

/// A host web-3 of `project` at 203.0.113.7, and an active block of 198.51.100.0/24 that ends in
/// an hour.
async fn seed_block_check_project(pool: &PgPool, project: &str) -> TestResult<String> {
    let project_id = Uuid::parse_str(project)?;
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier",
               "hostIpAddresses")
           VALUES ($1, 1, $2, 'web-3', 'web-3', 'host-web-3', '203.0.113.7')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;
    let block = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" ("_id", "version", "projectId", "indicatorType", "value",
               "action", "state", "reach", "expiresAt")
           VALUES ($1, 1, $2, 'IpRange', '198.51.100.0/24', 'Block', 'Active', 'Edge',
               now() + interval '1 hour')"#,
    )
    .bind(block)
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok(block.to_string())
}

/// What checking `body` as `permissions` from 203.0.113.50 is answered with.
async fn check_block(
    state: &Arc<PlatformDomainState>,
    (project, permissions): (&str, &str),
    body: Value,
) -> TestResult<HttpResponse> {
    let user = Uuid::new_v4().to_string();
    let mut headers = member_headers(&user, project, permissions);
    headers.push(("x-forwarded-for", "203.0.113.50"));
    send_json(
        &common::router(Arc::clone(state)),
        Method::POST,
        "/api/security-block/check",
        &headers,
        &body,
    )
    .await
}

#[tokio::test]
async fn a_block_is_checked_before_it_is_made_as_the_block_would_be_told() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool, "", false).await?;
    let covering = seed_block_check_project(&pool, &project).await?;
    let state = pg_state(&pool);
    // A Security Admin who may read hosts: Node names a host only to one who may read it.
    let admin = (project.as_str(), "SecurityAdmin,ReadHost");

    // An address a host holds: what protects it, as one who may read hosts is told it.
    let answered = check_block(&state, admin, json!({ "value": " 203.0.113.7 " })).await?;
    assert_eq!(answered.status, StatusCode::OK, "{}", answered.text()?);
    let body: Value = answered.json()?;
    assert_eq!(body["value"], "203.0.113.7");
    assert_eq!(body["indicatorType"], "IpAddress");
    assert_eq!(body["problem"], Value::Null);
    assert_eq!(body["coveredBy"], Value::Null);
    assert_eq!(body["isWiderThanLargestRange"], false);
    assert_eq!(body["cannotTell"], false);
    assert_eq!(
        body["protection"],
        json!({ "source": "Host", "protectedValue": "203.0.113.7", "name": "web-3" })
    );
    // The caller's own address is not in it.
    assert_eq!(body["yourAddress"], "203.0.113.50");
    assert_eq!(body["isYourAddress"], false);

    // A range that holds the caller's own address.
    let body: Value = check_block(&state, admin, json!({ "value": "203.0.113.0/24" }))
        .await?
        .json()?;
    assert_eq!(body["isYourAddress"], true);
    assert_eq!(body["protection"]["protectedValue"], "203.0.113.7");

    // An address an active block already covers, at the edge where it is asked for.
    let body: Value = check_block(
        &state,
        admin,
        json!({ "value": "198.51.100.9", "reach": "Edge" }),
    )
    .await?
    .json()?;
    assert_eq!(body["coveredBy"]["_id"], covering.as_str());
    assert_eq!(body["coveredBy"]["value"], "198.51.100.0/24");
    assert_eq!(body["coveredBy"]["action"], "Block");
    assert!(body["coveredBy"]["expiresAt"]
        .as_str()
        .is_some_and(|at| at.ends_with('Z')));
    assert_eq!(body["protection"], Value::Null);
    // Everywhere it is not covered: that block holds at the edge only.
    let body: Value = check_block(
        &state,
        admin,
        json!({ "value": "198.51.100.9", "reach": "Everywhere" }),
    )
    .await?
    .json()?;
    assert_eq!(body["coveredBy"], Value::Null);

    // What is wrong with a value is said, and nothing else is read.
    let body: Value = check_block(&state, admin, json!({ "value": "*.evil.example" }))
        .await?
        .json()?;
    assert_eq!(
        body["problem"],
        "Enter the domain without *, such as evil.example. Microsoft Defender blocks the names under a domain along with it."
    );
    assert_eq!(body["protection"], Value::Null);
    let body: Value = check_block(&state, admin, json!({ "value": "" }))
        .await?
        .json()?;
    assert_eq!(body["value"], Value::Null);
    assert_eq!(body["indicatorType"], Value::Null);
    assert_eq!(
        body["problem"],
        "Enter the address, domain, URL or file hash to block."
    );

    // A domain nothing protects.
    let body: Value = check_block(&state, admin, json!({ "value": "evil.example" }))
        .await?
        .json()?;
    assert_eq!(body["indicatorType"], "Domain");
    assert_eq!(body["protection"], Value::Null);
    assert_eq!(body["cannotTell"], false);

    // A Security Member may block, but may not read the project's hosts: told only that the
    // address is the project's own.
    let body: Value = check_block(
        &state,
        (project.as_str(), "SecurityMember"),
        json!({ "value": "203.0.113.7" }),
    )
    .await?
    .json()?;
    assert_eq!(
        body["protection"],
        json!({ "source": "Host", "protectedValue": "203.0.113.7" })
    );

    // One who may not block is refused in Node's words.
    let refused = check_block(
        &state,
        (project.as_str(), "SecurityViewer"),
        json!({ "value": "203.0.113.7" }),
    )
    .await?;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        refused.json()?["error"],
        "Checking an address takes a role that can block addresses."
    );

    // While a source of what the project protects cannot be read, the check cannot tell.
    sqlx::query(r#"ALTER TABLE "NetworkEndpoint" RENAME TO "NetworkEndpointMoved""#)
        .execute(&pool)
        .await?;
    let body: Value = check_block(&state, admin, json!({ "value": "198.18.0.9" }))
        .await?
        .json()?;
    assert_eq!(body["protection"], Value::Null);
    assert_eq!(body["cannotTell"], true);
    Ok(())
}

/// A connection of `project` to `provider`, with `config` and its blocking settings and status.
async fn seed_connection(
    pool: &PgPool,
    project: Uuid,
    (name, provider): (&str, &str),
    config: Value,
    (blocking_settings, blocking_status): (Value, Value),
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" ("_id", "version", "projectId", "name", "provider",
               "config", "secrets", "blockingSettings", "blockingStatus", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, '{}', $6, $7, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(provider)
    .bind(config)
    .bind(blocking_settings)
    .bind(blocking_status)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A project that enforces its blocklist at Cloudflare, an AWS WAF web ACL, a feed of IPv4,
/// Microsoft Defender and CrowdStrike Falcon; a Defender connection with blocking off and a WAF
/// whose connection is gone enforce nothing.
async fn seed_destinations(pool: &PgPool, project: Uuid) -> TestResult<(Uuid, Uuid)> {
    let cloudflare = seed_connection(
        pool,
        project,
        ("Edge", "cloudflare"),
        json!({}),
        (
            json!({ "isEnabled": true, "zoneIds": [] }),
            json!({
                "checkedAt": "2026-12-19T08:00:00.000Z",
                "accountId": "a",
                "plan": "pro",
                "actions": [{ "action": "Block", "choice": { "mechanism": "Lists" }, "isInPlace": true }],
                "zones": [],
                "usage": { "items": 0, "limit": 10000 },
            }),
        ),
    )
    .await?;
    let defender = seed_connection(
        pool,
        project,
        ("Defender prod", "microsoft-defender-xdr"),
        json!({ "blockIndicators": true }),
        (Value::Null, Value::Null),
    )
    .await?;
    seed_connection(
        pool,
        project,
        ("Defender alerts", "microsoft-defender-xdr"),
        json!({ "blockIndicators": false }),
        (Value::Null, Value::Null),
    )
    .await?;
    seed_connection(
        pool,
        project,
        ("Falcon", "crowdstrike-falcon"),
        json!({ "blockIndicators": true }),
        (Value::Null, Value::Null),
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityBlocklistFeed" ("_id", "version", "projectId", "name", "family", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Edge firewall', 'IPv4', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(pool)
    .await?;
    // A web ACL's row keeps its connection (the foreign key deletes it with a deleted connection),
    // so a connection that is gone is one deleted softly: reads leave it out, as Node's did.
    let (cloud, gone) = (Uuid::new_v4(), Uuid::new_v4());
    for (connection, name, deleted_at) in [
        (cloud, "AWS prod", None),
        (gone, "AWS old", Some(Utc::now())),
    ] {
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "createdAt", "updatedAt", "deletedAt")
               VALUES ($1, 1, $2, $3, 'aws', '{}', NOW(), NOW(), $4)"#,
        )
        .bind(connection)
        .bind(project)
        .bind(name)
        .bind(deleted_at)
        .execute(pool)
        .await?;
    }
    for (connection, name) in [(cloud, "prod-alb"), (gone, "gone")] {
        sqlx::query(
            r#"INSERT INTO "SecurityBlockCloudWaf" ("_id", "version", "projectId", "cloudConnectionId",
                   "cloudProvider", "wafId", "name", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'aws', $4, $5, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(connection)
        .bind(format!(
            "arn:aws:wafv2:us-east-1:123456789012:regional/webacl/{name}/a1b2c3d4-5678-90ab-cdef-111111111111"
        ))
        .bind(name)
        .execute(pool)
        .await?;
    }
    Ok((cloudflare, defender))
}

#[tokio::test]
async fn the_blocklist_page_is_told_where_the_blocklist_is_enforced_and_what_each_place_holds(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool, "", false).await?;
    let project_id = Uuid::parse_str(&project)?;
    let (cloudflare, defender) = seed_destinations(&pool, project_id).await?;
    let state = pg_state(&pool);
    let path = "/api/security-block/destinations";
    let answered = ask(&state, (&project, "SecurityViewer"), path, json!({})).await?;
    assert_eq!(answered.status, StatusCode::OK, "{}", answered.text()?);
    let body: Value = answered.json()?;
    assert_eq!(body["cannotTell"], false);
    let destinations = body["destinations"].as_array().ok_or("destinations")?;
    let names: Vec<&str> = destinations
        .iter()
        .filter_map(|destination| destination["name"].as_str())
        .collect();
    assert_eq!(
        names,
        [
            "Cloudflare",
            "AWS WAF (prod-alb)",
            "Edge firewall",
            "Microsoft Defender",
            "CrowdStrike Falcon"
        ]
    );
    assert_eq!(
        destinations[0],
        json!({
            "key": format!("Cloudflare:{cloudflare}"),
            "name": "Cloudflare",
            "provider": "Cloudflare",
            "enforcesOnEveryMachine": false,
            "blocks": ["IpAddress", "IpRange", "Asn"],
            "quarantinesFiles": false,
            "canChallenge": true,
        })
    );
    assert_eq!(destinations[1]["provider"], "AwsWaf");
    assert_eq!(destinations[1]["blocks"], json!(["IpAddress", "IpRange"]));
    assert_eq!(destinations[2]["provider"], "Feed");
    assert_eq!(destinations[2]["canChallenge"], false);
    assert_eq!(
        destinations[3],
        json!({
            "key": format!("MicrosoftDefender:{defender}"),
            "name": "Microsoft Defender",
            "provider": "MicrosoftDefender",
            "enforcesOnEveryMachine": true,
            "blocks": ["IpAddress", "Domain", "Url", "FileSha256", "FileSha1", "FileMd5"],
            "quarantinesFiles": true,
            "canChallenge": false,
        })
    );
    assert_eq!(destinations[4]["blocks"], json!(["FileSha256", "FileMd5"]));

    // One who may not read the blocklist is refused in Node's words.
    let refused = ask(&state, (&project, "StatusPageAdmin"), path, json!({})).await?;
    assert_eq!(
        refused.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        refused.text()?
    );
    assert_eq!(
        refused.json()?["error"],
        "Reading where the blocklist is enforced takes a role that can read the blocklist."
    );
    Ok(())
}

#[tokio::test]
async fn a_cases_plan_reads_the_blocks_in_force_on_its_values_and_where_each_holds() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool, "", false).await?;
    let project_id = Uuid::parse_str(&project)?;
    let (cloudflare, _) = seed_destinations(&pool, project_id).await?;
    let block = Uuid::new_v4();
    for (id, value, expires) in [
        (block, "198.51.100.7", "NOW() + INTERVAL '1 hour'"),
        (Uuid::new_v4(), "198.51.100.8", "NOW() - INTERVAL '1 hour'"),
    ] {
        let sql = format!(
            r#"INSERT INTO "SecurityBlock" ("_id", "version", "projectId", "indicatorType", "value",
                   "action", "state", "reach", "expiresAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'IpAddress', $3, 'Block', 'Active', 'Edge', {expires}, NOW(), NOW())"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(project_id)
            .bind(value)
            .execute(&pool)
            .await?;
    }
    for (name, state, confirmed) in [
        ("Cloudflare", "Applied", "NOW()"),
        ("Edge firewall", "Pending", "NULL"),
        ("AWS WAF (prod-alb)", "Applied", "NOW() - INTERVAL '1 hour'"),
    ] {
        let sql = format!(
            r#"INSERT INTO "SecurityBlockEnforcement" ("_id", "version", "projectId", "securityBlockId",
                   "destinationKey", "provider", "destinationName", "state", "lastConfirmedAt",
                   "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'Test', $5, $6, {confirmed}, NOW(), NOW())"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(block)
            .bind(format!("key:{name}"))
            .bind(name)
            .bind(state)
            .execute(&pool)
            .await?;
    }
    let state = pg_state(&pool);
    let answered = ask(
        &state,
        (&project, "SecurityMember"),
        "/api/security-block/for-values",
        json!({ "values": [" 198.51.100.7 ", "198.51.100.8", "evil.example", 42] }),
    )
    .await?;
    assert_eq!(answered.status, StatusCode::OK, "{}", answered.text()?);
    let body: Value = answered.json()?;
    // Only where a destination holds it now: the WAF's confirmation is an hour old.
    assert_eq!(
        body["blocks"],
        json!([{ "value": "198.51.100.7", "reach": "Edge", "action": "Block", "enforcedAt": ["Cloudflare"] }])
    );
    let holders = body["holders"].as_array().ok_or("holders")?;
    assert_eq!(holders.len(), 5);
    assert_eq!(holders[0]["connectionId"], cloudflare.to_string());
    assert_eq!(holders[1].get("connectionId"), None);
    assert_eq!(body["cannotTell"], false);
    Ok(())
}

/// A block of `value` of `project`, made `days_ago`, in `state`, for `case` when given.
async fn seed_block(
    pool: &PgPool,
    project: Uuid,
    (kind, value, state): (&str, &str, &str),
    days_ago: i32,
    case: Option<Uuid>,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" ("_id", "version", "projectId", "indicatorType", "value",
               "action", "state", "source", "reach", "securityCaseId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'Block', $5, 'Person', 'Edge', $6,
                   NOW() - make_interval(days => $7), NOW())"#,
    )
    .bind(id)
    .bind(project)
    .bind(kind)
    .bind(value)
    .bind(state)
    .bind(case)
    .bind(days_ago)
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn a_case_is_told_which_of_its_addresses_were_blocked_before_it_opened() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool, "", false).await?;
    let project_id = Uuid::parse_str(&project)?;
    let case = seed_case(&pool, project_id).await?;
    // The case opened a day ago.
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "createdAt" = NOW() - INTERVAL '1 day' WHERE "_id" = $1"#,
    )
    .bind(case)
    .execute(&pool)
    .await?;
    let earlier = seed_block(
        &pool,
        project_id,
        ("IpAddress", "198.51.100.7", "Expired"),
        3,
        None,
    )
    .await?;
    seed_block(
        &pool,
        project_id,
        ("IpAddress", "198.51.100.7", "Lifted"),
        2,
        None,
    )
    .await?;
    seed_block(
        &pool,
        project_id,
        ("IpRange", "198.51.100.0/24", "Expired"),
        5,
        None,
    )
    .await?;
    seed_block(
        &pool,
        project_id,
        ("IpAddress", "198.51.100.7", "Expired"),
        40,
        None,
    )
    .await?;
    // The case's own block is no sign the address came back.
    seed_block(
        &pool,
        project_id,
        ("IpAddress", "198.51.100.7", "Active"),
        0,
        Some(case),
    )
    .await?;
    let state = pg_state(&pool);
    let path = "/api/security-block/repeat-offenders";
    let answered = ask(
        &state,
        (&project, "SecurityViewer"),
        path,
        json!({ "values": ["198.51.100.7", "203.0.113.5"], "securityCaseId": case.to_string() }),
    )
    .await?;
    assert_eq!(answered.status, StatusCode::OK, "{}", answered.text()?);
    let body: Value = answered.json()?;
    let offenders = body["offenders"].as_array().ok_or("offenders")?;
    assert_eq!(offenders.len(), 1, "{body}");
    assert_eq!(offenders[0]["value"], "198.51.100.7");
    assert_eq!(offenders[0]["offenceCount"], 2);
    assert_eq!(offenders[0]["suggestedDuration"], "SevenDays");
    assert_eq!(offenders[0]["last"]["value"], "198.51.100.7");
    assert_eq!(offenders[0]["last"]["action"], "Block");
    assert_eq!(offenders[0]["last"]["securityCaseId"], Value::Null);
    let _ = earlier;

    // Without a case: before now, its own block counted too.
    let body: Value = ask(
        &state,
        (&project, "SecurityViewer"),
        path,
        json!({ "values": ["198.51.100.7"] }),
    )
    .await?
    .json()?;
    assert_eq!(body["offenders"][0]["offenceCount"], 3);

    // A case that is not the project's is not found; an id that is none is refused.
    let missing = ask(
        &state,
        (&project, "SecurityViewer"),
        path,
        json!({ "values": ["198.51.100.7"], "securityCaseId": Uuid::new_v4().to_string() }),
    )
    .await?;
    assert_eq!(missing.status, StatusCode::NOT_FOUND, "{}", missing.text()?);
    let bad = ask(
        &state,
        (&project, "SecurityViewer"),
        path,
        json!({ "values": ["198.51.100.7"], "securityCaseId": "case-1" }),
    )
    .await?;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST, "{}", bad.text()?);
    Ok(())
}

/// Whoever a label of a case's incident keeps the case's blocks from is not told of them by what
/// counts the earlier blocks of an address, for a case and for a network of a campaign: the latest
/// is one that they read, or none. How often it was blocked, and the length that is offered for
/// that, are the same for everyone.
#[tokio::test]
async fn who_may_not_read_a_cases_blocks_is_not_told_of_them_as_earlier_ones() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool, "", false).await?;
    let project_id = Uuid::parse_str(&project)?;
    let case = seed_case(&pool, project_id).await?;
    let [payroll, payments, state, severity, incident] = [(); 5].map(|()| Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ('{payroll}', 1, '{project}', 'Payroll', 'payroll', '#0000ff'),
                  ('{payments}', 1, '{project}', 'Payments', 'payments', '#ff0000');
           INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ('{state}', 1, '{project}', 'Created', 'created', '#ff0000', 1);
           INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ('{severity}', 1, '{project}', 'High', 'high', '#ff0000', 1);
           INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
           VALUES ('{incident}', 1, '{project}', 'Salaries copied', 'salaries-copied', '{state}', '{severity}');
           INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ('{incident}', '{payroll}');
           UPDATE "SecurityCase" SET "incidentId" = '{incident}', "caseNumberWithPrefix" = 'CASE-812'
           WHERE "_id" = '{case}';"#
    )))
    .execute(&pool)
    .await?;
    // The address, its range and the network, blocked for the case; before that, the range for none.
    for (kind, value, days_ago, of) in [
        ("IpAddress", "198.51.100.77", 2, Some(case)),
        ("IpRange", "198.51.100.0/24", 5, None),
        ("IpAddress", "203.0.113.9", 2, Some(case)),
        ("Asn", "AS64500", 2, Some(case)),
    ] {
        seed_block(&pool, project_id, (kind, value, "Expired"), days_ago, of).await?;
    }
    let server = pg_state(&pool);
    let role = || UserPermission::allow("SecurityMember");
    for (who, permissions, reads_the_case) in [
        ("who reads the whole project", vec![role()], true),
        (
            "who is blocked from the incident's label",
            vec![
                role(),
                UserPermission::block("SecurityMember").with_labels([payroll.to_string()]),
            ],
            false,
        ),
        (
            "whose role is limited to another label",
            vec![role().with_labels([payments.to_string()])],
            false,
        ),
    ] {
        let user = Uuid::new_v4().to_string();
        let headers = member_headers(&user, &project, "SecurityMember");
        common::resolver().set_user_tenant_permissions(
            &user,
            &project,
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let router = common::router(Arc::clone(&server));
        let answer = |path: &'static str, body: Value| {
            let (router, headers) = (&router, &headers);
            async move {
                let answered = send_json(router, Method::POST, path, headers, &body).await?;
                assert_eq!(
                    answered.status,
                    StatusCode::OK,
                    "{who}: {}",
                    answered.text()?
                );
                let text = answered.text()?;
                for told in ["CASE-812", case.to_string().as_str()] {
                    assert_eq!(text.contains(told), reads_the_case, "{who}: {text}");
                }
                answered.json()
            }
        };

        // Of the address, and of one that was blocked for the case alone.
        let body = json!({ "values": ["198.51.100.77", "203.0.113.9"] });
        let told = answer("/api/security-block/repeat-offenders", body).await?;
        let offenders = told["offenders"].as_array().ok_or("offenders")?;
        let counted: Vec<(&Value, &Value)> = offenders
            .iter()
            .map(|one| (&one["offenceCount"], &one["suggestedDuration"]))
            .collect();
        assert_eq!(
            counted,
            [
                (&json!(2), &json!("SevenDays")),
                (&json!(1), &json!("OneDay"))
            ],
            "{who}: {told}"
        );
        let lasts = [&offenders[0]["last"], &offenders[1]["last"]];
        if reads_the_case {
            assert_eq!(lasts[0]["value"], "198.51.100.77", "{told}");
            assert_eq!(lasts[1]["caseNumber"], "CASE-812", "{told}");
        } else {
            assert_eq!(lasts[0]["value"], "198.51.100.0/24", "{who}: {told}");
            assert_eq!(lasts[1], &Value::Null, "{who}: {told}");
        }

        // Of a range that holds the address, and of the network it is in.
        for network in ["203.0.113.0/24", "AS64500"] {
            let path = "/api/security-event/attack-campaigns/network-check";
            let told = answer(path, json!({ "value": network })).await?;
            assert_eq!(told["repeat"]["offenceCount"], 1, "{who}: {told}");
            assert_eq!(
                told["repeat"]["last"].is_null(),
                !reads_the_case,
                "{who}: {told}"
            );
        }
    }
    // Nor is who may make blocks without reading the blocklist.
    let told = ask(
        &server,
        (&project, "ReadSecurityEvent,CreateSecurityBlock"),
        "/api/security-event/attack-campaigns/network-check",
        json!({ "value": "203.0.113.0/24" }),
    )
    .await?
    .json()?;
    assert_eq!(told["repeat"]["offenceCount"], 1, "{told}");
    assert!(told["repeat"]["last"].is_null(), "{told}");
    Ok(())
}

/// A project with an incident on the host web-1 ("Web 1"), the Docker host docker-2 and the
/// cluster prod-eu ("Prod"), and its security cases: one that declared the incident, closed since;
/// open ones naming web-1 (in another case), prod-eu, or nothing the incident affects; a closed
/// one naming web-1. Returns the project, the incident, the host, the cluster and the cases.
async fn seed_incident_project(pool: &PgPool) -> TestResult<(String, String, [String; 7])> {
    let ids = [(); 14].map(|()| Uuid::new_v4());
    let [project, incident, state, severity, host, docker, cluster, open, closed, priority, declared, naming_host, naming_cluster, naming_nothing] =
        ids;
    let closed_naming = Uuid::new_v4();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{project}', 'Incidents', 'incidents-{s}', 1, 'System', NOW(), NOW());
           INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "createdAt", "updatedAt")
           VALUES ('{state}', 1, '{project}', 'Created', 'created-{s}', '#ef4444', 1, true, NOW(), NOW());
           INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
           VALUES ('{severity}', 1, '{project}', 'High', 'high-{s}', '#ef4444', 1, NOW(), NOW());
           INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "declaredAt", "createdAt", "updatedAt")
           VALUES ('{incident}', 1, '{project}', 'Checkout is down', 'checkout-{s}', '{state}', '{severity}', NOW(), NOW(), NOW());
           INSERT INTO "Host" (_id, version, "projectId", name, slug, "hostIdentifier")
           VALUES ('{host}', 1, '{project}', 'Web 1', 'web-1-{s}', 'web-1');
           INSERT INTO "DockerHost" (_id, version, "projectId", name, slug, "hostIdentifier")
           VALUES ('{docker}', 1, '{project}', 'docker-2', 'docker-2-{s}', 'docker-2');
           INSERT INTO "KubernetesCluster" (_id, version, "projectId", name, slug, "clusterIdentifier")
           VALUES ('{cluster}', 1, '{project}', 'Prod', 'prod-{s}', 'prod-eu');
           INSERT INTO "IncidentHost" ("incidentId", "hostId") VALUES ('{incident}', '{host}');
           INSERT INTO "IncidentDockerHost" ("incidentId", "dockerHostId") VALUES ('{incident}', '{docker}');
           INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId") VALUES ('{incident}', '{cluster}');
           INSERT INTO "SecurityCaseStatus" ("_id", "projectId", "name", "slug", "color", "order", "isNewStatus", "isClosedStatus", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{open}', '{project}', 'New', 'new-{s}', '#ef4444', 1, true, false, 1, 'System', NOW(), NOW()),
                  ('{closed}', '{project}', 'Closed', 'closed-{s}', '#22c55e', 4, false, true, 1, 'System', NOW(), NOW());
           INSERT INTO "SecurityCasePriority" ("_id", "projectId", "name", "slug", "color", "order", "isMediumPriority", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{priority}', '{project}', 'High', 'high-{s}', '#f97316', 2, true, 1, 'System', NOW(), NOW());
           INSERT INTO "SecurityCase" ("_id", "projectId", "title", "caseNumberWithPrefix", "source", "securityCaseStatusId", "securityCasePriorityId", "entities", "lastDetectedAt", "incidentId", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{declared}', '{project}', 'Ransomware on web-1', 'SC-1', 'Manual', '{closed}', '{priority}', '[{{"type": "Host", "value": "web-1"}}]', NOW() - INTERVAL '3 hours', '{incident}', 1, 'System', NOW(), NOW()),
                  ('{naming_host}', '{project}', 'Brute force on web-1', 'SC-2', 'Manual', '{open}', '{priority}', '[{{"type": "User", "value": "root"}}, {{"type": "Host", "value": "WEB-1"}}]', NOW() - INTERVAL '1 hour', NULL, 1, 'System', NOW(), NOW()),
                  ('{naming_cluster}', '{project}', 'Crypto miner in prod-eu', 'SC-3', 'Manual', '{open}', '{priority}', '[{{"type": "KubernetesCluster", "value": "prod-eu"}}]', NOW() - INTERVAL '2 hours', NULL, 1, 'System', NOW(), NOW()),
                  ('{naming_nothing}', '{project}', 'Phishing of ana', 'SC-4', 'Manual', '{open}', '{priority}', '[{{"type": "User", "value": "ana"}}]', NOW(), NULL, 1, 'System', NOW(), NOW()),
                  ('{closed_naming}', '{project}', 'Old scan of web-1', 'SC-5', 'Manual', '{closed}', '{priority}', '[{{"type": "Host", "value": "web-1"}}]', NOW(), NULL, 1, 'System', NOW(), NOW());"#,
        s = project.simple()
    )))
    .execute(pool)
    .await?;
    Ok((
        project.to_string(),
        incident.to_string(),
        [
            host,
            cluster,
            declared,
            naming_host,
            naming_cluster,
            naming_nothing,
            closed_naming,
        ]
        .map(|id| id.to_string()),
    ))
}

#[tokio::test]
async fn an_incident_s_security_card_lists_the_case_that_declared_it_and_the_open_cases_naming_what_it_affects(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, incident, [host, cluster, declared, naming_host, naming_cluster, ..]) =
        seed_incident_project(&pool).await?;
    let state = pg_state(&pool);
    let path = "/api/security-case/incident-security";

    let admin = ask(
        &state,
        (&project, "ProjectAdmin"),
        path,
        json!({ "incidentId": incident }),
    )
    .await?;
    assert_eq!(admin.status, StatusCode::OK, "{}", admin.text()?);
    let body: Value = admin.json()?;
    // The case that declared it, whatever its status, with its priority and where it stands.
    let declared_by = body["declaredBy"].as_array().ok_or("declaredBy")?;
    assert_eq!(declared_by.len(), 1);
    assert_eq!(declared_by[0]["id"], json!(declared));
    assert_eq!(declared_by[0]["number"], json!("SC-1"));
    assert_eq!(declared_by[0]["title"], json!("Ransomware on web-1"));
    assert_eq!(declared_by[0]["priorityName"], json!("High"));
    assert_eq!(declared_by[0]["priorityColor"], json!("#f97316"));
    assert_eq!(declared_by[0]["statusName"], json!("Closed"));
    assert_eq!(declared_by[0]["statusColor"], json!("#22c55e"));
    assert!(declared_by[0]["lastDetectedAt"].is_string());
    // The open cases naming what it affects, the latest detected first, each with the records
    // it names; not the one that declared it, a closed one, or one naming nothing it affects.
    assert_eq!(body["namingItsResourcesCount"], json!(2));
    let naming: Vec<(&str, &Value)> = body["namingItsResources"]
        .as_array()
        .ok_or("namingItsResources")?
        .iter()
        .map(|case| (case["id"].as_str().unwrap_or_default(), &case["resources"]))
        .collect();
    assert_eq!(
        naming,
        vec![
            (
                naming_host.as_str(),
                &json!([{ "kind": "Host", "id": host, "name": "Web 1" }])
            ),
            (
                naming_cluster.as_str(),
                &json!([{ "kind": "KubernetesCluster", "id": cluster, "name": "Prod" }])
            ),
        ]
    );

    // An incident the project does not have is not found; an ID that is none is refused.
    let unknown = ask(
        &state,
        (&project, "ProjectAdmin"),
        path,
        json!({ "incidentId": Uuid::new_v4().to_string() }),
    )
    .await?;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    assert_eq!(
        unknown.json()?,
        json!({ "error": "This incident could not be found." })
    );
    let invalid = ask(
        &state,
        (&project, "ProjectAdmin"),
        path,
        json!({ "incidentId": "web-1" }),
    )
    .await?;
    assert_eq!(invalid.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        invalid.json()?,
        json!({ "error": "A valid incident ID is required." })
    );

    // A member who may not read security cases is told what it takes, and nothing else.
    let member = ask(
        &state,
        (&project, "ReadProjectMonitor"),
        path,
        json!({ "incidentId": incident }),
    )
    .await?;
    assert_eq!(
        member.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        member.text()?
    );
    assert_eq!(
        member.json()?,
        json!({ "error": "Reading security cases takes a Security role, or Project Owner or Project Admin." })
    );
    Ok(())
}

/// A security event of `source` at `at` naming `observables`, of OCSF class `class_uid` and
/// severity `severity_id`.
fn observed_event(
    project: &str,
    source: Uuid,
    at: DateTime<Utc>,
    observables: &[&str],
    (class_uid, severity_id): (i64, i64),
) -> Value {
    let mut event = security_event(project, source, &Uuid::new_v4().to_string(), at, "seen");
    if let Some(fields) = event.as_object_mut() {
        fields.insert("observables".to_string(), json!(observables));
        fields.insert("classUid".to_string(), json!(class_uid));
        fields.insert("severityId".to_string(), json!(severity_id));
    }
    event
}

#[tokio::test]
async fn a_case_s_entities_are_told_how_active_they_were_in_the_events_the_reader_may_read(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let state = state_over(
        PgPlatformStore::new(pool.clone(), &PlatformConfig::default()).with_clickhouse(ch.clone()),
    );
    let project = seed_project(&pool, "", false).await?;
    let project_id = Uuid::parse_str(&project)?;
    // Two services; payments-api is labelled Payments.
    let label = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2, 'Payments', $3, '#000000')"#,
    )
    .bind(label)
    .bind(project_id)
    .bind(format!("payments-{}", label.simple()))
    .execute(&pool)
    .await?;
    let (payments, billing) = (Uuid::new_v4(), Uuid::new_v4());
    for (id, name) in [(payments, "payments-api"), (billing, "billing-api")] {
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("{name}-{}", id.simple()))
        .execute(&pool)
        .await?;
    }
    sqlx::query(r#"INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES ($1, $2)"#)
        .bind(payments)
        .bind(label)
        .execute(&pool)
        .await?;
    let now = DateTime::from_timestamp_millis(Utc::now().timestamp_millis()).ok_or("now")?;
    let ago = |minutes: i64| now - Duration::minutes(minutes);
    let other = Uuid::new_v4().to_string();
    store_events(
        &ch,
        &[
            observed_event(
                &project,
                payments,
                ago(60),
                &["web-1", "10.0.0.5"],
                (1007, 3),
            ),
            observed_event(&project, payments, ago(120), &["web-1"], (2004, 5)),
            observed_event(&project, billing, ago(30), &["web-1", "root"], (3002, 2)),
            // Ten days ago: past the week a lookup reads unless asked for more.
            observed_event(&project, payments, ago(10 * 24 * 60), &["web-1"], (1007, 1)),
            // Another project's.
            observed_event(&other, payments, ago(10), &["web-1"], (1007, 6)),
        ],
    )
    .await?;
    let path = "/api/security-case/entity-activity";
    let values = json!(["web-1", "root", " ", "nobody", 7]);

    // A Project Admin reads every source's events: over the last week, the busiest first.
    let admin = ask(
        &state,
        (&project, "ProjectAdmin"),
        path,
        json!({ "values": values }),
    )
    .await?;
    assert_eq!(admin.status, StatusCode::OK, "{}", admin.text()?);
    assert_eq!(
        admin.json()?,
        json!({
            "hours": 168,
            "activity": [
                {
                    "value": "web-1",
                    "eventCount": 3,
                    "findingCount": 1,
                    "maxSeverityId": 5,
                    "firstSeen": ago(120).to_rfc3339_opts(SecondsFormat::Millis, true),
                    "lastSeen": ago(30).to_rfc3339_opts(SecondsFormat::Millis, true),
                },
                {
                    "value": "root",
                    "eventCount": 1,
                    "findingCount": 0,
                    "maxSeverityId": 2,
                    "firstSeen": ago(30).to_rfc3339_opts(SecondsFormat::Millis, true),
                    "lastSeen": ago(30).to_rfc3339_opts(SecondsFormat::Millis, true),
                },
            ],
        })
    );
    // Asked for thirty days and more, it reads thirty days.
    let month = ask(
        &state,
        (&project, "ProjectAdmin"),
        path,
        json!({ "values": ["web-1"], "hours": "100000" }),
    )
    .await?;
    let month: Value = month.json()?;
    assert_eq!(month["hours"], json!(720));
    assert_eq!(month["activity"][0]["eventCount"], json!(4));

    // Pat reads security events of the services labelled Payments only: billing's events are
    // not counted, and root, named by billing's alone, is not told.
    let pat_user = Uuid::new_v4().to_string();
    let pat = member_headers(&pat_user, &project, "SecurityViewer");
    common::resolver().set_user_tenant_permissions(
        &pat_user,
        &project,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadSecurityEvent")
                .with_scope(PermissionScope::Labels)
                .with_labels([label.to_string()])],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let pats = send_json(
        &common::router(Arc::clone(&state)),
        Method::POST,
        path,
        &pat,
        &json!({ "values": values }),
    )
    .await?;
    assert_eq!(pats.status, StatusCode::OK, "{}", pats.text()?);
    let pats: Value = pats.json()?;
    assert_eq!(pats["activity"].as_array().map(Vec::len), Some(1));
    assert_eq!(pats["activity"][0]["value"], json!("web-1"));
    assert_eq!(pats["activity"][0]["eventCount"], json!(2));
    assert_eq!(pats["activity"][0]["findingCount"], json!(1));

    // A member whose role reads no security events is refused.
    let member = ask(
        &state,
        (&project, "ReadProjectMonitor"),
        path,
        json!({ "values": values }),
    )
    .await?;
    assert_eq!(
        member.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        member.text()?
    );
    Ok(())
}

/// An automatic response policy's action on `value`, made `minutes_ago`.
async fn seed_action(
    pool: &PgPool,
    (project, policy): (Uuid, Uuid),
    (value, outcome, is_trial_run): (&str, &str, bool),
    minutes_ago: i32,
    time_to_block: Option<i32>,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "SecurityAutomaticResponseAction" ("_id", "version", "projectId",
               "securityAutomaticResponsePolicyId", "value", "outcome", "isTrialRun", "appliedAt",
               "timeToBlockInSeconds", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6,
                   CASE WHEN $7::integer IS NULL THEN NULL ELSE NOW() - make_interval(mins => $8) END,
                   $7, NOW() - make_interval(mins => $8), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(policy)
    .bind(value)
    .bind(outcome)
    .bind(is_trial_run)
    .bind(time_to_block)
    .bind(minutes_ago)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn the_automatic_response_page_reads_each_policy_what_it_did_and_where_it_blocks(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool, "", false).await?;
    let project_id = Uuid::parse_str(&project)?;
    seed_destinations(&pool, project_id).await?;
    // The project's own copy of a library rule Password Guessing acts on, in real time.
    let rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DetectionRule" ("_id", "version", "projectId", "name", "sigmaRuleYaml",
               "isEnabled", "isRealTime", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Our brute force rule', 'title: x
id: acf2a37e-301a-46de-87c7-d4343f3a8445
', TRUE, TRUE, NOW(), NOW())"#,
    )
    .bind(rule)
    .bind(project_id)
    .execute(&pool)
    .await?;
    // Password Guessing in its trial run, two days in; a policy of the project's own, on.
    let ana = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "name", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Ana', NOW(), NOW())"#,
    )
    .bind(ana)
    .bind(format!("ana-{ana}@example.com"))
    .bind(format!("ana-{ana}"))
    .execute(&pool)
    .await?;
    let guessing = Uuid::new_v4();
    let own = Uuid::new_v4();
    for (id, kind, name, mode, ago, turned_on_by) in [
        (
            guessing,
            "PasswordGuessing",
            "Password Guessing",
            "TrialRun",
            3,
            None,
        ),
        (own, "Custom", "Admin probes", "On", 5, Some(ana)),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityAutomaticResponsePolicy" ("_id", "version", "projectId", "kind",
                   "name", "mode", "matchConditions", "trialStartedAt", "trialEndsAt",
                   "turnedOnByUserId", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, '{"mitreTechniques": ["t1110", "nope"]}',
                       NOW() - INTERVAL '2 days', NOW() + INTERVAL '5 days', $6,
                       NOW() - make_interval(days => $7), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(kind)
        .bind(name)
        .bind(mode)
        .bind(turned_on_by)
        .bind(ago)
        .execute(&pool)
        .await?;
    }
    seed_action(
        &pool,
        (project_id, guessing),
        ("198.51.100.7", "Blocked", true),
        60,
        None,
    )
    .await?;
    seed_action(
        &pool,
        (project_id, guessing),
        ("198.51.100.8", "SparedSignedIn", true),
        60,
        None,
    )
    .await?;
    seed_action(
        &pool,
        (project_id, guessing),
        ("203.0.113.10", "StoppedAtLimit", true),
        240,
        None,
    )
    .await?;
    seed_action(
        &pool,
        (project_id, guessing),
        ("203.0.113.11", "StoppedAtLimit", true),
        235,
        None,
    )
    .await?;
    seed_action(
        &pool,
        (project_id, guessing),
        ("203.0.113.12", "StoppedAtLimit", true),
        120,
        None,
    )
    .await?;
    seed_action(
        &pool,
        (project_id, own),
        ("198.51.100.9", "Blocked", false),
        10,
        Some(42),
    )
    .await?;
    seed_action(
        &pool,
        (project_id, own),
        ("10.0.0.1", "SparedProtected", false),
        10,
        None,
    )
    .await?;

    let state = pg_state(&pool);
    let path = "/api/security-automatic-response-policy/overview";
    let answered = ask(&state, (&project, "ProjectOwner"), path, json!({})).await?;
    assert_eq!(answered.status, StatusCode::OK, "{}", answered.text()?);
    let body: Value = answered.json()?;
    let policies = body["policies"].as_array().ok_or("policies")?;
    let kinds: Vec<&str> = policies
        .iter()
        .filter_map(|policy| policy["kind"].as_str())
        .collect();
    // The ready ones first, made Off the first time they are read; then the project's own.
    assert_eq!(
        kinds,
        [
            "Scanners",
            "PasswordGuessing",
            "KnownBadAddresses",
            "Custom"
        ]
    );
    assert_eq!(policies[0]["mode"], "Off");
    assert_eq!(policies[0]["trialState"], "NotStarted");
    assert_eq!(
        policies[0]["description"],
        "Challenges an address that probes your app for weaknesses, such as /.env, /wp-admin or path traversal, while every request it sent was turned away."
    );
    assert_eq!(policies[0]["rules"].as_array().map(Vec::len), Some(5));
    let made: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityAutomaticResponsePolicy" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(made, 4);

    let guessing_json = &policies[1];
    assert_eq!(guessing_json["_id"], guessing.to_string());
    assert_eq!(guessing_json["trialState"], "Running");
    assert_eq!(guessing_json["trialDaysLeft"], 5);
    assert_eq!(guessing_json["trialSummary"]["wouldActOn"], 1);
    assert_eq!(guessing_json["trialSummary"]["sparedSignedIn"], 1);
    assert_eq!(guessing_json["trialSummary"]["wouldHaveStopped"], 2);
    assert_eq!(
        guessing_json["trialSummary"]["wouldHaveStoppedAddresses"],
        3
    );
    assert_eq!(
        guessing_json["matchConditions"]["mitreTechniques"],
        json!(["T1110"])
    );
    assert_eq!(
        guessing_json["rules"][0],
        json!({
            "libraryRuleId": "acf2a37e-301a-46de-87c7-d4343f3a8445",
            "title": "Our brute force rule",
            "detectionRuleId": rule.to_string(),
            "state": "RealTime",
        })
    );
    assert_eq!(guessing_json["rules"][1]["state"], "Missing");

    let own_json = &policies[3];
    assert_eq!(own_json["turnedOnBy"], "Ana");
    assert_eq!(own_json["trialState"], "Skipped");
    assert_eq!(own_json["lastWeek"], json!({ "acted": 1, "spared": 1 }));
    assert_eq!(own_json["timeToBlock"]["count"], 1);
    assert_eq!(own_json["timeToBlock"]["p50InSeconds"], 42);
    assert_eq!(
        own_json["timeToBlock"]["days"].as_array().map(Vec::len),
        Some(30)
    );
    assert_eq!(own_json["rules"], json!([]));

    // Where a policy's blocks are enforced: an endpoint product holds an address only when it is
    // blocked everywhere, which a policy never asks.
    let destinations: Vec<&str> = body["destinations"]
        .as_array()
        .ok_or("destinations")?
        .iter()
        .filter_map(|destination| destination["name"].as_str())
        .collect();
    assert_eq!(
        destinations,
        ["Cloudflare", "AWS WAF (prod-alb)", "Edge firewall"]
    );
    assert_eq!(body["destinations"][0]["canChallenge"], true);
    assert_eq!(body["destinations"][2]["canChallenge"], false);
    assert_eq!(body["destinationsCannotTell"], false);
    assert_eq!(body["blocksThisHour"], 1);
    assert_eq!(body["maxBlocksPerHour"], 50);
    assert_eq!(body["pagedThisHour"], false);

    // Read again, the ready policies are not made twice.
    ask(&state, (&project, "ProjectOwner"), path, json!({})).await?;
    let made: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityAutomaticResponsePolicy" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(made, 4);

    // One who may not read the policies is refused in Node's words.
    let refused = ask(&state, (&project, "StatusPageAdmin"), path, json!({})).await?;
    assert_eq!(
        refused.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        refused.text()?
    );
    assert_eq!(
        refused.json()?["error"],
        "Reading automatic response policies takes a role that can read playbooks."
    );
    Ok(())
}
