//! The Security product's own routes on the test PostgreSQL and ClickHouse, answered as Node's
//! answer them: what pasted log lines become, what the detection rules page says of events no
//! rule judged or could count, and what the Protected Entities page lists of what OneUptime
//! protects by itself.

mod common;

use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, Utc};
use common::{member_headers, send_json, HttpResponse, TestResult};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::*;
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
        Arc::new(InMemoryHealthProbe::default()),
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
        refused.json()?["message"],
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
