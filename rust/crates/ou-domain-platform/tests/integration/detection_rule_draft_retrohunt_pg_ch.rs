//! Integration tests for `POST /api/detection-rule/draft-with-ai` and
//! `POST /api/detection-rule/retrohunt` against real PostgreSQL, real ClickHouse, and a mocked
//! `ProjectLlm` provider.
use crate::common;
use crate::common::{member_headers, send_json, HttpResponse, TestResult};
use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, Utc};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{
    AiLogRequest, AiLogResponse, ProjectLlm, AI_DETECTION_RULE_DRAFT_FEATURE,
    INTERACTIVE_AI_GENERATION_TIMEOUT_MS,
};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient, ClickHouseConfig,
};
use ou_db_pg::DbError;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::refused_telemetry::clear_refused_telemetry_cache;
use ou_domain_platform::state::*;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Default)]
struct ScriptedLlm {
    answers: Mutex<Vec<String>>,
    asked: Mutex<Vec<AiLogRequest>>,
    is_off: bool,
}

impl ScriptedLlm {
    fn answering(answers: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.iter().map(|s| (*s).to_string()).collect()),
            ..Self::default()
        })
    }

    fn disabled() -> Arc<Self> {
        Arc::new(Self {
            is_off: true,
            ..Self::default()
        })
    }

    fn asked(&self) -> Vec<AiLogRequest> {
        self.asked.lock().clone()
    }
}

#[async_trait]
impl ProjectLlm for ScriptedLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        if self.is_off {
            Err(DbError::BadData(
                "OneUptime AI is turned off for this project.".to_string(),
            ))
        } else {
            Ok(())
        }
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let project_id = request.project_id;
        self.asked.lock().push(request);
        let content = {
            let mut answers = self.answers.lock();
            if answers.is_empty() {
                String::new()
            } else {
                answers.remove(0)
            }
        };
        Ok(AiLogResponse {
            content,
            tool_calls: None,
            stop_reason: None,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: LlmLogRecord::new(project_id, LlmLogStatus::Success),
        })
    }
}

fn build_state(
    pool: &PgPool,
    ch: Option<ClickHouseClient>,
    llm: Option<Arc<dyn ProjectLlm>>,
) -> Arc<PlatformDomainState> {
    let mut store = PgPlatformStore::new(pool.clone(), &PlatformConfig::default());
    if let Some(ch) = ch {
        store = store.with_clickhouse(ch);
    }
    let mut state = PlatformDomainState::with_components(
        PlatformConfig::default(),
        Arc::new(store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    );
    state.project_llm = llm;
    Arc::new(state)
}

async fn seed_project(pool: &PgPool, retention_days: i32) -> TestResult<Uuid> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "name", "slug", "version", "defaultTelemetryRetentionInDays",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 'Retrohunt Test', $2, 1, $3, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("retrohunt-{}", project_id.simple()))
    .bind(retention_days)
    .execute(pool)
    .await?;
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

fn auth_event(
    project_id: Uuid,
    user: &str,
    ip: &str,
    time: DateTime<Utc>,
    arrived: DateTime<Utc>,
    attributes: Value,
) -> Value {
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(arrived),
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
        "severityId": 3,
        "severityName": "Medium",
        "statusName": "Failure",
        "message": format!("Failed login for {user} from {ip}"),
        "vendorName": "OpenSSH",
        "productName": "SSH",
        "ruleId": "", "ruleName": "",
        "mitreTactics": [], "mitreTechniques": [],
        "principalUser": user,
        "principalHost": "web-01",
        "principalIp": ip,
        "principalProcess": "",
        "processName": "", "processPath": "", "processCommandLine": "",
        "parentProcessName": "", "parentProcessPath": "", "parentProcessCommandLine": "",
        "targetUser": "", "targetHost": "", "targetIp": "", "targetPort": 22, "targetResource": "",
        "observables": [user, ip],
        "traceId": "", "spanId": "", "sessionId": "", "requestOutcome": "",
        "attributes": attributes,
        "retentionDate": format_clickhouse_datetime(arrived + Duration::days(30)),
    })
}

#[tokio::test]
async fn draft_with_ai_validates_retries_and_uses_project_watchlists() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, 15).await?;
    let path = "/api/detection-rule/draft-with-ai";

    // Seed a project watchlist so draft-with-ai passes it to the model and allows %trusted_scanners%.
    // It is the last of 200 by name: a project may have as many (#18799).
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlist" (
               "_id", "version", "projectId", "name", "entityType", "source",
               "createdByActorType", "createdAt", "updatedAt"
           ) SELECT gen_random_uuid(), 1, $1, 'known_' || number, 'IP Address', 'Manual', 'System', NOW(), NOW()
           FROM generate_series(1, 199) AS number"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlist" (
               "_id", "version", "projectId", "name", "description", "entityType", "source",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'trusted_scanners', 'Our own vulnerability scanners', 'IP Address', 'Manual', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    // 1. Project AI disabled -> 400 with zero execute_with_logging calls.
    let disabled_llm = ScriptedLlm::disabled();
    let disabled_state = build_state(&pool, None, Some(disabled_llm.clone()));
    let resp = post_as(
        &disabled_state,
        project_id,
        "SecurityAdmin",
        path,
        json!({ "description": "Alert on failed SSH logins not from trusted scanners" }),
    )
    .await?;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        resp.json()?["error"],
        "OneUptime AI is turned off for this project."
    );
    assert!(disabled_llm.asked().is_empty());

    // 2. Permission refusal (Viewer cannot create DetectionRule) -> 422.
    let forbidden = post_as(
        &disabled_state,
        project_id,
        "SecurityViewer",
        path,
        json!({ "description": "Alert on failed SSH logins" }),
    )
    .await?;
    assert_eq!(forbidden.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        forbidden.json()?["error"],
        "Drafting a detection rule takes a role that can create detection rules."
    );

    // 3. Description too short / too long -> 400 before calling LLM.
    let too_short = post_as(
        &disabled_state,
        project_id,
        "SecurityAdmin",
        path,
        json!({ "description": "short" }),
    )
    .await?;
    assert_eq!(too_short.status, StatusCode::BAD_REQUEST);
    let too_long = post_as(
        &disabled_state,
        project_id,
        "SecurityAdmin",
        path,
        json!({ "description": "x".repeat(2001) }),
    )
    .await?;
    assert_eq!(too_long.status, StatusCode::BAD_REQUEST);

    // 4. Happy path: fenced YAML referencing project's watchlist.
    let fenced_yaml = r#"Here is your rule:
```yaml
title: Failed SSH login from untrusted IP
level: high
detection:
  failed_ssh:
    className: Authentication
    statusName: Failure
  trusted:
    principalIp|expand: '%trusted_scanners%'
  condition: failed_ssh and not trusted
```
"#;
    let happy_llm = ScriptedLlm::answering(&[fenced_yaml]);
    let happy_state = build_state(&pool, None, Some(happy_llm.clone()));
    let ok = post_as(
        &happy_state,
        project_id,
        "SecurityAdmin",
        path,
        json!({ "description": "Alert on failed SSH logins excluding our trusted scanners" }),
    )
    .await?;
    assert_eq!(ok.status, StatusCode::OK);
    let body = ok.json()?;
    assert_eq!(body["title"], "Failed SSH login from untrusted IP");
    assert_eq!(body["isCorrelation"], false);
    assert!(body["sigmaRuleYaml"]
        .as_str()
        .unwrap_or_default()
        .contains("'%trusted_scanners%'"));

    let asked = happy_llm.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].feature, AI_DETECTION_RULE_DRAFT_FEATURE);
    assert!(!asked[0].store_content_previews);
    assert_eq!(asked[0].temperature, Some(0.2));
    assert_eq!(asked[0].request_retries, Some(0));
    assert_eq!(
        asked[0].request_timeout_in_ms,
        Some(INTERACTIVE_AI_GENERATION_TIMEOUT_MS)
    );
    assert!(asked[0].messages[1].content.contains("trusted_scanners"));

    // 5. Retry on validation error -> attempt 1 references nonexistent watchlist, attempt 2
    //    succeeds with a valid correlation YAML.
    let bad_attempt = r#"
title: Bad watchlist
level: medium
detection:
  sel:
    principalIp|expand: '%NoSuchList%'
  condition: sel
"#;
    let fixed_correlation = r#"
title: Failed SSH
id: failed-ssh-step
detection:
  sel:
    className: Authentication
    statusName: Failure
  condition: sel
---
title: Repeated failed SSH
level: high
correlation:
  type: event_count
  rules:
    - failed-ssh-step
  group-by:
    - principalIp
  timespan: 10m
  condition:
    gte: 5
"#;
    let retry_llm = ScriptedLlm::answering(&[bad_attempt, fixed_correlation]);
    let retry_state = build_state(&pool, None, Some(retry_llm.clone()));
    let retried = post_as(
        &retry_state,
        project_id,
        "SecurityAdmin",
        path,
        json!({ "description": "Detect five failed SSH logins from one IP in ten minutes" }),
    )
    .await?;
    assert_eq!(retried.status, StatusCode::OK);
    let retried_body = retried.json()?;
    assert_eq!(retried_body["title"], "Repeated failed SSH");
    assert_eq!(retried_body["isCorrelation"], true);
    let retry_calls = retry_llm.asked();
    assert_eq!(retry_calls.len(), 2);
    assert!(retry_calls[1]
        .messages
        .last()
        .is_some_and(|m| m.content.contains("NoSuchList")));

    // 6. Fails after 2 bad attempts -> 400 naming the last validation error.
    let always_bad_llm = ScriptedLlm::answering(&[bad_attempt, bad_attempt]);
    let bad_state = build_state(&pool, None, Some(always_bad_llm));
    let failed = post_as(
        &bad_state,
        project_id,
        "SecurityAdmin",
        path,
        json!({ "description": "Detect anything matching a nonexistent watchlist" }),
    )
    .await?;
    assert_eq!(failed.status, StatusCode::BAD_REQUEST);
    assert!(failed.json()?["error"]
        .as_str()
        .unwrap_or_default()
        .contains("NoSuchList"));

    Ok(())
}

#[tokio::test]
async fn retrohunt_single_rule_exceptions_uncounted_retention_and_refused_telemetry() -> TestResult
{
    clear_refused_telemetry_cache();
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let state = build_state(&pool, Some(ch.clone()), None);
    let project_id = seed_project(&pool, 15).await?;
    let path = "/api/detection-rule/retrohunt";

    // Invalid period / threshold / YAML / missing rule -> 400.
    let bad_period = post_as(
        &state,
        project_id,
        "SecurityViewer",
        path,
        json!({
            "periodInHours": 48,
            "sigmaRuleYaml": "title: X\ndetection:\n  sel:\n    className: Authentication\n  condition: sel\n",
        }),
    )
    .await?;
    assert_eq!(bad_period.status, StatusCode::BAD_REQUEST);

    let missing_rule = post_as(
        &state,
        project_id,
        "SecurityViewer",
        path,
        json!({ "detectionRuleId": Uuid::new_v4().to_string() }),
    )
    .await?;
    assert_eq!(missing_rule.status, StatusCode::BAD_REQUEST);

    // Seed saved DetectionRule + DetectionRuleException skipping 203.0.113.20 + refused telemetry.
    let rule_id = Uuid::new_v4();
    let rule_yaml = r#"
title: Failed authentication
level: high
detection:
  sel:
    className: Authentication
    statusName: Failure
  condition: sel
"#;
    sqlx::query(
        r#"INSERT INTO "DetectionRule" (
               "_id", "version", "projectId", "name", "sigmaRuleYaml", "isEnabled", "isRealTime",
               "evaluationIntervalInMinutes", "groupByField", "matchCountThreshold",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Failed auth', $3, true, false, 10, 'principalIp', 2, 'System', NOW(), NOW())"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .bind(rule_yaml)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DetectionRuleException" (
               "_id", "version", "projectId", "detectionRuleId", "kind", "entityType", "value",
               "reason", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'Entity', 'IP Address', '203.0.113.20', 'Known scanner', 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(rule_id)
    .execute(&pool)
    .await?;

    let now = Utc::now();
    let refusal_from =
        (now - Duration::hours(2)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let refusal_to =
        (now - Duration::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    sqlx::query(
        r#"INSERT INTO "SecurityLogSource" (
               "_id", "version", "projectId", "isEnabled", "lastScanResult",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, true, $3, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({
        "refusedTelemetry": [{
            "signal": "Logs",
            "kind": "budget-used-up",
            "scope": "project",
            "scopeId": project_id.to_string(),
            "scopeName": "",
            "from": refusal_from,
            "to": refusal_to,
            "refusedBytes": 12345,
            "refusedRequests": 9
        }]
    }))
    .execute(&pool)
    .await?;

    // Store real ClickHouse events inside the same 10-minute bucket (2h ago, rounded to 10m + 1m).
    let bucket_ts = ((now - Duration::hours(2)).timestamp() / 600) * 600 + 60;
    let t = DateTime::<Utc>::from_timestamp(bucket_ts, 0).unwrap_or(now - Duration::hours(2));
    let events = vec![
        // 203.0.113.10: 3 events in one window -> fires (1 firing, 3 events).
        auth_event(project_id, "bob", "203.0.113.10", t, now, json!({})),
        auth_event(
            project_id,
            "bob",
            "203.0.113.10",
            t + Duration::seconds(5),
            now,
            json!({}),
        ),
        auth_event(
            project_id,
            "bob",
            "203.0.113.10",
            t + Duration::seconds(10),
            now,
            json!({}),
        ),
        // 203.0.113.20: 3 events skipped by exception -> preventedFiredCount = 1, skippedEventCount = 3.
        auth_event(project_id, "svc", "203.0.113.20", t, now, json!({})),
        auth_event(
            project_id,
            "svc",
            "203.0.113.20",
            t + Duration::seconds(5),
            now,
            json!({}),
        ),
        auth_event(
            project_id,
            "svc",
            "203.0.113.20",
            t + Duration::seconds(10),
            now,
            json!({}),
        ),
        // 203.0.113.30: 1 event -> matched (matchedEventCount = 4) but did not fire.
        auth_event(project_id, "carol", "203.0.113.30", t, now, json!({})),
        // 2 empty-principalIp events hidden by scrub rule (1 in logs, 1 in traces).
        auth_event(
            project_id,
            "anon",
            "",
            t,
            now,
            json!({
                "oneuptime.request.client_address_hidden": "scrub-rule",
                "oneuptime.request.client_address_scrubbed_in": "log-body",
            }),
        ),
        auth_event(
            project_id,
            "anon",
            "",
            t + Duration::seconds(1),
            now,
            json!({
                "oneuptime.request.client_address_hidden": "scrub-rule",
                "oneuptime.request.client_address_scrubbed_in": "span-attributes",
            }),
        ),
    ];
    store_events(&ch, &events).await?;

    // Request 30 days (720h) on a 15-day retention project so keptFrom is reported.
    let resp = post_as(
        &state,
        project_id,
        "SecurityViewer",
        path,
        json!({
            "detectionRuleId": rule_id.to_string(),
            "periodInHours": 720,
        }),
    )
    .await?;
    assert_eq!(resp.status, StatusCode::OK);
    let body = resp.json()?;
    assert_eq!(body["isCorrelation"], false);
    assert_eq!(body["periodInHours"], 720);
    assert_eq!(body["retentionInDays"], 15);
    assert!(body["keptFrom"].is_string());
    assert_eq!(body["windowInMinutes"], 10);
    assert_eq!(body["threshold"], 2);
    assert_eq!(body["firedCount"], 1);
    assert_eq!(body["groupCount"], 1);
    assert_eq!(body["eventCount"], 3);
    assert_eq!(body["matchedEventCount"], 4);
    assert_eq!(body["exceptionCount"], 1);
    assert_eq!(body["skippedEventCount"], 3);
    assert_eq!(body["preventedFiredCount"], 1);
    assert_eq!(body["hasMoreGroups"], false);
    assert_eq!(body["groups"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["groups"][0]["value"], "203.0.113.10");
    assert_eq!(body["groups"][0]["entityType"], "IP Address");
    assert_eq!(body["groups"][0]["firedCount"], 1);
    assert_eq!(body["groups"][0]["eventCount"], 3);
    assert_eq!(
        body["uncounted"],
        json!({
            "field": "principalIp",
            "eventCount": 2,
            "hiddenInLogsCount": 1,
            "hiddenInTracesCount": 1,
        })
    );
    assert_eq!(body["refusedTelemetry"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["refusedTelemetry"][0]["refusedBytes"], 12345);
    Ok(())
}

#[tokio::test]
async fn retrohunt_correlation_new_value_and_first_seen_history() -> TestResult {
    clear_refused_telemetry_cache();
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let state = build_state(&pool, Some(ch.clone()), None);
    let project_id = seed_project(&pool, 15).await?;
    let now = Utc::now();

    // History event 2 days ago: alice signed in from 198.51.100.1.
    // Period event 1 hour ago: alice signed in from brand-new 203.0.113.99.
    store_events(
        &ch,
        &[
            auth_event(
                project_id,
                "alice@example.com",
                "198.51.100.1",
                now - Duration::days(2),
                now,
                json!({}),
            ),
            auth_event(
                project_id,
                "alice@example.com",
                "203.0.113.99",
                now - Duration::hours(1),
                now,
                json!({}),
            ),
        ],
    )
    .await?;

    let new_value_yaml = r#"
title: Auth event
id: auth-base
detection:
  sel:
    className: Authentication
    statusName: Failure
  condition: sel
---
title: First IP for user
level: medium
correlation:
  type: new_value
  rules:
    - auth-base
  group-by:
    - principalUser
  timespan: 20d
  condition:
    field: principalIp
"#;

    let resp = post_as(
        &state,
        project_id,
        "SecurityViewer",
        "/api/detection-rule/retrohunt",
        json!({
            "sigmaRuleYaml": new_value_yaml,
            "periodInHours": 24,
        }),
    )
    .await?;
    assert_eq!(resp.status, StatusCode::OK);
    let body = resp.json()?;
    assert_eq!(body["isCorrelation"], true);
    assert_eq!(body["firedCount"], 1);
    assert_eq!(body["groupCount"], 1);
    assert_eq!(body["eventCount"], 1);
    assert_eq!(body["groups"][0]["value"], "alice@example.com");
    assert_eq!(body["groups"][0]["entityType"], "User");
    assert!(body["groups"][0]["summary"]
        .as_str()
        .unwrap_or_default()
        .contains("203.0.113.99"));
    assert_eq!(body["firstSeenHistory"]["lookbackInSeconds"], 20 * 86_400);
    assert!(
        body["firstSeenHistory"]["keptLookbackInSeconds"]
            .as_i64()
            .unwrap_or(0)
            < 20 * 86_400
    );
    Ok(())
}

/// Whoever tries a rule on a month of events can choose a shorter period, or try again.
#[tokio::test]
async fn a_retrohunt_says_why_its_events_could_not_be_read() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let project_id = seed_project(&pool, 15).await?;
    let at = Utc::now() - Duration::hours(1);
    let events = ["alice", "bob", "carol"]
        .map(|user| auth_event(project_id, user, "203.0.113.10", at, at, json!({})));
    store_events(&ch, &events).await?;

    let mut of_one_row = ClickHouseConfig::new(chdb.server().base_url.clone());
    of_one_row.database = chdb.database().to_string();
    of_one_row.username = chdb.server().username.clone();
    of_one_row.password = chdb.server().password.clone();
    of_one_row.read_ceilings = vec![("max_rows_to_read", 1)];
    let away = ClickHouseConfig::new("http://127.0.0.1:1");

    let rule = r"
title: Failed sign-in
id: failed-sign-in
detection:
  sel:
    className: Authentication
  condition: sel
";
    let correlation = format!(
        r"{rule}---
title: Repeated failed sign-ins
correlation:
  type: event_count
  rules:
    - failed-sign-in
  group-by:
    - principalIp
  timespan: 10m
  condition:
    gte: 2
"
    );
    for (config, status, why) in [
        (
            of_one_row,
            StatusCode::BAD_REQUEST,
            "more than one query may read",
        ),
        (
            away,
            StatusCode::SERVICE_UNAVAILABLE,
            "Telemetry storage is not answering right now",
        ),
    ] {
        let state = build_state(&pool, Some(ClickHouseClient::new(config)?), None);
        for yaml in [rule, correlation.as_str()] {
            let answer = post_as(
                &state,
                project_id,
                "SecurityViewer",
                "/api/detection-rule/retrohunt",
                json!({ "sigmaRuleYaml": yaml, "periodInHours": 24 }),
            )
            .await?;
            let body = answer.json()?;
            assert_eq!(answer.status, status, "{body}");
            let said = body["error"].as_str().unwrap_or_default();
            assert!(said.contains(why), "{body}");
        }
    }
    Ok(())
}
