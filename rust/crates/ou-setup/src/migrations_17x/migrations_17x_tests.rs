//! Live PostgreSQL and mock-HTTP ClickHouse execution tests covering all 20
//! self-contained `17.x` migrations plus domain-runner dispatch (`migrations_17x/*`).

use super::audit_record_names::{
    withhold_audit_record_name_in_message, withhold_audit_record_name_in_sentence,
    withhold_audit_record_names_in_each_line, withhold_audit_record_names_in_sample_lines,
};
use super::postgres_devices::{
    build_device_address_book, get_device_host, get_monitor_checked_host, pick_device_for_monitor,
    read_url_host, SiteForReach,
};
use super::postgres_oncall::{
    read_interval_word, read_stored_layer_weekly_windows, read_stored_restriction,
    read_stored_rotation,
};
use super::postgres_simple::{
    container_app_feed_markdown, is_minute_read_interval, restore_container_app_request_totals,
    RestoredContainerAppMetric,
};
use super::{
    run_17x_data_migration, DomainDataMigrationRunner, DomainMigrationFuture,
    DOMAIN_DATA_MIGRATIONS_17X,
};
use crate::migrations_18x::migrations_18x_tests::mock_ch::MockClickHouse;
use crate::migrations_18x::ClickHouseMigrationContext;
use crate::test_support::{allow, migrated, refuse, TestResult};
use chrono::{Duration, Utc};
use ou_db_ch::{ClickHouseBaseline, ClusterTarget};
use ou_db_pg::testing::UnreadableRows;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[derive(Debug, Default)]
struct RecordingDomainRunner {
    calls: Arc<Mutex<Vec<String>>>,
}

impl DomainDataMigrationRunner for RecordingDomainRunner {
    fn run_domain_migration<'a>(&'a self, name: &'a str) -> DomainMigrationFuture<'a> {
        let calls = Arc::clone(&self.calls);
        let owned = name.to_string();
        Box::pin(async move {
            if let Ok(mut guard) = calls.lock() {
                guard.push(owned);
            }
            Ok(())
        })
    }
}

#[tokio::test]
async fn clickhouse_17x_and_domain_dispatch_cover_active_missing_and_errors() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
    let baseline = ClickHouseBaseline::embedded()?;
    let target = ClusterTarget::new("oneuptime", "oneuptime", None)?;

    // Unknown migration returns None.
    assert!(
        run_17x_data_migration("NotA17xMigration", &pool, None, None)
            .await
            .is_none()
    );

    // Domain runner dispatch (missing runner -> Err, present runner -> Ok).
    let domain_name = DOMAIN_DATA_MIGRATIONS_17X[0];
    let missing_runner = run_17x_data_migration(domain_name, &pool, None, None)
        .await
        .ok_or("expected Some for domain migration")?;
    assert!(missing_runner.is_err());

    let runner = RecordingDomainRunner::default();
    for &name in DOMAIN_DATA_MIGRATIONS_17X {
        let res = run_17x_data_migration(name, &pool, None, Some(&runner))
            .await
            .ok_or("expected Some for domain migration")?;
        res?;
    }
    assert_eq!(
        runner.calls.lock().map(|g| g.len()).unwrap_or(0),
        DOMAIN_DATA_MIGRATIONS_17X.len()
    );

    let ch_17x = [
        "AddAmortizedAndNetCostColumnsToCloudCost",
        "AddAuditLogWorkflowRunAsColumns",
        "CopyAuditLogWorkflowRunAsGiverColumns",
        "MaterializeSecurityEventCreatedAtIndex",
    ];
    for name in ch_17x {
        let res = run_17x_data_migration(name, &pool, None, None)
            .await
            .ok_or("expected Some")?;
        assert!(res.is_err(), "{name} should fail when ch is None");
    }

    // Active ClickHouse mock: tables exist, old giver columns exist, new columns missing.
    let mock_active = MockClickHouse::start(|_path, sql| {
        if sql.contains("FROM system.tables") {
            return (200, "{\"found\":1}\n".to_string());
        }
        if sql.contains("FROM system.columns") {
            let found = usize::from(sql.contains("workflowRunAsGivenBy"));
            return (200, format!("{{\"found\":{found}}}\n"));
        }
        (200, String::new())
    })
    .await?;
    let ctx = ClickHouseMigrationContext {
        client: &mock_active.client,
        baseline,
        target: &target,
    };
    for name in ch_17x {
        run_17x_data_migration(name, &pool, Some(ctx), None)
            .await
            .ok_or("expected Some")??;
    }
    let stmts = mock_active.statements();
    assert!(stmts.iter().any(|s| s.contains("CloudCostV1Local")));
    assert!(stmts
        .iter()
        .any(|s| s.contains("UPDATE workflowRunAsGiverUserId")));
    assert!(stmts
        .iter()
        .any(|s| s.contains("MATERIALIZE INDEX idx_created_at")));

    // Missing tables / no old giver columns / columns already present -> no-op paths.
    let mock_noop = MockClickHouse::start(|_path, sql| {
        if sql.contains("FROM system.tables") {
            let found = usize::from(sql.contains("AuditLogV2Local"));
            return (200, format!("{{\"found\":{found}}}\n"));
        }
        if sql.contains("FROM system.columns") {
            let found = usize::from(!sql.contains("workflowRunAsGivenBy"));
            return (200, format!("{{\"found\":{found}}}\n"));
        }
        (200, String::new())
    })
    .await?;
    let ctx_noop = ClickHouseMigrationContext {
        client: &mock_noop.client,
        baseline,
        target: &target,
    };
    for name in ch_17x {
        run_17x_data_migration(name, &pool, Some(ctx_noop), None)
            .await
            .ok_or("expected Some")??;
    }

    Ok(())
}

async fn seed_17x_security_and_audit_copies(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<(Uuid, Uuid, Uuid), sqlx::Error> {
    let sc_status = Uuid::new_v4();
    let sc_prio = Uuid::new_v4();
    let sec_case = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Open', 'sc-open', '#ef4444', 1)"#,
    )
    .bind(sc_status)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', 'sc-high', '#ef4444', 1)"#,
    )
    .bind(sc_prio)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title", "description", "securityCaseStatusId", "securityCasePriorityId")
           VALUES ($1, 1, $2, 'Case1', $3, $4, $5)"#,
    )
    .bind(sec_case)
    .bind(project_id)
    .bind("Details\n**Message:** `Alice created the API key \"Prod Key\"`\nSample event: Bob deleted the team \"Ops\"")
    .bind(sc_status)
    .bind(sc_prio)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityTelemetrySource" ("_id", "version", "projectId", "kind")
           VALUES ($1, 1, $2, 'audit-log')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;

    let snapshot = json!({
        "vendorName": "OneUptime",
        "productName": "OneUptime Audit Log",
        "message": "Alice created the API key \"Prod Key\"",
        "targetResource": "API Key: Prod Key",
        "attributes": {
            "oneuptime.source": "audit-log",
            "audit.resource_type": "API Key",
            "audit.resource_id": "key-123",
            "audit.resource_name": "Prod Key",
            "audit.action": "Create"
        }
    });
    let det_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityDetection" (
               "_id", "version", "projectId", "securityCaseId", "title", "source", "fingerprint",
               "sampleMessage", "description", "matchedEvents"
           ) VALUES ($1, 1, $2, $3, 'Det', 'audit-log', 'fp-1', $4, $5, $6::jsonb)"#,
    )
    .bind(det_id)
    .bind(project_id)
    .bind(sec_case)
    .bind("Alice created the API key \"Prod Key\"")
    .bind("Sample event: `Alice created the API key \"Prod Key\"`")
    .bind(json!({ "events": [snapshot] }))
    .execute(pool)
    .await?;

    let ev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseEvidence" (
               "_id", "version", "projectId", "securityCaseId", "kind", "name", "eventSnapshot"
           ) VALUES ($1, 1, $2, $3, 'Event', 'Alice created the API key "Prod Key"', $4::jsonb)"#,
    )
    .bind(ev_id)
    .bind(project_id)
    .bind(sec_case)
    .bind(&snapshot)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityCaseFeed" (
               "_id", "version", "projectId", "securityCaseId",
               "feedInfoInMarkdown", "moreInformationInMarkdown",
               "securityCaseFeedEventType", "displayColor"
           ) VALUES ($1, 1, $2, $3, 'Evidence added', $4, 'Evidence', '#6b7280')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(sec_case)
    .bind("Alice created the API key \"Prod Key\"\nLine 2")
    .execute(pool)
    .await?;

    // Alert, AlertFeed, Incident, IncidentFeed copies
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Open', 'i-open', '#ef4444', 1)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'i-sev1', '#ef4444', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "description")
           VALUES ($1, 1, $2, 'Inc1', 'inc-17', $3, $4, 'Sample event: Alice deleted the custom role "Admin"')"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentFeed" ("_id", "version", "projectId", "incidentId", "feedInfoInMarkdown", "incidentFeedEventType", "displayColor")
           VALUES ($1, 1, $2, $3, 'Sample event: Alice deleted the custom role "Admin"', 'IncidentCreated', '#ef4444')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(inc_id)
    .execute(pool)
    .await?;

    let al_state = Uuid::new_v4();
    let al_sev = Uuid::new_v4();
    let al_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order")
           VALUES ($1, 1, $2, 'Open', '#ef4444', 1)"#,
    )
    .bind(al_state)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', 'a-high', '#ef4444', 1)"#,
    )
    .bind(al_sev)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "description")
           VALUES ($1, 1, $2, 'Al1', $3, $4, 'Sample event: Alice downloaded the packet capture "cap-1"')"#,
    )
    .bind(al_id)
    .bind(project_id)
    .bind(al_state)
    .bind(al_sev)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertFeed" ("_id", "version", "projectId", "alertId", "feedInfoInMarkdown", "alertFeedEventType", "displayColor")
           VALUES ($1, 1, $2, $3, 'Sample event: Alice downloaded the packet capture "cap-1"', 'AlertCreated', '#ef4444')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(al_id)
    .execute(pool)
    .await?;

    Ok((sec_case, det_id, inc_id))
}

async fn seed_17x_devices_monitors_oncall(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    inc_id: Uuid,
) -> Result<(Uuid, Uuid, Uuid, Uuid, Uuid), sqlx::Error> {
    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "key", "name", "slug", "probeVersion")
           VALUES ($1, 1, $2, 'k-17', 'Probe17', 'probe-17', '1.0.0')"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    let parent_site = Uuid::new_v4();
    let child_site = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "probeId")
           VALUES ($1, 1, $2, 'Parent', 'parent-17', $3)"#,
    )
    .bind(parent_site)
    .bind(project_id)
    .bind(probe_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "parentSiteId")
           VALUES ($1, 1, $2, 'Child', 'child-17', $3)"#,
    )
    .bind(child_site)
    .bind(project_id)
    .bind(parent_site)
    .execute(pool)
    .await?;

    let dev_site = Uuid::new_v4();
    let dev_nosite = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "siteId")
           VALUES ($1, 1, $2, 'SiteDev', 'site-dev', '10.20.0.5', $3),
                  ($4, 1, $2, 'NoSiteDev', 'nosite-dev', 'web.internal.local', NULL)"#,
    )
    .bind(dev_site)
    .bind(project_id)
    .bind(child_site)
    .bind(dev_nosite)
    .execute(pool)
    .await?;

    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ($1, 1, $2, 'Up', 'up-17', '#22c55e', 1)"#,
    )
    .bind(status_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    let ping_mon = Uuid::new_v4();
    let web_mon = Uuid::new_v4();
    let mdm_mon = Uuid::new_v4();
    let ca_mon = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
           VALUES
             ($1, 1, $2, 'PingSite', 'ping-site', 'Ping', $3, $4::jsonb),
             ($5, 1, $2, 'WebNoSite', 'web-nosite', 'Website', $3, $6::jsonb),
             ($7, 1, $2, 'MdmMon', 'mdm-mon', 'Metrics', $3, $8::jsonb),
             ($9, 1, $2, 'CaMon', 'ca-mon', 'Metrics', $3, $10::jsonb)"#,
    )
    .bind(ping_mon)
    .bind(project_id)
    .bind(status_id)
    .bind(json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": { "monitorDestination": { "_type": "IP", "value": "10.20.0.5" } } }] }
    }))
    .bind(web_mon)
    .bind(json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": { "monitorDestination": { "_type": "URL", "value": "https://web.internal.local/health" } } }] }
    }))
    .bind(mdm_mon)
    .bind(json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": { "metricMonitor": { "metricViewConfig": { "queryConfigs": [{ "metricQueryData": { "filterData": { "metricName": "oneuptime.managed_device.check_in.age", "attributes": { "oneuptime.managed_device.connection.id": "conn-1" } } } }] } } } }] }
    }))
    .bind(ca_mon)
    .bind(json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": { "metricMonitor": { "rollingTime": "Past 1 Hour", "metricViewConfig": { "queryConfigs": [
            { "metricQueryData": { "filterData": { "metricName": "azure_requests_total", "aggegationType": "Avg", "attributes": { "azuremonitor.resource_id": "/subscriptions/s1/resourceGroups/rg/providers/Microsoft.App/containerApps/app-a" } } } },
            { "metricQueryData": { "filterData": { "metricName": "azure_requests_count", "attributes": { "azuremonitor.resource_id": "/subscriptions/s1/resourceGroups/rg/providers/Microsoft.App/containerApps/app-a" } } } }
        ] } } } }] }
    }))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "monitorId", "probeId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(ping_mon)
    .bind(probe_id)
    .execute(pool)
    .await?;

    // LLM log, StatusPageResource, MetricPipelineRule, VideoCallConnection + IncidentVideoCall
    sqlx::query(
        r#"INSERT INTO "LlmLog" ("_id", "version", "projectId", "feature", "status", "requestPrompt", "responsePreview", "statusMessage")
           VALUES ($1, 1, $2, 'DataSecurityIssueExplanation', 'Error', 'secret prompt', 'secret answer', 'raw stack trace')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;

    let sp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'SP17', 'sp-17')"#,
    )
    .bind(sp_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" ("_id", "version", "projectId", "statusPageId", "displayName", "order")
           VALUES ($1, 1, $2, $3, 'EmptyRow', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(sp_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "MetricPipelineRule" ("_id", "version", "projectId", "name", "ruleType", "addAttributeKey", "filters")
           VALUES
             ($1, 1, $2, 'EmailRule', 'RedactAttribute', 'user.email', $3::jsonb),
             ($4, 1, $2, 'SsnRule', 'RedactAttribute', 'user.ssn', $5::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!([{ "checkOn": "Attribute", "attributeKey": "user.email", "conditionType": "Matches Regex", "value": r"(?<![A-Za-z0-9._%+-])[A-Za-z0-9._%+-]{1,64}@[A-Za-z0-9.-]{1,253}\.[A-Za-z]{2,24}(?![A-Za-z0-9-])" }]))
    .bind(Uuid::new_v4())
    .bind(json!([{ "checkOn": "Attribute", "attributeKey": "user.ssn", "conditionType": "Matches Regex", "value": r"(?<![A-Za-z0-9]|[0-9][-. ])[0-9]{3}(?:-[0-9]{2}-|\.[0-9]{2}\.| [0-9]{2} )[0-9]{4}(?![A-Za-z0-9]|[-. ][0-9])" }]))
    .execute(pool)
    .await?;

    let conn_active = Uuid::new_v4();
    let conn_removed = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "VideoCallConnection" ("_id", "version", "projectId", "name", "provider", "authMethod", "connectedAccountId", "lastError")
           VALUES
             ($1, 1, $2, 'ZoomActive', 'Zoom', 'OAuth', 'acct-123', NULL),
             ($3, 1, $2, 'ZoomRemoved', 'Zoom', 'OAuth', NULL, 'OneUptime was removed from the Zoom account this connection signed in with, so its sign-in was deleted. Reconnect Zoom in Project Settings > Workspace > Video Calls to start calls again.')"#,
    )
    .bind(conn_active)
    .bind(project_id)
    .bind(conn_removed)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentVideoCall" ("_id", "version", "projectId", "incidentId", "provider", "joinUrl", "videoCallConnectionId", "transcriptSource")
           VALUES
             ($1, 1, $2, $3, 'Zoom', 'https://zoom.us/1', $4, 'Provider'),
             ($5, 1, $2, $3, 'Zoom', 'https://zoom.us/2', $6, 'Provider')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(inc_id)
    .bind(conn_active)
    .bind(Uuid::new_v4())
    .bind(conn_removed)
    .execute(pool)
    .await?;

    // On-call schedule + layers + deleted-policy time logs
    let sched_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug", "timezone")
           VALUES ($1, 1, $2, 'Sched17', 'sched-17', 'America/New_York')"#,
    )
    .bind(sched_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    let now = Utc::now();
    // Layer 1: typo `restictionType` + non-canonical rotation `weekly` + misaligned weekly window
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "version", "projectId", "onCallDutyPolicyScheduleId", "name", "order", "startsAt", "handOffTime", "restrictionTimes", "rotation")
           VALUES
             ($1, 1, $2, $3, 'Layer1', 1, $4, $4, $5::jsonb, $6::jsonb),
             ($7, 1, $2, $3, 'Layer2', 2, $4, $4, $8::jsonb, $9::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(sched_id)
    .bind(now)
    .bind(json!({
        "_type": "RestrictionTimes",
        "value": {
            "restictionType": "Weekly",
            "weeklyRestrictionTimes": [{
                "startDay": "Monday",
                "startTime": { "_type": "DateTime", "value": "2026-01-07T14:00:00.000Z" },
                "endDay": "Monday",
                "endTime": { "_type": "DateTime", "value": "2026-01-07T22:00:00.000Z" }
            }]
        }
    }))
    .bind(json!({ "_type": "Recurring", "value": { "intervalType": "weekly", "intervalCount": 1 } }))
    .bind(Uuid::new_v4())
    .bind(json!({
        "_type": "RestrictionTimes",
        "value": {
            "dayRestrictionTimes": {
                "startTime": "2026-01-05T09:00:00.000Z",
                "endTime": "2026-01-05T17:00:00.000Z"
            }
        }
    }))
    .bind(json!({ "_type": "Recurring", "value": { "intervalType": "Day", "intervalCount": 1 } }))
    .execute(pool)
    .await?;

    // Open time logs referencing two deleted (non-existent) policies:
    // deleted_pol_audit -> ended via ClickHouse AuditLogV2 deletion time
    // deleted_pol_stint -> ended via newer stint start (and own start for latest stint)
    let deleted_pol_audit = Uuid::new_v4();
    let deleted_pol_stint = Uuid::new_v4();
    let start_old = now - Duration::days(3);
    let start_new = now - Duration::days(1);
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog" ("_id", "version", "projectId", "userId", "onCallDutyPolicyId", "startsAt", "createdAt")
           VALUES
             ($1, 1, $2, $3, $4, $5, $5),
             ($6, 1, $2, $3, $7, $5, $5),
             ($8, 1, $2, $3, $7, $9, $9)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(deleted_pol_audit)
    .bind(start_old)
    .bind(Uuid::new_v4())
    .bind(deleted_pol_stint)
    .bind(Uuid::new_v4())
    .bind(start_new)
    .execute(pool)
    .await?;

    Ok((ping_mon, dev_site, deleted_pol_audit, sched_id, ca_mon))
}

#[tokio::test]
async fn postgres_17x_migrations_execute_end_to_end_with_mock_clickhouse() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
    let baseline = ClickHouseBaseline::embedded()?;
    let target = ClusterTarget::new("oneuptime", "oneuptime", None)?;

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Proj17', 'proj-17')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, 'u17@example.com', 'u17')"#)
        .bind(user_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'T17', 't-17')"#,
    )
    .bind(team_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    let (sec_case, det_id, inc_id) = seed_17x_security_and_audit_copies(&pool, project_id).await?;
    let (ping_mon, dev_site, deleted_pol_audit, sched_id, ca_mon) =
        seed_17x_devices_monitors_oncall(&pool, project_id, user_id, inc_id).await?;

    let deleted_ts = (Utc::now() - Duration::days(2)).timestamp();
    let mock = MockClickHouse::start(move |_path, sql| {
        if sql.contains("FROM system.tables") {
            return (200, "{\"found\":1}\n".to_string());
        }
        if sql.contains("FROM oneuptime.AuditLogV2") {
            let row = json!({
                "deletedPolicyProjectId": project_id.to_string(),
                "deletedPolicyId": deleted_pol_audit.to_string(),
                "deletedAtSeconds": [deleted_ts],
            });
            return (200, format!("{row}\n"));
        }
        (200, String::new())
    })
    .await?;
    let ctx = ClickHouseMigrationContext {
        client: &mock.client,
        baseline,
        target: &target,
    };

    let pg_17x = [
        "BackfillSecurityCaseNextStepCheckAt",
        "AddSecurityCaseStepRegressedNotificationSettingsForUsers",
        "LinkMonitorsToTheirNetworkDevices",
        "RequireTokenToAcknowledgeOnCallPages",
        "KeepManagedDeviceCheckInMonitorsOnAndroid",
        "RedactDataSecurityIssueExplanationLogs",
        "WithholdAuditRecordNamesInSecurityEvents",
        "AddSecurityCaseAiHandOffNotificationSettingsForUsers",
        "RestoreContainerAppRequestMonitorTotals",
        "DeleteStatusPageResourcesThatShowNothing",
        "MetricScrubRulesMatchTheirPatternType",
        "EndOnCallTimeLogsOfDeletedPolicies",
        "MetricScrubRulesOfPhoneAndSsnMatchTheirPatternType",
        "RepairScheduleLayerRestrictionTypes",
        "MoveWeeklyWindowsOntoTheirDays",
        "BackfillIncidentCallTranscriptSignInAccount",
    ];
    let unreadable = UnreadableRows::beside(&pool).await?;
    for name in pg_17x {
        run_17x_data_migration(name, &pool, Some(ctx), None)
            .await
            .ok_or("expected Some")??;
    }
    assert_eq!(unreadable.lost(&pool).await?, Vec::<String>::new());

    // Verify outcomes across the 17.x migrations.
    let next_check: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "nextStepCheckAt" FROM "SecurityCase" WHERE "_id" = $1"#)
            .bind(sec_case)
            .fetch_one(&pool)
            .await?;
    assert!(next_check.is_some());

    let det_msg: Option<String> =
        sqlx::query_scalar(r#"SELECT "sampleMessage" FROM "SecurityDetection" WHERE "_id" = $1"#)
            .bind(det_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(det_msg.as_deref(), Some("Alice created an API key"));

    let linked_dev: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "networkDeviceId" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(ping_mon)
            .fetch_one(&pool)
            .await?;
    assert_eq!(linked_dev, Some(dev_site));

    let ca_feeds: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*)::bigint FROM "MonitorFeed" WHERE "monitorId" = $1"#)
            .bind(ca_mon)
            .fetch_one(&pool)
            .await?;
    assert_eq!(ca_feeds, 1);

    let open_logs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "OnCallDutyPolicyTimeLog" WHERE "projectId" = $1 AND "endsAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(open_logs, 0);

    let shift_ver: i32 = sqlx::query_scalar(
        r#"SELECT COALESCE("shiftConfigVersion", 0) FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
    )
    .bind(sched_id)
    .fetch_one(&pool)
    .await?;
    assert!(shift_ver >= 1);

    let call_accounts: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT "transcriptSignInAccountId" FROM "IncidentVideoCall" WHERE "projectId" = $1 ORDER BY "joinUrl""#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(call_accounts.len(), 2);
    assert_eq!(call_accounts[0].as_deref(), Some("acct-123"));
    assert!(call_accounts[1]
        .as_deref()
        .is_some_and(|s| s.starts_with("removed-sign-in:")));

    // Also exercise ClickHouse error fallback in EndOnCallTimeLogsOfDeletedPolicies.
    let failing_ch = MockClickHouse::start(|_path, _sql| (500, "ch down".to_string())).await?;
    let ctx_fail = ClickHouseMigrationContext {
        client: &failing_ch.client,
        baseline,
        target: &target,
    };
    run_17x_data_migration(
        "EndOnCallTimeLogsOfDeletedPolicies",
        &pool,
        Some(ctx_fail),
        None,
    )
    .await
    .ok_or("expected Some")??;

    // Verify all 7 security-case notification event types were seeded.
    let notif_rows: Vec<(String,)> = sqlx::query(
        r#"SELECT "eventType" FROM "UserNotificationSetting" WHERE "projectId" = $1 AND "userId" = $2"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_all(&pool)
    .await?
    .into_iter()
    .map(|r| -> Result<(String,), sqlx::Error> { Ok((r.try_get("eventType")?,)) })
    .collect::<Result<_, _>>()?;
    assert_eq!(notif_rows.len(), 7);

    Ok(())
}

#[tokio::test]
async fn migrations_17x_edge_cases_and_refusal_paths() -> TestResult {
    ou_testkit::trace_everything();
    // 1. postgres_devices pure edge cases
    assert_eq!(get_device_host("[::1"), "");
    assert_eq!(get_device_host("[]"), "");
    assert_eq!(get_device_host("host.local"), "host.local");
    assert_eq!(read_url_host("no-scheme"), "");
    assert_eq!(read_url_host("1bad://host"), "");
    assert_eq!(read_url_host("https://host:8443/path?x=1#f"), "host");
    assert_eq!(read_url_host("https://[::1/bad"), "[::1");
    // What a monitor's steps check: a host all of them share, as each kind of address is stored.
    let checked_by = |monitor_type: &str, checked: &[Value]| {
        let steps: Vec<Value> = checked
            .iter()
            .map(|what| json!({ "_type": "MonitorStep", "value": { "monitorDestination": what } }))
            .collect();
        let steps =
            json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": steps } });
        get_monitor_checked_host(monitor_type, &steps)
    };
    let stored = |kind: &str, value: &str| json!({ "_type": kind, "value": value });
    let (ip, name) = (stored("IP", "10.0.0.1"), stored("Hostname", "a.local:22"));
    let url = stored("URL", "https://a.local/x");
    for (monitor_type, checked, host) in [
        ("Ping", vec![ip.clone()], "10.0.0.1"),
        ("Port", vec![name.clone()], "a.local"),
        (
            "Ping",
            vec![stored("Hostname", " A.local "), name.clone()],
            "A.local",
        ),
        ("Ping", vec![name.clone(), ip], ""),
        (
            "Ping",
            vec![stored("Hostname", "{{monitorSecrets.host}}")],
            "",
        ),
        ("Ping", vec![json!("10.0.0.1")], "10.0.0.1"),
        ("Website", vec![url.clone()], "a.local"),
        ("Website", vec![json!("https://a.local/x")], "a.local"),
        ("Website", vec![name], ""),
        ("Website", vec![Value::Null], ""),
        ("Manual", vec![url], ""),
    ] {
        assert_eq!(checked_by(monitor_type, &checked), host, "{checked:?}");
    }
    assert_eq!(get_monitor_checked_host("Ping", &json!({})), "");

    let p1 = Uuid::new_v4();
    let d1 = Uuid::new_v4();
    let d2 = Uuid::new_v4();
    let s1 = Uuid::new_v4();
    let steps = json!({"_type":"MonitorSteps","value":{"monitorStepsInstanceArray":[
        {"_type":"MonitorStep","value":{"monitorDestination":"10.0.0.1"}}
    ]}});
    // Tie between 2 directly polled devices -> None
    let tie_book = build_device_address_book(
        &[
            (d1, Some("10.0.0.1".into()), None, Some(p1)),
            (d2, Some("10.0.0.1".into()), None, Some(p1)),
        ],
        &[],
    );
    assert_eq!(
        pick_device_for_monitor(&tie_book, "Ping", &steps, &[p1]),
        None
    );
    // Probe polling a no-site device reaches another no-site device
    let nosite_book = build_device_address_book(
        &[
            (d1, Some("10.0.0.9".into()), None, Some(p1)),
            (d2, Some("10.0.0.1".into()), None, None),
        ],
        &[],
    );
    assert_eq!(
        pick_device_for_monitor(&nosite_book, "Ping", &steps, &[p1]),
        Some(d2)
    );
    // Unknown reach with device inside a site -> None
    let site_book = build_device_address_book(
        &[(d1, Some("10.0.0.1".into()), Some(s1), None)],
        &[SiteForReach {
            id: s1,
            probe_id: None,
            parent_site_id: Some(s1), // cycle terminates cleanly
        }],
    );
    assert_eq!(
        pick_device_for_monitor(&site_book, "Ping", &steps, &[]),
        None
    );

    // 2. postgres_oncall pure edge cases
    assert!(read_stored_restriction(&json!({})).is_none());
    let inferred_none = read_stored_restriction(&json!({
        "_type": "RestrictionTimes",
        "value": { "weeklyRestrictionTimes": null, "dayRestrictionTimes": { "startTime": "2026-01-05 09:00:00", "endTime": "2026-01-05 09:00:00" } }
    }));
    assert_eq!(inferred_none.map(|r| r.type_now), Some("None"));
    let inferred_weekly = read_stored_restriction(&json!({
        "_type": "RestrictionTimes",
        "value": { "weeklyRestrictionTimes": [{ "startTime": "2026-01-05T09:00:00", "endTime": "2026-01-05T17:00:00" }] }
    }));
    assert_eq!(inferred_weekly.map(|r| r.type_now), Some("Weekly"));
    for (w, exp) in [
        ("hourly", Some("Hour")),
        ("days", Some("Day")),
        ("monthly", Some("Month")),
        ("annually", Some("Year")),
        ("bogus", None),
    ] {
        assert_eq!(read_interval_word(w), exp);
    }
    assert!(read_stored_rotation(&json!({})).is_none());
    assert!(
        read_stored_rotation(&json!({"_type":"Recurring","value":{"intervalType":"Week"}}))
            .is_none()
    );
    let num_rot = read_stored_rotation(&json!({"_type":"Recurring","value":{"intervalType":42}}));
    assert_eq!(num_rot.map(|r| r.interval_now), Some("Day"));
    assert!(read_stored_layer_weekly_windows(&json!({}), None).is_none());

    // 3. audit_record_names pure edge cases
    let long_name = "X".repeat(130);
    assert_eq!(
        withhold_audit_record_name_in_message(
            &format!("Alice authorized the MCP client \"{long_name}\""),
            "MCP Client Authorization",
            "Create",
            &long_name,
            "Claude"
        ),
        format!("Alice authorized the MCP client \"{long_name}\"")
    );
    assert_eq!(
        withhold_audit_record_name_in_message(
            "Alice authorized the MCP client \"SecretClient\"",
            "MCP Client Authorization",
            "Create",
            "SecretClient",
            ""
        ),
        "Alice authorized an MCP client"
    );
    assert_eq!(
        withhold_audit_record_name_in_message(
            "Alice gave an API key a custom role \"Role1\"",
            "API Key Custom Role",
            "Create",
            "Role1",
            ""
        ),
        "Alice gave an API key a custom role"
    );
    assert_eq!(
        withhold_audit_record_name_in_message(
            "Alice took a custom role away from a team \"Role1\"",
            "Team Custom Role",
            "Delete",
            "Role1",
            ""
        ),
        "Alice took a custom role away from a team"
    );
    assert_eq!(
        withhold_audit_record_name_in_sentence("Alice changed the protected entity \"Prod\""),
        "Alice changed a protected entity"
    );
    assert_eq!(
        withhold_audit_record_names_in_sample_lines(
            "Sample event: `` Alice deleted the security playbook \"PB\" ``\nOther"
        ),
        "Sample event: `Alice deleted a security playbook`\nOther"
    );
    assert_eq!(withhold_audit_record_names_in_each_line(""), "");
    assert_eq!(
        withhold_audit_record_names_in_sample_lines("plain text"),
        "plain text"
    );

    // 4. postgres_simple (17.x) pure edge cases
    let mut mm = serde_json::Map::new();
    mm.insert("aggregatesWholeWindow".into(), json!(true));
    assert!(!is_minute_read_interval(&mm));
    mm.clear();
    mm.insert("rollingTime".into(), json!("Past 2 hours"));
    assert!(is_minute_read_interval(&mm));
    mm.insert("rollingTime".into(), json!("Past 2 days"));
    assert!(!is_minute_read_interval(&mm));
    mm.insert("rollingTime".into(), json!("Past 15 min"));
    assert!(is_minute_read_interval(&mm));
    mm.insert("rollingTime".into(), json!("weird"));
    assert!(!is_minute_read_interval(&mm));
    let multi_md = container_app_feed_markdown(&[
        RestoredContainerAppMetric {
            resource_name: "app1".into(),
            metric_name: "azure_requests_total".into(),
        },
        RestoredContainerAppMetric {
            resource_name: "app2".into(),
            metric_name: "azure_requests_count".into(),
        },
    ]);
    assert!(multi_md.contains("each Container App's total requests"));

    // 5. Empty DB & refusal paths on live PG
    let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
    // Empty NetworkDevice table triggers early exit in LinkMonitorsToTheirNetworkDevices.
    run_17x_data_migration("LinkMonitorsToTheirNetworkDevices", &pool, None, None)
        .await
        .ok_or("expected Some")??;

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'E17', 'e-17')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, 'e17@x.com', 'e17')"#)
        .bind(user_id)
        .execute(&pool)
        .await?;
    let (_sc, _det, inc_id) = seed_17x_security_and_audit_copies(&pool, project_id).await?;
    let _ = seed_17x_devices_monitors_oncall(&pool, project_id, user_id, inc_id).await?;

    // Trigger refusal on SecurityCase UPDATE, Monitor UPDATE, MonitorFeed INSERT
    for (table, op, migration) in [
        (
            "SecurityCase",
            "UPDATE",
            "BackfillSecurityCaseNextStepCheckAt",
        ),
        (
            "Monitor",
            "UPDATE",
            "KeepManagedDeviceCheckInMonitorsOnAndroid",
        ),
        (
            "Monitor",
            "UPDATE",
            "RestoreContainerAppRequestMonitorTotals",
        ),
        (
            "SecurityDetection",
            "UPDATE",
            "WithholdAuditRecordNamesInSecurityEvents",
        ),
    ] {
        refuse(&pool, table, op).await?;
        run_17x_data_migration(migration, &pool, None, None)
            .await
            .ok_or("expected Some")??;
        allow(&pool, table, op).await?;
    }

    // EndOnCallTimeLogsOfDeletedPolicies with ClickHouse table missing & mid-query error
    let baseline = ClickHouseBaseline::embedded()?;
    let target = ClusterTarget::new("oneuptime", "oneuptime", None)?;
    let mock_mid_err = MockClickHouse::start(|_path, sql| {
        if sql.contains("FROM system.tables") {
            return (200, "{\"found\":1}\n".to_string());
        }
        (500, "AuditLogV2 read timeout".to_string())
    })
    .await?;
    let ctx_err = ClickHouseMigrationContext {
        client: &mock_mid_err.client,
        baseline,
        target: &target,
    };
    run_17x_data_migration(
        "EndOnCallTimeLogsOfDeletedPolicies",
        &pool,
        Some(ctx_err),
        None,
    )
    .await
    .ok_or("expected Some")??;

    // Cover malformed AuditLogV2 rows in EndOnCallTimeLogsOfDeletedPolicies, respell-only/DaysFilledIn/ToCheck
    // schedule layers + OnCallDutyPolicySchedule refusal in RepairScheduleLayerRestrictionTypes / MoveWeeklyWindowsOntoTheirDays,
    // and long/empty evidence snapshots in WithholdAuditRecordNamesInSecurityEvents!
    let sc_status: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityCaseStatus" WHERE "projectId" = $1 LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let sc_prio: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityCasePriority" WHERE "projectId" = $1 LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let sc2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title", "securityCaseStatusId", "securityCasePriorityId")
           VALUES ($1, 1, $2, 'CaseEv', $3, $4)"#,
    )
    .bind(sc2)
    .bind(project_id)
    .bind(sc_status)
    .bind(sc_prio)
    .execute(&pool)
    .await?;
    let long_msg = format!("{} Alice created the API key \"Secret\"", "A".repeat(520));
    for (name, snap) in [
        (
            "LongEv",
            json!({
                "vendorName": "OneUptime", "productName": "OneUptime Audit Log",
                "message": long_msg, "targetResource": "API Key",
                "attributes": { "oneuptime.source": "audit-log", "audit.resource_type": "API Key", "audit.resource_name": "Secret", "audit.action": "Create" }
            }),
        ),
        (
            "ClassEv",
            json!({
                "vendorName": "OneUptime", "productName": "OneUptime Audit Log",
                "message": "", "className": "IAM", "activityName": "Create",
                "attributes": { "oneuptime.source": "audit-log", "audit.resource_type": "Audit Log Export", "audit.resource_name": "Exp1", "audit.action": "Create" }
            }),
        ),
        (
            "EmptyEv",
            json!({
                "vendorName": "OneUptime", "productName": "OneUptime Audit Log",
                "message": "",
                "attributes": { "oneuptime.source": "audit-log", "audit.resource_type": "Team", "audit.resource_name": "T1", "audit.action": "Update" }
            }),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityCaseEvidence" ("_id", "version", "projectId", "securityCaseId", "kind", "name", "eventSnapshot")
               VALUES ($1, 1, $2, $3, 'Event', $4, $5::jsonb)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(sc2)
        .bind(name)
        .bind(snap)
        .execute(&pool)
        .await?;
    }
    run_17x_data_migration(
        "WithholdAuditRecordNamesInSecurityEvents",
        &pool,
        None,
        None,
    )
    .await
    .ok_or("expected Some")??;

    // Schedule without timezone + layers exercising respell-only, DaysFilledIn, ToCheck + mark_schedules_changed refusal
    let sched_null_tz = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug", "timezone")
           VALUES ($1, 1, $2, 'NoTzSched', 'notz-sched', NULL)"#,
    )
    .bind(sched_null_tz)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "version", "projectId", "onCallDutyPolicyScheduleId", "name", "order", "startsAt", "handOffTime", "restrictionTimes", "rotation")
           VALUES
             ($1, 1, $2, $3, 'RespellOnly', 1, $4, $4, $5::jsonb, $6::jsonb),
             ($7, 1, $2, $3, 'FillDays', 2, $4, $4, $8::jsonb, $6::jsonb),
             ($9, 1, $2, $3, 'ToCheckLayer', 3, $4, $4, $10::jsonb, $6::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(sched_null_tz)
    .bind(now)
    .bind(json!({"_type":"RestrictionTimes","value":{"restictionType":"None","dayRestrictionTimes":null,"weeklyRestrictionTimes":[]}}))
    .bind(json!({"_type":"Recurring","value":{"intervalType":"Day","intervalCount":1}}))
    .bind(Uuid::new_v4())
    .bind(json!({"_type":"RestrictionTimes","value":{"restrictionType":"Weekly","weeklyRestrictionTimes":[{"startTime":"2026-01-05T09:00:00.000Z","endTime":"2026-01-05T17:00:00.000Z"}]}}))
    .bind(Uuid::new_v4())
    .bind(json!({"_type":"RestrictionTimes","value":{"restrictionType":"Weekly","weeklyRestrictionTimes":[{"startDay":"Tuesday","startTime":"2026-01-05T23:30:00.000Z","endDay":"Tuesday","endTime":"2026-01-06T09:00:00.000Z"}]}}))
    .execute(&pool)
    .await?;
    refuse(&pool, "OnCallDutyPolicySchedule", "UPDATE").await?;
    run_17x_data_migration("RepairScheduleLayerRestrictionTypes", &pool, None, None)
        .await
        .ok_or("expected Some")??;
    run_17x_data_migration("MoveWeeklyWindowsOntoTheirDays", &pool, None, None)
        .await
        .ok_or("expected Some")??;
    allow(&pool, "OnCallDutyPolicySchedule", "UPDATE").await?;

    // Open log + malformed AuditLogV2 response rows
    let del_pol = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog" ("_id", "version", "projectId", "userId", "onCallDutyPolicyId", "startsAt")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(del_pol)
    .bind(now - Duration::days(1))
    .execute(&pool)
    .await?;
    let mock_malformed = MockClickHouse::start(move |_path, sql| {
        if sql.contains("FROM system.tables") {
            return (200, "{\"found\":1}\n".to_string());
        }
        let rows = [
            json!({}),
            json!({"deletedPolicyProjectId": "bad-uuid", "deletedPolicyId": "bad"}),
            json!({"deletedPolicyProjectId": project_id.to_string(), "deletedPolicyId": del_pol.to_string()}),
            json!({"deletedPolicyProjectId": project_id.to_string(), "deletedPolicyId": del_pol.to_string(), "deletedAtSeconds": ["1770000000", 0]}),
        ]
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
        (200, format!("{rows}\n"))
    })
    .await?;
    let ctx_mal = ClickHouseMigrationContext {
        client: &mock_malformed.client,
        baseline,
        target: &target,
    };
    run_17x_data_migration(
        "EndOnCallTimeLogsOfDeletedPolicies",
        &pool,
        Some(ctx_mal),
        None,
    )
    .await
    .ok_or("expected Some")??;

    // Cover MonitorFeed INSERT refusal on KeepManagedDeviceCheckInMonitorsOnAndroid and RestoreContainerAppRequestMonitorTotals,
    // plus invalid ARM resource ID shapes in restore_container_app_request_totals!
    for bad_arm in [
        "/not-subscriptions/s1/providers/Microsoft.App/containerApps/a",
        "/subscriptions/s1/resourceGroups/rg/no-providers",
        "/subscriptions/s1/providers/Microsoft.App/odd",
        "/subscriptions/s1/providers/Microsoft.Web/sites/a",
    ] {
        let mut s = json!({"_type":"MonitorSteps","value":{"monitorStepsInstanceArray":[{"_type":"MonitorStep","value":{"metricMonitor":{"metricViewConfig":{"queryConfigs":[{"metricQueryData":{"filterData":{"metricName":"azure_requests_total","aggegationType":"Avg","attributes":{"azuremonitor.resource_id":bad_arm}}}}]}}}}]}});
        assert!(restore_container_app_request_totals(&mut s).is_empty());
    }
    refuse(&pool, "MonitorFeed", "INSERT").await?;
    run_17x_data_migration(
        "KeepManagedDeviceCheckInMonitorsOnAndroid",
        &pool,
        None,
        None,
    )
    .await
    .ok_or("expected Some")??;
    run_17x_data_migration("RestoreContainerAppRequestMonitorTotals", &pool, None, None)
        .await
        .ok_or("expected Some")??;
    allow(&pool, "MonitorFeed", "INSERT").await?;

    Ok(())
}
