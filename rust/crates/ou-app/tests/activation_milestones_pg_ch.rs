//! Live PostgreSQL + ClickHouse + mock PostHog integration tests for project activation
//! milestones (`ProjectMilestoneService`, `TelemetryMilestones`, `ProductAnalytics`, #14805).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::IntoResponse;
use axum::Router;
use chrono::Utc;
use ou_app::milestones::PostHogMilestoneAnalytics;
use ou_db_pg::metadata::find_table;
use ou_db_pg::milestones::{
    deterministic_uuid_v8, ActivationMilestone, MilestoneAnalyticsSink, ProjectMilestones,
};
use ou_db_pg::{
    AccessChange, AccessChangeAnnouncer, AccessChangeRelay, CreateBy, InteractionProps,
    PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Debug, Default)]
struct RecordingAccessChanges {
    changes: Mutex<Vec<AccessChange>>,
}

#[async_trait]
impl AccessChangeAnnouncer for RecordingAccessChanges {
    async fn announce(&self, change: AccessChange) {
        self.changes.lock().push(change);
    }
}

type SharedCaptures = Arc<Mutex<Vec<Value>>>;

async fn capture_posthog(State(captures): State<SharedCaptures>, body: Bytes) -> impl IntoResponse {
    if let Ok(parsed) = serde_json::from_slice::<Value>(&body) {
        captures.lock().push(parsed);
    }
    "{\"status\":1}"
}

async fn start_fake_posthog() -> TestResult<(String, SharedCaptures)> {
    let captures = SharedCaptures::default();
    let app = Router::new()
        .fallback(capture_posthog)
        .with_state(Arc::clone(&captures));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((base, captures))
}

async fn wait_for_milestones(
    pool: &PgPool,
    project_id: Uuid,
    expected: &[&str],
) -> TestResult<Vec<String>> {
    for _ in 0..80 {
        let rows: Vec<String> = sqlx::query_scalar(
            r#"SELECT "milestone" FROM "ProjectMilestone"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "milestone""#,
        )
        .bind(project_id)
        .fetch_all(pool)
        .await?;
        if expected.iter().all(|m| rows.iter().any(|r| r == m)) {
            return Ok(rows);
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let rows: Vec<String> = sqlx::query_scalar(
        r#"SELECT "milestone" FROM "ProjectMilestone"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "milestone""#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

#[tokio::test]
async fn milestones_persist_once_announce_telemetry_usage_and_capture_posthog() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (ph_base, captures) = start_fake_posthog().await?;

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "planName", "createdOwnerEmail", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Acme', 'acme', 'Growth', 'founder@acme.test', NOW() - INTERVAL '120 seconds', NOW())"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let changes = Arc::new(RecordingAccessChanges::default());
    let relay = AccessChangeRelay::new();
    relay.relay_to(Arc::clone(&changes) as Arc<dyn AccessChangeAnnouncer>);

    let posthog: Arc<dyn MilestoneAnalyticsSink> = Arc::new(PostHogMilestoneAnalytics::new(
        &ph_base,
        "phc_live_test_key",
        "cloud",
    ));
    let milestones = Arc::new(ProjectMilestones::new(pool.clone(), relay, Some(posthog)));

    // 1. First reach inserts the row and sends PostHog event; second reach is a memoized no-op.
    let first = milestones
        .reach(
            &project_id.to_string(),
            ActivationMilestone::FirstMonitorCreated,
            None,
        )
        .await;
    assert!(first, "first reach must insert");
    let second = milestones
        .reach(
            &project_id.to_string(),
            ActivationMilestone::FirstMonitorCreated,
            None,
        )
        .await;
    assert!(!second, "second reach must be deduplicated");

    // Non-telemetry milestone does NOT announce ProjectUsageChanged.
    assert!(
        changes.changes.lock().is_empty(),
        "non-telemetry milestone should not emit ProjectUsageChanged"
    );

    // 2. Telemetry milestone announces ProjectUsageChanged AND emits PostHog event.
    let logs = milestones
        .reach(
            &project_id.to_string(),
            ActivationMilestone::FirstLogsReceived,
            None,
        )
        .await;
    assert!(logs);
    assert_eq!(
        *changes.changes.lock(),
        vec![AccessChange::ProjectUsageChanged {
            project_id: project_id.to_string()
        }]
    );

    // 3. Missing/deleted project (FK 23503) returns false silently and memoizes.
    let missing_project = Uuid::new_v4().to_string();
    assert!(
        !milestones
            .reach(
                &missing_project,
                ActivationMilestone::FirstMonitorCreated,
                None
            )
            .await
    );
    assert!(milestones.is_known_reached(&missing_project, ActivationMilestone::FirstMonitorCreated));

    // 4. Verify PostHog received exactly 2 events with deterministic UUIDv8 and exact properties.
    let sent = captures.lock().clone();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(sent[0]["api_key"], "phc_live_test_key");
    assert_eq!(sent[0]["event"], "activation/first_monitor_created");
    assert_eq!(sent[0]["distinct_id"], "founder@acme.test");
    assert_eq!(
        sent[0]["uuid"],
        deterministic_uuid_v8(&format!("activation:{project_id}:first_monitor_created"))
    );
    assert_eq!(sent[0]["properties"]["source"], "oneuptime-server");
    assert_eq!(sent[0]["properties"]["edition"], "cloud");
    assert_eq!(sent[0]["properties"]["plan"], "Growth");
    assert_eq!(sent[0]["properties"]["milestone"], "first_monitor_created");
    assert!(
        sent[0]["properties"]["seconds_since_project_created"]
            .as_i64()
            .is_some_and(|s| s >= 100),
        "{:?}",
        sent[0]
    );
    assert_eq!(sent[1]["event"], "activation/first_logs_received");

    // 5. Verify fresh ProjectMilestones instance (cold memo) deduplicates via ON CONFLICT DO NOTHING.
    let fresh = ProjectMilestones::new(pool.clone(), AccessChangeRelay::new(), None);
    assert!(
        !fresh
            .reach(
                &project_id.to_string(),
                ActivationMilestone::FirstMonitorCreated,
                None,
            )
            .await,
        "ON CONFLICT DO NOTHING must return false on another replica"
    );
    Ok(())
}

#[tokio::test]
async fn model_hooks_and_clickhouse_inserts_record_activation_milestones() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    let project_id = Uuid::new_v4();
    let user_a = Uuid::new_v4();
    let user_b = Uuid::new_v4();
    let team_1 = Uuid::new_v4();
    let team_2 = Uuid::new_v4();
    let monitor_status_id = Uuid::new_v4();
    let status_page_id = Uuid::new_v4();
    let incident_created_state = Uuid::new_v4();
    let incident_ack_state = Uuid::new_v4();
    let incident_severity = Uuid::new_v4();
    let policy_id = Uuid::new_v4();
    let archived_policy_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Acme', 'acme')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    for (uid, email) in [(user_a, "a@acme.test"), (user_b, "b@acme.test")] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
               VALUES ($1, 1, 'User', $2, $3)"#,
        )
        .bind(uid)
        .bind(email)
        .bind(uid.to_string())
        .execute(&pool)
        .await?;
    }
    for (tid, name) in [(team_1, "T1"), (team_2, "T2")] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(tid)
        .bind(project_id)
        .bind(name)
        .bind(tid.to_string())
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
           VALUES ($1, 1, $2, 'Operational', 'operational', '#22c55e', 1, true)"#,
    )
    .bind(monitor_status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Acme Status', 'acme-status')"#,
    )
    .bind(status_page_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState")
           VALUES ($1, 1, $2, 'Identified', 'identified', '#ff0000', 1, true, false),
                  ($3, 1, $2, 'Acknowledged', 'acknowledged', '#eab308', 2, false, true)"#,
    )
    .bind(incident_created_state)
    .bind(project_id)
    .bind(incident_ack_state)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', 'critical', '#ff0000', 1)"#,
    )
    .bind(incident_severity)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "isArchived")
           VALUES ($1, 1, $2, 'Primary', 'primary', false),
                  ($3, 1, $2, 'Old', 'old', true)"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(archived_policy_id)
    .execute(&pool)
    .await?;

    let changes = Arc::new(RecordingAccessChanges::default());
    let relay = AccessChangeRelay::new();
    relay.relay_to(Arc::clone(&changes) as Arc<dyn AccessChangeAnnouncer>);
    let milestones = Arc::new(ProjectMilestones::new(pool.clone(), relay.clone(), None));

    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    let service = Arc::new(
        PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        )
        .with_access_changes(relay)
        .with_milestones(Arc::clone(&milestones)),
    );

    // 1. Monitor create -> first_monitor_created
    let monitor_table = find_table("Monitor").ok_or("no Monitor table")?;
    let monitor = service
        .create_with(
            monitor_table,
            CreateBy::new(
                json!({
                    "projectId": project_id,
                    "name": "API",
                    "monitorType": "Manual",
                    "currentMonitorStatusId": monitor_status_id
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
                InteractionProps::root(),
            ),
        )
        .await?;
    let monitor_id = monitor
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("no monitor id")?
        .to_owned();

    // 2. StatusPageResource with monitorId -> first_status_page_monitor_added
    let spr_table = find_table("StatusPageResource").ok_or("no StatusPageResource table")?;
    service
        .create_with(
            spr_table,
            CreateBy::new(
                json!({
                    "projectId": project_id,
                    "statusPageId": status_page_id,
                    "monitorId": monitor_id,
                    "displayName": "API"
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
                InteractionProps::root(),
            ),
        )
        .await?;

    // 3. StatusPageSubscriber unconfirmed -> NOT reached; then confirm -> first_status_page_subscriber_added
    let sub_table = find_table("StatusPageSubscriber").ok_or("no StatusPageSubscriber table")?;
    let sub = service
        .create_with(
            sub_table,
            CreateBy::new(
                json!({
                    "projectId": project_id,
                    "statusPageId": status_page_id,
                    "subscriberEmail": "reader@acme.test",
                    "isSubscriptionConfirmed": false,
                    "isUnsubscribed": false
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
                InteractionProps::root(),
            ),
        )
        .await?;
    let sub_id = sub
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("no sub id")?
        .to_owned();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let before_confirm = wait_for_milestones(&pool, project_id, &[]).await?;
    assert!(
        !before_confirm
            .iter()
            .any(|m| m == "first_status_page_subscriber_added"),
        "unconfirmed subscriber must not count: {before_confirm:?}"
    );
    let mut sub_q = serde_json::Map::new();
    sub_q.insert("_id".to_owned(), Value::String(sub_id));
    let mut sub_u = serde_json::Map::new();
    sub_u.insert("isSubscriptionConfirmed".to_owned(), Value::Bool(true));
    service
        .update_by(
            sub_table,
            UpdateBy::new(sub_q, sub_u, InteractionProps::root()),
        )
        .await?;

    // 4. TeamMember: user_a in 2 teams -> NOT second_member_joined; then user_b -> second_member_joined
    let tm_table = find_table("TeamMember").ok_or("no TeamMember table")?;
    for tid in [team_1, team_2] {
        service
            .create_with(
                tm_table,
                CreateBy::new(
                    json!({
                        "projectId": project_id,
                        "teamId": tid,
                        "userId": user_a,
                        "hasAcceptedInvitation": true
                    })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                    InteractionProps::root(),
                ),
            )
            .await?;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    let one_person = wait_for_milestones(&pool, project_id, &[]).await?;
    assert!(
        !one_person.iter().any(|m| m == "second_member_joined"),
        "same user in two teams is still one person: {one_person:?}"
    );
    service
        .create_with(
            tm_table,
            CreateBy::new(
                json!({
                    "projectId": project_id,
                    "teamId": team_1,
                    "userId": user_b,
                    "hasAcceptedInvitation": true
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
                InteractionProps::root(),
            ),
        )
        .await?;

    // 5. IncidentStateTimeline by a person in Acknowledged state -> first_incident_or_alert_acknowledged
    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
           VALUES ($1, 1, $2, 'Outage', 'outage', $3, $4)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(incident_created_state)
    .bind(incident_severity)
    .execute(&pool)
    .await?;
    let ist_table = find_table("IncidentStateTimeline").ok_or("no IncidentStateTimeline table")?;
    let mut person_props = InteractionProps::root();
    person_props.user_id = Some(user_a.to_string());
    service
        .create_with(
            ist_table,
            CreateBy::new(
                json!({
                    "projectId": project_id,
                    "incidentId": incident_id,
                    "incidentStateId": incident_ack_state,
                    "createdByUserId": user_a
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
                person_props,
            ),
        )
        .await?;

    // 6. OnCallDutyPolicyExecutionLog: archived & test page ignored; active policy counts.
    let exec_table = find_table("OnCallDutyPolicyExecutionLog")
        .ok_or("no OnCallDutyPolicyExecutionLog table")?;
    service
        .create_with(
            exec_table,
            CreateBy::new(
                json!({
                    "projectId": project_id,
                    "onCallDutyPolicyId": archived_policy_id,
                    "status": "Error",
                    "statusMessage": "Archived policy.",
                    "userNotificationEventType": "Incident Created"
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
                InteractionProps::root(),
            ),
        )
        .await?;
    service
        .create_with(
            exec_table,
            CreateBy::new(
                json!({
                    "projectId": project_id,
                    "onCallDutyPolicyId": policy_id,
                    "status": "Executing",
                    "statusMessage": "Test page executing.",
                    "userNotificationEventType": "On-Call Test Page"
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
                InteractionProps::root(),
            ),
        )
        .await?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let before_exec = wait_for_milestones(&pool, project_id, &[]).await?;
    assert!(
        !before_exec
            .iter()
            .any(|m| m == "first_on_call_policy_executed"),
        "archived policy and test page must not count: {before_exec:?}"
    );
    let active_exec = service
        .create_with(
            exec_table,
            CreateBy::new(
                json!({
                    "projectId": project_id,
                    "onCallDutyPolicyId": policy_id,
                    "status": "Scheduled",
                    "statusMessage": "Scheduled for execution.",
                    "userNotificationEventType": "Incident Created",
                    "triggeredByIncidentId": incident_id
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
                InteractionProps::root(),
            ),
        )
        .await?;
    let active_exec_id = active_exec
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("no active exec id")?
        .to_owned();

    // 6b. UserOnCallLogTimeline: Sending -> NOT reached; Sent -> first_notification_delivered.
    let exec_tl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline"
               ("_id", "version", "projectId", "onCallDutyPolicyId",
                "onCallDutyPolicyExecutionLogId", "status", "statusMessage",
                "userNotificationEventType", "triggeredByIncidentId")
           VALUES ($1, 1, $2, $3, $4::uuid, 'Started', 'Started', 'Incident Created', $5)"#,
    )
    .bind(exec_tl_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(&active_exec_id)
    .bind(incident_id)
    .execute(&pool)
    .await?;
    let user_log_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog"
               ("_id", "version", "projectId", "userId", "onCallDutyPolicyId",
                "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
                "status", "statusMessage",
                "userNotificationEventType", "triggeredByIncidentId")
           VALUES ($1, 1, $2, $3, $4, $5::uuid, $6, 'Started', 'Started', 'Incident Created', $7)"#,
    )
    .bind(user_log_id)
    .bind(project_id)
    .bind(user_a)
    .bind(policy_id)
    .bind(&active_exec_id)
    .bind(exec_tl_id)
    .bind(incident_id)
    .execute(&pool)
    .await?;
    let timeline_table =
        find_table("UserOnCallLogTimeline").ok_or("no UserOnCallLogTimeline table")?;
    let tl = service
        .create_with(
            timeline_table,
            CreateBy::new(
                json!({
                    "projectId": project_id,
                    "userId": user_a,
                    "userNotificationLogId": user_log_id,
                    "onCallDutyPolicyId": policy_id,
                    "onCallDutyPolicyExecutionLogId": active_exec_id,
                    "onCallDutyPolicyExecutionLogTimelineId": exec_tl_id,
                    "status": "Sending",
                    "statusMessage": "Sending email",
                    "userNotificationEventType": "Incident Created",
                    "triggeredByIncidentId": incident_id
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
                InteractionProps::root(),
            ),
        )
        .await?;
    let tl_id = tl
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("no tl id")?
        .to_owned();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let before_sent = wait_for_milestones(&pool, project_id, &[]).await?;
    assert!(
        !before_sent
            .iter()
            .any(|m| m == "first_notification_delivered"),
        "Sending status must not count as delivered: {before_sent:?}"
    );
    let mut tl_q = serde_json::Map::new();
    tl_q.insert("_id".to_owned(), Value::String(tl_id));
    let mut tl_u = serde_json::Map::new();
    tl_u.insert("status".to_owned(), Value::String("Sent".to_owned()));
    tl_u.insert(
        "statusMessage".to_owned(),
        Value::String("Sent via SMTP".to_owned()),
    );
    service
        .update_by(
            timeline_table,
            UpdateBy::new(tl_q, tl_u, InteractionProps::root()),
        )
        .await?;

    // 7. ClickHouse telemetry insert observer: LogItemV3 + SpanItemV3 (with isLlmSpan=true)
    if let Some((_ch_db, ch_client)) =
        ou_db_ch::testing::fresh_clickhouse_tables(&["LogItemV3", "SpanItemV3"]).await?
    {
        let ch_milestones = Arc::clone(&milestones);
        ch_client.set_insert_observer(Arc::new(move |table: &str, bytes: &[u8]| {
            ch_milestones.note_clickhouse_insert(table, bytes);
        }));
        let now = Utc::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string();
        let log_ndjson = format!(
            "{}\n",
            json!({
                "projectId": project_id.to_string(),
                "time": now,
                "body": "hello world",
                "severityText": "INFO",
                "severityNumber": 9
            })
        );
        ch_client
            .insert_json_each_row_bytes("LogItemV3", log_ndjson.as_bytes())
            .await?;
        let span_ndjson = format!(
            "{}\n",
            json!({
                "projectId": project_id.to_string(),
                "startTime": now,
                "endTime": now,
                "traceId": "0123456789abcdef0123456789abcdef",
                "spanId": "0123456789abcdef",
                "name": "chat.completions",
                "isLlmSpan": true
            })
        );
        ch_client
            .insert_json_each_row_bytes("SpanItemV3", span_ndjson.as_bytes())
            .await?;
    } else {
        // Fallback when ClickHouse isn't available (though OU_TEST_REQUIRE_SERVICES=1 requires it):
        milestones.note_clickhouse_insert(
            "LogItemV3",
            format!("{{\"projectId\":\"{project_id}\"}}\n").as_bytes(),
        );
        milestones.note_clickhouse_insert(
            "SpanItemV3",
            format!("{{\"projectId\":\"{project_id}\",\"isLlmSpan\":true}}\n").as_bytes(),
        );
    }

    let expected = [
        "first_monitor_created",
        "first_status_page_monitor_added",
        "first_status_page_subscriber_added",
        "second_member_joined",
        "first_incident_or_alert_acknowledged",
        "first_on_call_policy_executed",
        "first_notification_delivered",
        "first_logs_received",
        "first_traces_received",
        "first_llm_calls_received",
    ];
    let reached = wait_for_milestones(&pool, project_id, &expected).await?;
    for name in expected {
        assert!(
            reached.iter().any(|m| m == name),
            "expected milestone {name} in {reached:?}"
        );
    }
    assert!(
        changes
            .changes
            .lock()
            .contains(&AccessChange::ProjectUsageChanged {
                project_id: project_id.to_string()
            }),
        "telemetry milestones must announce ProjectUsageChanged"
    );
    Ok(())
}
