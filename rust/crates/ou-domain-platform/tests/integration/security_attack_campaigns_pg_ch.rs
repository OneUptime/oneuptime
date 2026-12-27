//! Integration tests for all 6 Attack Campaigns routes against real PostgreSQL (with
//! `SecurityBlockHooks` registered) and real ClickHouse:
//!
//! - `POST /api/security-event/attack-campaigns`
//! - `POST /api/security-event/attack-campaigns/block-check`
//! - `POST /api/security-event/attack-campaigns/block`
//! - `POST /api/security-event/attack-campaigns/network-check`
//! - `POST /api/security-event/attack-campaigns/network-challenge`
//! - `POST /api/security-event/attack-campaigns/of-case-address`
use crate::common;
use crate::common::{member_headers, send_json, HttpResponse, TestResult};
use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::state::*;
use ou_jobs::PgJobQueue;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

fn build_hooked_state(pool: &PgPool, ch: ClickHouseClient) -> TestResult<Arc<PlatformDomainState>> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(
            Some(pool.clone()),
            Some(Arc::new(LocalCacheBackend::new(100))),
        ),
    )?;
    let hooked = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let store = PgPlatformStore::new(pool.clone(), &PlatformConfig::default()).with_clickhouse(ch);
    let mut state = PlatformDomainState::with_components(
        PlatformConfig::default(),
        Arc::new(store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    );
    state.hooked_service = Some(hooked);
    Ok(Arc::new(state))
}

async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'Campaigns Test', $2, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("campaigns-{}", project_id.simple()))
    .execute(pool)
    .await?;
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    Ok(project_id)
}

async fn post_as(
    state: &Arc<PlatformDomainState>,
    project_id: Uuid,
    permissions: &str,
    path: &str,
    body: Value,
) -> TestResult<HttpResponse> {
    let user_id = Uuid::new_v4().to_string();
    send_json(
        &common::router(Arc::clone(state)),
        Method::POST,
        path,
        &member_headers(&user_id, &project_id.to_string(), permissions),
        &body,
    )
    .await
}

async fn store_events(ch: &ClickHouseClient, rows: &[Value]) -> TestResult {
    let body: String = rows.iter().map(|row| format!("{row}\n")).collect();
    ch.insert_json_each_row_bytes("SecurityEventItemV1", body.as_bytes())
        .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn http_attack_event(
    project_id: Uuid,
    ip: &str,
    outcome: &str,
    severity_id: i32,
    target: &str,
    time: DateTime<Utc>,
    attributes: Value,
) -> Value {
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(time),
        "projectId": project_id.to_string(),
        "primaryEntityId": project_id.to_string(),
        "primaryEntityType": "Unknown",
        "time": format_clickhouse_datetime64(time),
        "eventUid": Uuid::new_v4().to_string(),
        "categoryUid": 4,
        "categoryName": "Network Activity",
        "classUid": 4002,
        "className": "HTTP Activity",
        "activityName": "HTTP Request",
        "severityId": severity_id,
        "severityName": "High",
        "statusName": "Failure",
        "message": format!("Web attack from {ip} to {target}"),
        "vendorName": "Cloudflare",
        "productName": "WAF",
        "ruleId": "", "ruleName": "",
        "mitreTactics": [], "mitreTechniques": [],
        "principalUser": "",
        "principalHost": "",
        "principalIp": ip,
        "principalProcess": "",
        "processName": "", "processPath": "", "processCommandLine": "",
        "parentProcessName": "", "parentProcessPath": "", "parentProcessCommandLine": "",
        "targetUser": "", "targetHost": "", "targetIp": "", "targetPort": 443,
        "targetResource": target,
        "observables": [ip],
        "traceId": "", "spanId": "", "sessionId": "",
        "requestOutcome": outcome,
        "attributes": attributes,
        "retentionDate": format_clickhouse_datetime(time + Duration::days(30)),
    })
}

fn signed_in_event(project_id: Uuid, user: &str, ip: &str, time: DateTime<Utc>) -> Value {
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(time),
        "projectId": project_id.to_string(),
        "primaryEntityId": project_id.to_string(),
        "primaryEntityType": "Unknown",
        "time": format_clickhouse_datetime64(time),
        "eventUid": Uuid::new_v4().to_string(),
        "categoryUid": 3,
        "categoryName": "Identity & Access Management",
        "classUid": 3002,
        "className": "Authentication",
        "activityName": "Logon",
        "severityId": 1,
        "severityName": "Informational",
        "statusName": "Success",
        "message": format!("User {user} signed in from {ip}"),
        "vendorName": "Okta",
        "productName": "SSO",
        "ruleId": "", "ruleName": "",
        "mitreTactics": [], "mitreTechniques": [],
        "principalUser": user,
        "principalHost": "",
        "principalIp": ip,
        "principalProcess": "",
        "processName": "", "processPath": "", "processCommandLine": "",
        "parentProcessName": "", "parentProcessPath": "", "parentProcessCommandLine": "",
        "targetUser": "", "targetHost": "", "targetIp": "", "targetPort": 0, "targetResource": "",
        "observables": [user, ip],
        "traceId": "", "spanId": "", "sessionId": "", "requestOutcome": "",
        "attributes": {},
        "retentionDate": format_clickhouse_datetime(time + Duration::days(30)),
    })
}

async fn seed_cloudflare_blocking_connection(pool: &PgPool, project_id: Uuid) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" (
               "_id", "version", "projectId", "name", "provider", "isEnabled",
               "config", "secrets", "blockingSettings", "blockingStatus",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Cloudflare', 'cloudflare', true, '{}', '{}', $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({ "isEnabled": true }))
    .bind(json!({
        "checkedAt": "2026-10-20T00:00:00.000Z",
        "actions": [
            {
                "action": "Block",
                "isInPlace": true,
                "choice": { "mechanism": "IpLists" }
            },
            {
                "action": "Challenge",
                "isInPlace": true,
                "choice": { "mechanism": "IpLists" }
            }
        ]
    }))
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn attack_campaigns_by_address_and_network_with_blocks_and_window_validation() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let state = build_hooked_state(&pool, ch.clone())?;
    let project_id = seed_project(&pool).await?;
    let now = Utc::now();

    // Seed an active block covering 203.0.113.0/24.
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" (
               "_id", "version", "projectId", "value", "indicatorType", "action", "reach",
               "state", "source", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, '203.0.113.0/24', 'IpRange', 'Block', 'Edge', 'Active', 'Person', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    store_events(
        &ch,
        &[
            http_attack_event(
                project_id,
                "203.0.113.10",
                "Reached Database",
                4,
                "GET /items?id=1' OR 1=1",
                now - Duration::hours(2),
                json!({
                    "web.attack.kind": "sql-injection",
                    "user_agent.original": "sqlmap/1.8",
                    "cloudflare.client.asn": "14061",
                    "cloudflare.client.asn_name": "DIGITALOCEAN-ASN",
                }),
            ),
            http_attack_event(
                project_id,
                "203.0.113.11",
                "Rejected",
                2,
                "GET /../../etc/passwd",
                now - Duration::hours(1),
                json!({
                    "web.attack.kind": "path-traversal",
                    "user_agent.original": "sqlmap/1.8",
                    "cloudflare.client.asn": "14061",
                    "cloudflare.client.asn_name": "DIGITALOCEAN-ASN",
                }),
            ),
            http_attack_event(
                project_id,
                "198.51.100.5",
                "Errored",
                3,
                "GET /login",
                now - Duration::minutes(30),
                json!({
                    "web.attack.kind": "log4shell",
                    "user_agent.original": "curl/8.0",
                }),
            ),
            http_attack_event(
                project_id,
                "",
                "Rejected",
                2,
                "GET /.env",
                now - Duration::minutes(15),
                json!({
                    "web.attack.kind": "sensitive-file",
                    "oneuptime.request.client_address_hidden": "scrub-rule",
                }),
            ),
        ],
    )
    .await?;

    // 1. Default (by address) as SecurityViewer (reads Blocklist too).
    let by_addr = post_as(
        &state,
        project_id,
        "SecurityViewer",
        "/api/security-event/attack-campaigns",
        json!({}),
    )
    .await?;
    assert_eq!(by_addr.status, StatusCode::OK);
    let body = by_addr.json()?;
    let campaigns = body["campaigns"].as_array().ok_or("campaigns array")?;
    assert_eq!(campaigns.len(), 4);
    assert_eq!(campaigns[0]["sourceIp"], "203.0.113.10");
    assert_eq!(campaigns[0]["worstOutcome"], "Reached Database");
    assert_eq!(campaigns[0]["asn"], "AS14061");
    assert_eq!(campaigns[0]["asnName"], "DIGITALOCEAN-ASN");
    assert_eq!(campaigns[0]["block"]["value"], "203.0.113.0/24");
    assert_eq!(campaigns[0]["block"]["action"], "Block");
    assert_eq!(campaigns[1]["sourceIp"], "198.51.100.5");
    assert_eq!(campaigns[1]["worstOutcome"], "Errored");
    assert!(campaigns[1].get("block").is_none());
    let hidden_row = campaigns
        .iter()
        .find(|c| c["sourceIp"] == "")
        .ok_or("hidden row")?;
    assert_eq!(hidden_row["hiddenAddressCount"], 1);

    // 2. Caller with SecurityEvent read only (no SecurityBlock read) gets campaigns without `block`.
    let no_blocklist = post_as(
        &state,
        project_id,
        "ReadSecurityEvent",
        "/api/security-event/attack-campaigns",
        json!({}),
    )
    .await?;
    assert_eq!(no_blocklist.status, StatusCode::OK);
    let no_bl_campaigns = no_blocklist.json()?["campaigns"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(no_bl_campaigns.len(), 4);
    assert!(no_bl_campaigns.iter().all(|c| c.get("block").is_none()));

    // 3. Group by network -> AS14061 merges .10 & .11, 198.51.100.0/24 is Range, "" is hidden.
    let by_net = post_as(
        &state,
        project_id,
        "SecurityViewer",
        "/api/security-event/attack-campaigns",
        json!({ "groupBy": "network" }),
    )
    .await?;
    assert_eq!(by_net.status, StatusCode::OK);
    let net_body = by_net.json()?;
    let networks = net_body["networks"].as_array().ok_or("networks array")?;
    assert_eq!(networks.len(), 3);
    assert_eq!(networks[0]["network"], "AS14061");
    assert_eq!(networks[0]["kind"], "Asn");
    assert_eq!(networks[0]["asnName"], "DIGITALOCEAN-ASN");
    assert_eq!(networks[0]["addressCount"], 2);
    assert_eq!(networks[0]["requestCount"], 2);
    assert_eq!(networks[0]["ranges"][0]["range"], "203.0.113.0/24");
    assert_eq!(networks[1]["network"], "198.51.100.0/24");
    assert_eq!(networks[1]["kind"], "Range");
    assert_eq!(networks[2]["network"], "");

    // 4. Inverted window -> 400.
    let bad = post_as(
        &state,
        project_id,
        "SecurityViewer",
        "/api/security-event/attack-campaigns",
        json!({
            "startTime": (now - Duration::hours(1)).to_rfc3339(),
            "endTime": (now - Duration::hours(2)).to_rfc3339(),
        }),
    )
    .await?;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    Ok(())
}

#[tokio::test]
async fn attack_campaigns_block_check_and_block_create_real_rows_and_skip_protected_signed_in(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(
        fresh_clickhouse_tables(&["SecurityEventItemV1", "SpanItemV3", "LogItemV3"]).await?
    );
    let state = build_hooked_state(&pool, ch.clone())?;
    let project_id = seed_project(&pool).await?;
    let now = Utc::now();

    // Already-blocked range 203.0.113.0/24.
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" (
               "_id", "version", "projectId", "value", "indicatorType", "action", "reach",
               "state", "source", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, '203.0.113.0/24', 'IpRange', 'Block', 'Edge', 'Active', 'Person', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Protected address 198.51.100.50.
    sqlx::query(
        r#"INSERT INTO "SecurityProtectedEntity" (
               "_id", "version", "projectId", "entityType", "value", "description",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'IP Address', '198.51.100.50', 'Corp VPN', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Signed-in user address 198.51.100.60 in ClickHouse.
    store_events(
        &ch,
        &[signed_in_event(
            project_id,
            "alice@example.com",
            "198.51.100.60",
            now - Duration::hours(3),
        )],
    )
    .await?;

    let values = json!([
        "203.0.113.10",
        "198.51.100.50",
        "198.51.100.60",
        "198.51.100.70",
        "not-an-ip",
    ]);

    // 1. block-check returns exact standings.
    let checked = post_as(
        &state,
        project_id,
        "SecurityMember",
        "/api/security-event/attack-campaigns/block-check",
        json!({ "values": values }),
    )
    .await?;
    assert_eq!(checked.status, StatusCode::OK);
    let check_body = checked.json()?;
    let items = check_body["addresses"].as_array().ok_or("addresses")?;
    assert_eq!(items.len(), 5);
    assert_eq!(items[0]["standing"], "AlreadyBlocked");
    assert_eq!(items[0]["coveredBy"], "203.0.113.0/24");
    assert_eq!(items[1]["standing"], "Protected");
    assert_eq!(items[2]["standing"], "SignedIn");
    assert_eq!(items[2]["users"][0]["name"], "alice@example.com");
    assert_eq!(items[3]["standing"], "Blockable");
    assert_eq!(items[4]["standing"], "Refused");

    // 2. block with UntilLifted is refused (campaigns only accept expiring durations).
    let until_lifted = post_as(
        &state,
        project_id,
        "SecurityAdmin",
        "/api/security-event/attack-campaigns/block",
        json!({ "values": ["198.51.100.70"], "duration": "UntilLifted" }),
    )
    .await?;
    assert_eq!(until_lifted.status, StatusCode::BAD_REQUEST);

    // 3. block creates a real SecurityBlock row ONLY for 198.51.100.70 and leaves all others out.
    let blocked = post_as(
        &state,
        project_id,
        "SecurityMember",
        "/api/security-event/attack-campaigns/block",
        json!({
            "values": values,
            "duration": "SevenDays",
            "reason": "Campaign scanner",
        }),
    )
    .await?;
    assert_eq!(blocked.status, StatusCode::OK);
    let block_body = blocked.json()?;
    let results = block_body["addresses"].as_array().ok_or("addresses")?;
    assert_eq!(results[0]["standing"], "AlreadyBlocked");
    assert_eq!(results[1]["standing"], "Protected");
    assert_eq!(results[2]["standing"], "SignedIn");
    assert_eq!(results[3]["standing"], "Blocked");
    assert_eq!(results[4]["standing"], "Refused");

    // Verify real DB row created through SecurityBlockHooks.
    let created: (String, String, String, String, String, Option<String>) = sqlx::query_as(
        r#"SELECT "value", "indicatorType", "action", "reach", "state", "reason"
           FROM "SecurityBlock"
           WHERE "projectId" = $1 AND "value" = '198.51.100.70' AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        created,
        (
            "198.51.100.70".to_string(),
            "IpAddress".to_string(),
            "Block".to_string(),
            "Edge".to_string(),
            "Active".to_string(),
            Some("Campaign scanner".to_string()),
        )
    );
    Ok(())
}

/// A block leaves out an address OneUptime cannot tell from a signed-in user's, saying why. Where
/// the requests of signed-in users hold no address at all it can tell of none: whoever blocks is
/// told so, and a network is not challenged.
#[tokio::test]
async fn attack_campaigns_say_what_cannot_be_told_of_signed_in_users() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(
        fresh_clickhouse_tables(&["SecurityEventItemV1", "SpanItemV3", "LogItemV3"]).await?
    );
    let state = build_hooked_state(&pool, ch.clone())?;
    let at = Utc::now() - Duration::hours(3);
    let app_with = async |recorded: Value| -> TestResult<Uuid> {
        let project = seed_project(&pool).await?;
        seed_cloudflare_blocking_connection(&pool, project).await?;
        let mut attributes = recorded;
        attributes["enduser.id"] = json!("alice@example.com");
        let request = json!({
            "_id": Uuid::now_v7(),
            "projectId": project,
            "primaryEntityId": project,
            "startTime": format_clickhouse_datetime64(at),
            "endTime": format_clickhouse_datetime64(at),
            "durationUnixNano": 5_000_000,
            "traceId": "0af7651916cd43dd8448eb211c80319c",
            "spanId": "b7ad6b7169203331",
            "name": "GET /orders",
            "kind": "SPAN_KIND_SERVER",
            "attributes": attributes,
            "createdAt": format_clickhouse_datetime(at),
            "retentionDate": format_clickhouse_datetime(at + Duration::days(60)),
        });
        ch.insert_json_each_row_bytes("SpanItemV3", request.to_string().as_bytes())
            .await?;
        Ok(project)
    };
    let ask = async |project: Uuid, path: &str, body: Value| -> TestResult<Value> {
        let path = format!("/api/security-event/attack-campaigns/{path}");
        let answer = post_as(&state, project, "SecurityMember", &path, body).await?;
        assert_eq!(answer.status, StatusCode::OK);
        answer.json()
    };
    let says = |answer: &Value, sentence: &str| {
        assert!(answer.as_str().is_some_and(|text| text.contains(sentence)));
    };
    let values = json!({ "values": ["198.51.100.70", "198.51.100.71"], "duration": "SevenDays" });

    let project = app_with(json!({
        "network.peer.address": "203.0.113.5",
        "http.request.header.x-forwarded-for": "198.51.100.70",
    }))
    .await?;
    for (path, other) in [("block-check", "Blockable"), ("block", "Blocked")] {
        let answer = ask(project, path, values.clone()).await?;
        let addresses = &answer["addresses"];
        assert_eq!(addresses[0]["standing"], "CannotTell", "{path}");
        says(&addresses[0]["problem"], "alice@example.com");
        assert_eq!(addresses[1]["standing"], other, "{path}");
    }

    let project = app_with(json!({ "url.path": "/orders" })).await?;
    let check = ask(project, "block-check", values).await?;
    says(&check["signedInUnknownReason"], "hold no client address");
    let network = json!({ "value": "198.51.100.0/24" });
    let network = ask(project, "network-check", network).await?;
    assert_eq!(network["standing"], "Unchecked");
    says(&network["problem"], "hold no client address");
    Ok(())
}

#[tokio::test]
async fn attack_campaigns_network_check_and_challenge_ranges_and_asn() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(
        fresh_clickhouse_tables(&["SecurityEventItemV1", "SpanItemV3", "LogItemV3"]).await?
    );
    let state = build_hooked_state(&pool, ch.clone())?;
    let project_id = seed_project(&pool).await?;
    let now = Utc::now();

    // 1. Before Cloudflare is connected -> NotHeld.
    let not_held = post_as(
        &state,
        project_id,
        "SecurityMember",
        "/api/security-event/attack-campaigns/network-check",
        json!({ "value": "198.51.100.0/24" }),
    )
    .await?;
    assert_eq!(not_held.status, StatusCode::OK);
    assert_eq!(not_held.json()?["standing"], "NotHeld");

    // Connect Cloudflare with Challenge enabled.
    seed_cloudflare_blocking_connection(&pool, project_id).await?;

    // Seed protected IP in 192.0.2.0/24 and signed-in IP in 203.0.113.0/24, plus 2 ASN attack events.
    sqlx::query(
        r#"INSERT INTO "SecurityProtectedEntity" (
               "_id", "version", "projectId", "entityType", "value", "description",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'IP Address', '192.0.2.10', 'Origin Server', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    store_events(
        &ch,
        &[
            signed_in_event(
                project_id,
                "bob@example.com",
                "203.0.113.55",
                now - Duration::hours(1),
            ),
            http_attack_event(
                project_id,
                "198.51.100.10",
                "Rejected",
                2,
                "GET /.env",
                now - Duration::hours(2),
                json!({ "cloudflare.client.asn": "14061" }),
            ),
            http_attack_event(
                project_id,
                "198.51.100.11",
                "Rejected",
                2,
                "GET /.git/config",
                now - Duration::hours(1),
                json!({ "cloudflare.client.asn": "14061" }),
            ),
        ],
    )
    .await?;

    // 2. Clean /24 is Challengeable -> network-challenge creates real SecurityBlock -> re-check is AlreadyCovered.
    let check_clean = post_as(
        &state,
        project_id,
        "SecurityMember",
        "/api/security-event/attack-campaigns/network-check",
        json!({ "value": "198.51.100.0/24" }),
    )
    .await?;
    assert_eq!(check_clean.status, StatusCode::OK);
    let clean_body = check_clean.json()?;
    assert_eq!(
        clean_body["standing"], "Challengeable",
        "unexpected clean_body: {clean_body}"
    );
    assert_eq!(clean_body["holders"], json!(["Cloudflare"]));

    let challenge_clean = post_as(
        &state,
        project_id,
        "SecurityMember",
        "/api/security-event/attack-campaigns/network-challenge",
        json!({
            "value": "198.51.100.0/24",
            "duration": "OneDay",
            "reason": "Rotating scanner range",
        }),
    )
    .await?;
    assert_eq!(challenge_clean.status, StatusCode::OK);
    let challenged_body = challenge_clean.json()?;
    assert_eq!(challenged_body["value"], "198.51.100.0/24");
    assert!(!challenged_body["blockId"].as_str().unwrap_or("").is_empty());
    assert_eq!(challenged_body["holders"], json!(["Cloudflare"]));

    let recheck = post_as(
        &state,
        project_id,
        "SecurityMember",
        "/api/security-event/attack-campaigns/network-check",
        json!({ "value": "198.51.100.0/24" }),
    )
    .await?;
    assert_eq!(recheck.json()?["standing"], "AlreadyCovered");

    // 3. Protected range -> Protected; Signed-in range -> SignedIn; Wide /20 as Member -> NeedsSecurityAdmin.
    let check_prot = post_as(
        &state,
        project_id,
        "SecurityAdmin",
        "/api/security-event/attack-campaigns/network-check",
        json!({ "value": "192.0.2.0/24" }),
    )
    .await?;
    assert_eq!(check_prot.json()?["standing"], "Protected");

    let check_signed_in = post_as(
        &state,
        project_id,
        "SecurityAdmin",
        "/api/security-event/attack-campaigns/network-check",
        json!({ "value": "203.0.113.0/24" }),
    )
    .await?;
    assert_eq!(check_signed_in.json()?["standing"], "SignedIn");

    let check_wide_member = post_as(
        &state,
        project_id,
        "SecurityMember",
        "/api/security-event/attack-campaigns/network-check",
        json!({ "value": "198.51.96.0/20" }),
    )
    .await?;
    assert_eq!(check_wide_member.json()?["standing"], "NeedsSecurityAdmin");

    // 4. ASN AS14061: Member -> NeedsSecurityAdmin; Admin -> Unchecked; challenge requires acknowledgesUnchecked.
    let check_asn_member = post_as(
        &state,
        project_id,
        "SecurityMember",
        "/api/security-event/attack-campaigns/network-check",
        json!({ "value": "AS14061" }),
    )
    .await?;
    assert_eq!(check_asn_member.json()?["standing"], "NeedsSecurityAdmin");

    let check_asn_admin = post_as(
        &state,
        project_id,
        "SecurityAdmin",
        "/api/security-event/attack-campaigns/network-check",
        json!({ "value": "AS14061" }),
    )
    .await?;
    let asn_body = check_asn_admin.json()?;
    assert_eq!(asn_body["standing"], "Unchecked");
    assert_eq!(asn_body["uncheckedReason"], "Asn");
    assert_eq!(asn_body["seenAddressCount"], 2);

    // Without acknowledgesUnchecked -> 400.
    let unacked = post_as(
        &state,
        project_id,
        "SecurityAdmin",
        "/api/security-event/attack-campaigns/network-challenge",
        json!({ "value": "AS14061", "duration": "OneDay" }),
    )
    .await?;
    assert_eq!(unacked.status, StatusCode::BAD_REQUEST);

    // With acknowledgesUnchecked: true -> creates real ASN SecurityBlock in PG!
    let acked = post_as(
        &state,
        project_id,
        "SecurityAdmin",
        "/api/security-event/attack-campaigns/network-challenge",
        json!({
            "value": "AS14061",
            "duration": "OneDay",
            "acknowledgesUnchecked": true,
        }),
    )
    .await?;
    assert_eq!(acked.status, StatusCode::OK);
    let acked_body = acked.json()?;
    assert_eq!(acked_body["value"], "AS14061");

    let asn_row: (String, String, String, String) = sqlx::query_as(
        r#"SELECT "value", "indicatorType", "action", "reach"
           FROM "SecurityBlock"
           WHERE "projectId" = $1 AND "value" = 'AS14061' AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        asn_row,
        (
            "AS14061".to_string(),
            "Asn".to_string(),
            "Challenge".to_string(),
            "Edge".to_string(),
        )
    );
    Ok(())
}

#[tokio::test]
async fn attack_campaigns_of_case_address_finds_siblings_and_checks_standings() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(
        fresh_clickhouse_tables(&["SecurityEventItemV1", "SpanItemV3", "LogItemV3"]).await?
    );
    let state = build_hooked_state(&pool, ch.clone())?;
    let project_id = seed_project(&pool).await?;
    let now = Utc::now();

    let status_id = Uuid::new_v4();
    let priority_id = Uuid::new_v4();
    let case_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Open', 'open', '#ef4444', 1, 'System', NOW(), NOW())"#,
    )
    .bind(status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'High', 'high', '#f97316', 1, 'System', NOW(), NOW())"#,
    )
    .bind(priority_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCase" (
               "_id", "version", "projectId", "title", "securityCaseStatusId", "securityCasePriorityId",
               "entities", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Scanner Case', $3, $4, $5, 'System', NOW(), NOW())"#,
    )
    .bind(case_id)
    .bind(project_id)
    .bind(status_id)
    .bind(priority_id)
    .bind(json!([{ "type": "IP Address", "value": "198.51.100.5" }]))
    .execute(&pool)
    .await?;

    store_events(
        &ch,
        &[
            http_attack_event(
                project_id,
                "198.51.100.5",
                "Rejected",
                2,
                "GET /.env",
                now - Duration::hours(2),
                json!({ "user_agent.original": "BadScanner/2.0" }),
            ),
            http_attack_event(
                project_id,
                "198.51.100.88",
                "Rejected",
                2,
                "GET /.env",
                now - Duration::hours(1),
                json!({ "user_agent.original": "BadScanner/2.0" }),
            ),
            http_attack_event(
                project_id,
                "198.51.100.88",
                "Rejected",
                2,
                "GET /.env",
                now - Duration::minutes(30),
                json!({ "user_agent.original": "BadScanner/2.0" }),
            ),
        ],
    )
    .await?;

    // Happy path: finds sibling 198.51.100.88 with 2 requests and standing Blockable.
    let ok = post_as(
        &state,
        project_id,
        "SecurityMember",
        "/api/security-event/attack-campaigns/of-case-address",
        json!({
            "securityCaseId": case_id.to_string(),
            "address": "198.51.100.5",
        }),
    )
    .await?;
    assert_eq!(ok.status, StatusCode::OK);
    let body = ok.json()?;
    assert_eq!(body["address"], "198.51.100.5");
    assert_eq!(body["userAgents"], json!(["BadScanner/2.0"]));
    assert_eq!(body["windowInDays"], 7);
    assert_eq!(body["isTruncated"], false);
    assert_eq!(body["addresses"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["addresses"][0]["value"], "198.51.100.88");
    assert_eq!(body["addresses"][0]["requestCount"], 2);
    assert_eq!(body["addresses"][0]["sharedTargetCount"], 1);
    assert_eq!(body["addresses"][0]["standing"], "Blockable");

    // Missing / invalid case id -> 400.
    let bad_id = post_as(
        &state,
        project_id,
        "SecurityMember",
        "/api/security-event/attack-campaigns/of-case-address",
        json!({ "securityCaseId": "not-a-uuid", "address": "198.51.100.5" }),
    )
    .await?;
    assert_eq!(bad_id.status, StatusCode::BAD_REQUEST);

    // Unknown case id -> 404.
    let missing = post_as(
        &state,
        project_id,
        "SecurityMember",
        "/api/security-event/attack-campaigns/of-case-address",
        json!({
            "securityCaseId": Uuid::new_v4().to_string(),
            "address": "198.51.100.5",
        }),
    )
    .await?;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);

    // Address not on the case -> 400.
    let wrong_addr = post_as(
        &state,
        project_id,
        "SecurityMember",
        "/api/security-event/attack-campaigns/of-case-address",
        json!({
            "securityCaseId": case_id.to_string(),
            "address": "203.0.113.99",
        }),
    )
    .await?;
    assert_eq!(wrong_addr.status, StatusCode::BAD_REQUEST);
    Ok(())
}

/// Covers private/invalid address refusal (`checked_value`), unread protection sources
/// (`CannotTell`), `create_with` `BadData` refusal on `block`, and non-admin refusal on
/// `network-challenge` for unchecked ASNs.
#[tokio::test]
async fn attack_campaigns_cover_private_address_unread_protections_and_challenge_refusals(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(
        fresh_clickhouse_tables(&["SecurityEventItemV1", "SpanItemV3", "LogItemV3"]).await?
    );
    let state = build_hooked_state(&pool, ch.clone())?;
    let project_id = seed_project(&pool).await?;

    // 1. Invalid IP -> Refused and RFC1918 private IP -> Protected on both `block-check` and
    //    `block`; valid public IP -> Blockable on check, Blocked on first `block`, AlreadyBlocked
    //    on repeat.
    let values = json!(["not-an-ip", "10.0.0.5", "198.51.100.91"]);
    let check = post_as(
        &state,
        project_id,
        "SecurityMember",
        "/api/security-event/attack-campaigns/block-check",
        json!({ "values": values }),
    )
    .await?;
    assert_eq!(check.status, StatusCode::OK);
    let check_addrs = check.json()?["addresses"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(check_addrs.len(), 3);
    assert_eq!(check_addrs[0]["standing"], "Refused");
    assert_eq!(check_addrs[1]["standing"], "Protected");
    assert_eq!(check_addrs[2]["standing"], "Blockable");

    let blocked = post_as(
        &state,
        project_id,
        "SecurityMember",
        "/api/security-event/attack-campaigns/block",
        json!({ "values": values, "duration": "OneDay" }),
    )
    .await?;
    assert_eq!(blocked.status, StatusCode::OK);
    let block_addrs = blocked.json()?["addresses"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(block_addrs.len(), 3);
    assert_eq!(block_addrs[0]["standing"], "Refused");
    assert_eq!(block_addrs[1]["standing"], "Protected");
    assert_eq!(block_addrs[2]["standing"], "Blocked");

    let repeat = post_as(
        &state,
        project_id,
        "SecurityMember",
        "/api/security-event/attack-campaigns/block",
        json!({ "values": ["198.51.100.91"], "duration": "OneDay" }),
    )
    .await?;
    assert_eq!(repeat.status, StatusCode::OK);
    assert_eq!(repeat.json()?["addresses"][0]["standing"], "AlreadyBlocked");

    // 2. Connect Cloudflare, then test `network-challenge` as a non-admin on an ASN (Unchecked /
    //    NeedsSecurityAdmin -> 400 refused).
    seed_cloudflare_blocking_connection(&pool, project_id).await?;
    let member_asn = post_as(
        &state,
        project_id,
        "SecurityMember",
        "/api/security-event/attack-campaigns/network-challenge",
        json!({
            "value": "AS64512",
            "duration": "OneDay",
            "acknowledgesUnchecked": true,
        }),
    )
    .await?;
    assert_eq!(member_asn.status, StatusCode::BAD_REQUEST);

    // 3. When a protection source cannot be read, both `block-check` and `block` return
    //    `CannotTell` for a fresh project rather than silently blocking.
    let project_unread = seed_project(&pool).await?;
    seed_cloudflare_blocking_connection(&pool, project_unread).await?;
    sqlx::query(r#"ALTER TABLE "NetworkEndpoint" RENAME TO "NetworkEndpointMoved""#)
        .execute(&pool)
        .await?;
    for path in ["block-check", "block"] {
        let resp = post_as(
            &state,
            project_unread,
            "SecurityMember",
            &format!("/api/security-event/attack-campaigns/{path}"),
            json!({ "values": ["198.51.100.92"], "duration": "OneDay" }),
        )
        .await?;
        assert_eq!(resp.status, StatusCode::OK, "{path}");
        let body = resp.json()?;
        assert_eq!(
            body["addresses"][0]["standing"], "CannotTell",
            "{path}: {body}"
        );
    }
    sqlx::query(r#"ALTER TABLE "NetworkEndpointMoved" RENAME TO "NetworkEndpoint""#)
        .execute(&pool)
        .await?;
    Ok(())
}
