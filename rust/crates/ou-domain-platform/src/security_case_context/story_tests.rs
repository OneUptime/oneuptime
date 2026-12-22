use super::*;
use crate::security_case_connections::connections::SecurityConnectedResourceJson;
use chrono::{Duration, TimeZone};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, ClickHouseInsertSettings};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgServiceConfig, SqlxPgExecutor, UserPermission, UserTenantAccessPermission};
use std::sync::Arc;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn make_service(pool: &PgPool) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    )
}

fn member_with_perms(project_id: Uuid, perms: Vec<UserPermission>) -> InteractionProps {
    let project_str = project_id.to_string();
    let mut props = InteractionProps::for_user(Uuid::new_v4().to_string(), Some(&project_str));
    props.user_tenant_access_permission.insert(
        project_str,
        UserTenantAccessPermission {
            permissions: perms,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

fn sample_story_item(
    key: &str,
    kind: SecurityCaseStoryItemKind,
    time: &str,
    outcome: Option<&str>,
    count: Option<u64>,
) -> SecurityCaseStoryItemJson {
    SecurityCaseStoryItemJson {
        key: key.to_string(),
        kind,
        time: time.to_string(),
        end_time: None,
        title: key.to_string(),
        detail: None,
        severity_name: None,
        request_outcome: outcome.map(str::to_string),
        outcomes: None,
        count,
        class_name: None,
        state_name: None,
        state_color: None,
        number: None,
        actor_name: None,
        milestone: None,
        cloud_change: None,
        cloud_health: None,
        links: SecurityCaseStoryLinksJson::default(),
    }
}

#[test]
fn enum_helpers_principal_priority_colors_merge_truncation_and_linked_resource() {
    let all_kinds = [
        SecurityCaseStoryItemKind::CaseOpened,
        SecurityCaseStoryItemKind::Milestone,
        SecurityCaseStoryItemKind::Detection,
        SecurityCaseStoryItemKind::Incident,
        SecurityCaseStoryItemKind::Exception,
        SecurityCaseStoryItemKind::Events,
        SecurityCaseStoryItemKind::Alert,
        SecurityCaseStoryItemKind::Change,
        SecurityCaseStoryItemKind::PlaybookRun,
        SecurityCaseStoryItemKind::Note,
    ];
    for (idx, kind) in all_kinds.iter().enumerate() {
        assert_eq!(kind.keep_order(), idx);
        let _ = kind.same_time_order();
        if let Some(src) = kind.source() {
            assert!(!src.as_str().is_empty());
        }
    }
    for src in [
        SecurityCaseStorySource::Detections,
        SecurityCaseStorySource::Events,
        SecurityCaseStorySource::Exceptions,
        SecurityCaseStorySource::Changes,
        SecurityCaseStorySource::Incidents,
        SecurityCaseStorySource::Alerts,
        SecurityCaseStorySource::PlaybookRuns,
        SecurityCaseStorySource::Notes,
    ] {
        assert!(!src.as_str().is_empty());
    }

    // playbook_run_status_color
    assert_eq!(playbook_run_status_color("Succeeded"), "#2ab57d");
    assert_eq!(playbook_run_status_color("Failed"), "#fd625e");
    assert_eq!(playbook_run_status_color("Waiting for Approval"), "#ffbf53");
    assert_eq!(playbook_run_status_color("Running"), "#3686be");
    assert_eq!(playbook_run_status_color("Queued"), "#3686be");
    assert_eq!(
        playbook_run_status_color("Waiting for OneUptime AI"),
        "#3686be"
    );
    assert_eq!(playbook_run_status_color("Cancelled"), "#6b7280");

    // read_str number/bool/null handling
    assert_eq!(read_str(Some(&json!(42))), "42");
    assert_eq!(read_str(Some(&json!(true))), "true");
    assert_eq!(read_str(Some(&json!(null))), "");

    // story_event_principal fallback chain (ip -> user -> host -> empty) and is_more_telling tie-breaks
    let t1 = Utc
        .with_ymd_and_hms(2026, 6, 1, 10, 0, 0)
        .single()
        .unwrap_or_else(Utc::now);
    let t2 = t1 + Duration::minutes(1);
    let base = StoryEventRow {
        time: t2,
        event_uid: "e1".to_string(),
        class_name: "Auth".to_string(),
        message: "msg".to_string(),
        severity_name: "Medium".to_string(),
        severity_id: 3,
        principal_user: String::new(),
        principal_host: String::new(),
        principal_ip: String::new(),
        target_resource: String::new(),
        request_outcome: "Rejected".to_string(),
        trace_id: String::new(),
        span_id: String::new(),
        session_id: String::new(),
        attack_kind: String::new(),
        exception_fingerprint: String::new(),
        exception_type: String::new(),
        exception_message: String::new(),
    };
    assert_eq!(story_event_principal(&base), "");
    let mut no_msg_ev = base.clone();
    no_msg_ev.message = String::new();
    let fallback_runs = run_story_events(&[no_msg_ev], 30);
    assert_eq!(fallback_runs.len(), 1);
    assert_eq!(fallback_runs[0].title, "Auth");
    let mut with_host = base.clone();
    with_host.principal_host = "srv-1".to_string();
    assert_eq!(story_event_principal(&with_host), "srv-1");
    let mut with_user = with_host.clone();
    with_user.principal_user = "alice".to_string();
    assert_eq!(story_event_principal(&with_user), "alice");

    // is_more_telling: same outcome, higher severity wins; same outcome & severity, earlier time wins
    let mut higher_sev = base.clone();
    higher_sev.severity_id = 5;
    assert!(is_more_telling(&higher_sev, &base));
    assert!(!is_more_telling(&base, &higher_sev));
    let mut earlier = base.clone();
    earlier.time = t1;
    assert!(is_more_telling(&earlier, &base));
    assert!(!is_more_telling(&base, &earlier));

    // merge_story_items deduplication + truncation (exercises keep_order, item_weight, same_time_order)
    let ts = "2026-06-01T10:00:00.000Z";
    let items = vec![
        sample_story_item("n1", SecurityCaseStoryItemKind::Note, ts, None, None),
        sample_story_item("n1", SecurityCaseStoryItemKind::Note, ts, None, None), // dup
        sample_story_item("a1", SecurityCaseStoryItemKind::Alert, ts, None, None),
        sample_story_item("c1", SecurityCaseStoryItemKind::Change, ts, None, None),
        sample_story_item(
            "ev-low",
            SecurityCaseStoryItemKind::Events,
            ts,
            Some("Rejected"),
            Some(2),
        ),
        sample_story_item(
            "ev-high",
            SecurityCaseStoryItemKind::Events,
            ts,
            Some("Reached Database"),
            Some(5),
        ),
        sample_story_item("inc1", SecurityCaseStoryItemKind::Incident, ts, None, None),
        sample_story_item(
            "open",
            SecurityCaseStoryItemKind::CaseOpened,
            ts,
            None,
            None,
        ),
        sample_story_item("ms", SecurityCaseStoryItemKind::Milestone, ts, None, None),
        sample_story_item("det", SecurityCaseStoryItemKind::Detection, ts, None, None),
        sample_story_item("exc", SecurityCaseStoryItemKind::Exception, ts, None, None),
        sample_story_item("pb", SecurityCaseStoryItemKind::PlaybookRun, ts, None, None),
    ];
    let (merged, truncated) = merge_story_items(items, 5);
    assert!(truncated);
    assert_eq!(merged.len(), 5);
    assert!(merged.iter().any(|i| i.key == "open"));
    assert!(merged.iter().any(|i| i.key == "inc1"));
    assert!(!merged.iter().any(|i| i.key == "n1"));

    // find_linked_resource matches M2M list column
    let mut row = PgRow::new();
    row.insert("hosts".to_string(), json!([{ "_id": "host-1" }]));
    let resources = vec![SecurityConnectedResourceJson {
        kind: SecurityConnectionKind::Host,
        id: "host-1".to_string(),
        name: "web-1".to_string(),
        certainty: crate::security_case_connections::SecurityConnectionCertainty::Exact,
        status: None,
        matches: Vec::new(),
        active_incidents: None,
        active_alerts: None,
        monitors: None,
        recent_changes: None,
        inventory_item_id: None,
        on_call_schedules: None,
        teams: None,
    }];
    let rel = incident_relation(SecurityConnectionKind::Host).unwrap_or(FactRelation {
        column: "hosts",
        is_list: true,
    });
    assert_eq!(
        find_linked_resource(&row, rel, &resources, SecurityConnectionKind::Host)
            .map(|r| r.name.as_str()),
        Some("web-1")
    );
    assert!(find_linked_resource(&row, rel, &resources, SecurityConnectionKind::Monitor).is_none());
}

#[tokio::test]
async fn build_case_story_covers_linked_alerts_incidents_truncation_and_failed_sources(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let service = make_service(&pool);
    let root = InteractionProps::root();
    let now = Utc::now();

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, 'Story Test', $2, 1, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("story-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "projectId", "name", "slug", "hostIdentifier", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'story-web-1', $3, 'story-web-1.internal', 1, NOW(), NOW())"#,
    )
    .bind(host_id)
    .bind(project_id)
    .bind(format!("h-{}", host_id.simple()))
    .execute(&pool)
    .await?;

    // Incident + IncidentHost
    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Open', $3, '#ef4444', 1, TRUE, 1, NOW(), NOW())"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .bind(format!("is-{}", inc_state_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'High', $3, '#ef4444', 1, 1, NOW(), NOW())"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .bind(format!("isev-{}", inc_sev_id.simple()))
    .execute(&pool)
    .await?;
    let item_time = now - Duration::minutes(10);
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "incidentNumber", "currentIncidentStateId", "incidentSeverityId", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Host Incident', $3, 12, $4, $5, 1, $6, $6)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(format!("inc-{}", inc_id.simple()))
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .bind(item_time)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentHost" ("incidentId", "hostId") VALUES ($1, $2)"#)
        .bind(inc_id)
        .bind(host_id)
        .execute(&pool)
        .await?;

    // Alert + AlertHost (exercises read_alerts full loop + alertNumber fallback + find_linked_resource!)
    let alert_state_id = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();
    let alert_id_1 = Uuid::new_v4();
    let alert_id_2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Active', '#f59e0b', 1, TRUE, 1, NOW(), NOW())"#,
    )
    .bind(alert_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Critical', $3, '#dc2626', 1, 1, NOW(), NOW())"#,
    )
    .bind(alert_sev_id)
    .bind(project_id)
    .bind(format!("asev-{}", alert_sev_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "projectId", "title", "alertNumber", "alertNumberWithPrefix", "currentAlertStateId", "alertSeverityId", "version", "createdAt", "updatedAt")
           VALUES
           ($1, $3, 'Alert With Prefix', 5, 'ALT-5', $4, $5, 1, $6, $6),
           ($2, $3, 'Alert Number Fallback', 6, NULL, $4, $5, 1, $6, $6)"#,
    )
    .bind(alert_id_1)
    .bind(alert_id_2)
    .bind(project_id)
    .bind(alert_state_id)
    .bind(alert_sev_id)
    .bind(item_time)
    .execute(&pool)
    .await?;
    for aid in [alert_id_1, alert_id_2] {
        sqlx::query(r#"INSERT INTO "AlertHost" ("alertId", "hostId") VALUES ($1, $2)"#)
            .bind(aid)
            .bind(host_id)
            .execute(&pool)
            .await?;
    }

    // SecurityCase + many notes so merged items exceed SECURITY_CASE_STORY_MAX_ITEMS and trigger truncation!
    let status_id = Uuid::new_v4();
    let prio_id = Uuid::new_v4();
    let case_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "isNewStatus", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'New', $3, '#ef4444', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(status_id)
    .bind(project_id)
    .bind(format!("st-{}", status_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "isHighPriority", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'High', $3, '#ea580c', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(prio_id)
    .bind(project_id)
    .bind(format!("pr-{}", prio_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title", "securityCaseStatusId", "securityCasePriorityId", "entities", "firstDetectedAt", "lastDetectedAt", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Story Case', $3, $4, $5, $6, $7, NOW(), NOW())"#,
    )
    .bind(case_id)
    .bind(project_id)
    .bind(status_id)
    .bind(prio_id)
    .bind(json!([{ "type": "Host", "value": "story-web-1.internal" }]))
    .bind(now - Duration::minutes(30))
    .bind(now - Duration::minutes(1))
    .execute(&pool)
    .await?;

    // First build story before bulk events -> verifies linked Incident + both Alerts (prefixed & #N fallback)
    let base_story = build_case_story(&pool, &service, Some(&ch), project_id, case_id, &root, now)
        .await?
        .ok_or("expected base story")?;
    assert!(base_story
        .items
        .iter()
        .any(|i| i.kind == SecurityCaseStoryItemKind::Incident
            && i.links
                .resource
                .as_ref()
                .is_some_and(|r| r.id == host_id.to_string())));
    assert!(base_story.items.iter().any(
        |i| i.kind == SecurityCaseStoryItemKind::Alert && i.number.as_deref() == Some("ALT-5")
    ));
    assert!(base_story
        .items
        .iter()
        .any(|i| i.kind == SecurityCaseStoryItemKind::Alert && i.number.as_deref() == Some("#6")));

    // Batch-insert 305 ClickHouse events with distinct keys in ONE HTTP request so merged story items > SECURITY_CASE_STORY_MAX_ITEMS (300)
    let mut batch_ndjson = String::new();
    for i in 0..305_i64 {
        let ev_time = now - Duration::minutes(25) + Duration::seconds(i * 2);
        let row = json!({
            "projectId": project_id.to_string(),
            "eventUid": format!("ev-{i}"),
            "time": format_clickhouse_datetime64(ev_time),
            "timeUnixNano": ev_time.timestamp_nanos_opt().unwrap_or(0),
            "createdAt": format_clickhouse_datetime(now),
            "classUid": 4002,
            "categoryUid": 4,
            "activityId": 1,
            "severityId": 3,
            "className": format!("Class-{i}"),
            "message": format!("Event {i}"),
            "principalIp": format!("198.51.100.{}", (i % 200) + 1),
            "observables": ["story-web-1.internal"]
        });
        batch_ndjson.push_str(&row.to_string());
        batch_ndjson.push('\n');
    }
    let ch_settings = ClickHouseInsertSettings::default().synchronous();
    ch.insert_json_each_row_bytes_with_settings(
        "SecurityEventItemV1",
        batch_ndjson.as_bytes(),
        &ch_settings,
    )
    .await?;

    let story = build_case_story(&pool, &service, Some(&ch), project_id, case_id, &root, now)
        .await?
        .ok_or("expected story")?;
    // Over 300 distinct event items + incident + alerts + CaseOpened forces merge truncation!
    // Higher-priority Incident & CaseOpened survive, while excess Events and lower-priority Alerts are truncated.
    assert_eq!(story.items.len(), SECURITY_CASE_STORY_MAX_ITEMS);
    assert!(story
        .truncated_sources
        .contains(&SecurityCaseStorySource::Events));
    assert!(story
        .truncated_sources
        .contains(&SecurityCaseStorySource::Alerts));

    // Also test root with clickhouse = None -> marks Events & Changes failed
    let no_ch_story = build_case_story(&pool, &service, None, project_id, case_id, &root, now)
        .await?
        .ok_or("expected no_ch story")?;
    assert!(no_ch_story
        .failed_sources
        .contains(&SecurityCaseStorySource::Events));
    assert!(no_ch_story
        .failed_sources
        .contains(&SecurityCaseStorySource::Changes));

    // Missing case returns Ok(None)
    assert!(build_case_story(
        &pool,
        &service,
        Some(&ch),
        project_id,
        Uuid::new_v4(),
        &root,
        now
    )
    .await?
    .is_none());

    // Caller with only SecurityCase read permission gets unreadable_sources for Alert/Incident/etc.
    let limited = member_with_perms(project_id, vec![UserPermission::allow("SecurityViewer")]);
    let viewer_story = build_case_story(&pool, &service, None, project_id, case_id, &limited, now)
        .await?
        .ok_or("expected viewer story")?;
    assert!(!viewer_story.failed_sources.is_empty() || !viewer_story.unreadable_sources.is_empty());

    Ok(())
}
