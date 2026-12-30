use super::probe_status::*;
use super::template_change_auth::{
    ACTOR_BLOCKED_MESSAGE, ACTOR_CANNOT_EDIT_MONITORS_MESSAGE, ACTOR_GONE_MESSAGE,
    ACTOR_NOT_MEMBER_MESSAGE, PROJECT_UNREACHABLE_MESSAGE,
};
use super::template_sync::*;
use super::*;
use crate::executors::support::AutoImportRuleMonitors;
use crate::receiving_coverage::{
    gaps_from_periods, get_receiving_window_start, with_loss_gaps, ComesBack, IngestLossPeriod,
    ReceivingCoverage, ReceivingPeriod,
};
use crate::user_notifications::UserNotificationService;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::CacheBackend;
use ou_db_pg::{DbError, HookContext, ModelHooks, OnUpdate, PgHookRegistry, PlanType};
use ou_model_hooks::monitor_template_change::{running_criteria_change, ResolvedRecords};
use serde_json::json;

use ou_cache::LocalCacheBackend;

/// Since when a source is silent for `minutes`, by a record with these stretches of receiving
/// and of lost telemetry.
fn silence_cutoff(
    received: &[(DateTime<Utc>, DateTime<Utc>)],
    lost: &[(DateTime<Utc>, DateTime<Utc>)],
    minutes: i64,
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    let period =
        |&(started_at, last_receiving_at): &(DateTime<Utc>, DateTime<Utc>)| ReceivingPeriod {
            started_at,
            last_receiving_at,
        };
    let loss = |&(started_at, last_lost_at): &(DateTime<Utc>, DateTime<Utc>)| IngestLossPeriod {
        started_at,
        last_lost_at,
    };
    let received: Vec<ReceivingPeriod> = received.iter().map(period).collect();
    let lost: Vec<IngestLossPeriod> = lost.iter().map(loss).collect();
    let gaps = with_loss_gaps(
        &gaps_from_periods(&received, None, now - ChronoDuration::days(1), now),
        &lost,
    );
    get_receiving_window_start(&gaps, now, minutes * 60_000, None)
}

#[tokio::test]
async fn probe_downtime_grace_suppresses_disconnects_after_missed_tick_and_respects_cooldown() {
    let cache = LocalCacheBackend::new(64);
    // First tick after restart/downtime finds no ticked-recently key -> starts grace and returns false.
    assert!(!can_mark_probes_disconnected_in_cache(&cache, 180).await);
    // Immediate next tick while grace key is still alive -> stays false.
    assert!(!can_mark_probes_disconnected_in_cache(&cache, 180).await);
    // Once grace expires (remove grace key, keep ticked-recently) -> disconnects allowed.
    let _ = cache
        .delete(&format!("{PROBE_GRACE_NAMESPACE}-disconnect-grace"))
        .await;
    assert!(can_mark_probes_disconnected_in_cache(&cache, 180).await);
    // If another tick gap happens inside cooldown -> cooldown blocks restarting grace so
    // disconnects still proceed instead of suppressing detection forever.
    let _ = cache
        .delete(&format!("{PROBE_GRACE_NAMESPACE}-ticked-recently"))
        .await;
    assert!(can_mark_probes_disconnected_in_cache(&cache, 180).await);
}

#[test]
fn receiving_silence_cutoff_walks_past_outage_and_reconnect_grace() {
    let base = DateTime::parse_from_rfc3339("2026-04-15T12:00:00Z")
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    // No ledger rows -> plain 3 minutes ago.
    assert_eq!(
        silence_cutoff(&[], &[], 3, base),
        base - ChronoDuration::minutes(3)
    );
    // Outage from 11:45 to 11:57 (12 min down), resumed at 11:57 -> 2 min reconnect grace
    // (11:57..11:59), only 1 min of receiving time since (11:59..12:00), so cutoff must walk
    // back across the outage to 11:43!
    let periods = vec![
        (
            base - ChronoDuration::minutes(60),
            base - ChronoDuration::minutes(15),
        ),
        (base - ChronoDuration::minutes(3), base),
    ];
    let cutoff = silence_cutoff(&periods, &[], 3, base);
    assert_eq!(cutoff, base - ChronoDuration::minutes(17));
}

#[test]
fn worker_template_step_sync_preserves_targets_and_do_not_sync_fields() {
    // 1. Network Device monitor keeps its own networkDeviceId.
    let tpl_nd = json!({
        "monitorStepsInstanceArray": [{
            "id": "step-1",
            "networkDeviceMonitor": { "networkDeviceId": "tpl-dev", "snmpVersion": "v3" }
        }]
    });
    let cur_nd = json!({
        "monitorStepsInstanceArray": [{
            "id": "step-1",
            "networkDeviceMonitor": { "networkDeviceId": "real-router-9", "snmpVersion": "v2c" }
        }]
    });
    let synced_nd = worker_build_synced_steps(
        "Network Device",
        &tpl_nd,
        Some(&cur_nd),
        None,
        Targets::OfTheTemplate,
    )
    .unwrap_or_default();
    assert_eq!(
        synced_nd["monitorStepsInstanceArray"][0]["networkDeviceMonitor"]["networkDeviceId"],
        "real-router-9"
    );
    assert_eq!(
        synced_nd["monitorStepsInstanceArray"][0]["networkDeviceMonitor"]["snmpVersion"],
        "v3"
    );

    // 2. Device-provisioned Website monitor keeps device host while taking template path/port.
    let tpl_web = json!({
        "monitorStepsInstanceArray": [{
            "id": "step-1",
            "monitorDestination": { "_type": "URL", "value": "https://device:8443/health?token={{monitorSecrets.ApiKey}}" }
        }]
    });
    let cur_web = json!({
        "monitorStepsInstanceArray": [{
            "id": "step-1",
            "monitorDestination": { "_type": "URL", "value": "http://10.0.5.9/old" }
        }]
    });
    let synced_web = worker_build_synced_steps(
        "Website",
        &tpl_web,
        Some(&cur_web),
        Some("dev-123"),
        Targets::OfTheTemplate,
    )
    .unwrap_or_default();
    assert_eq!(
        synced_web["monitorStepsInstanceArray"][0]["monitorDestination"]["value"],
        "https://10.0.5.9:8443/health?token={{monitorSecrets.ApiKey}}"
    );

    // 3. Clearing criteria keeps destination intact and removes all criteria instances.
    let with_criteria = json!({
        "monitorStepsInstanceArray": [{
            "id": "s1",
            "monitorDestination": "10.1.2.3",
            "monitorCriteria": {
                "monitorCriteriaInstanceArray": [{
                    "id": "crit-1",
                    "incidents": [{ "id": "inc-tpl-1", "autoResolveIncident": true }]
                }]
            }
        }]
    });
    let cleared = worker_clear_monitor_criteria(&with_criteria);
    assert_eq!(
        cleared["monitorStepsInstanceArray"][0]["monitorDestination"],
        "10.1.2.3"
    );
    assert_eq!(
        cleared["monitorStepsInstanceArray"][0]["monitorCriteria"]["monitorCriteriaInstanceArray"],
        json!([])
    );
}

#[test]
fn template_sync_helpers_cover_url_rewrite_do_not_sync_paths_and_edge_cases() {
    // Container unwrapping (value, data, raw).
    let v_wrap = json!({ "value": { "a": 1 } });
    let d_wrap = json!({ "data": { "a": 2 } });
    let raw = json!({ "a": 3 });
    assert_eq!(
        worker_unwrap_container(&v_wrap).and_then(|m| m.get("a")),
        Some(&json!(1))
    );
    assert_eq!(
        worker_unwrap_container(&d_wrap).and_then(|m| m.get("a")),
        Some(&json!(2))
    );
    assert_eq!(
        worker_unwrap_container(&raw).and_then(|m| m.get("a")),
        Some(&json!(3))
    );

    // URL host replacement (auth, IPv6, port, query, errors).
    assert_eq!(
        worker_replace_url_host("https://user:pw@tpl.example:8443/p?x=1#f", "10.0.0.1").as_deref(),
        Ok("https://user:pw@10.0.0.1:8443/p?x=1#f")
    );
    assert_eq!(
        worker_replace_url_host("http://old.example/path", "::1").as_deref(),
        Ok("http://[::1]/path")
    );
    assert!(worker_replace_url_host("not-a-url", "10.0.0.1").is_err());
    assert!(worker_replace_url_host("https:///no-host", "10.0.0.1").is_err());

    // doNotSyncFields preserves current monitor's headers/body/criteria and errors on step count mismatch.
    let tpl_api = json!({
        "monitorStepsInstanceArray": [{
            "id": "step-1",
            "monitorDestination": "https://template.example/v2",
            "requestHeaders": { "X-Tpl": "1" },
            "requestBody": "{\"tpl\":true}",
            "doNotSyncFields": ["requestHeaders", "requestBody"]
        }]
    });
    let cur_api = json!({
        "monitorStepsInstanceArray": [{
            "id": "step-1",
            "monitorDestination": "https://real.example/v1",
            "requestHeaders": { "X-Custom": "keep" },
            "requestBody": "{\"keep\":true}"
        }]
    });
    let synced_api = worker_build_synced_steps(
        "API",
        &tpl_api,
        Some(&cur_api),
        None,
        Targets::OfTheTemplate,
    )
    .unwrap_or_default();
    assert_eq!(
        synced_api["monitorStepsInstanceArray"][0]["requestHeaders"]["X-Custom"],
        "keep"
    );
    assert_eq!(
        synced_api["monitorStepsInstanceArray"][0]["requestBody"],
        "{\"keep\":true}"
    );
    // A monitor that keeps its port keeps whether a directory is asked there (#14359).
    for (of_template, of_monitor) in [(Some(true), None), (None, Some(true))] {
        let steps = |port: u16, asks: Option<bool>| {
            let mut step = json!({ "id": "step-1", "monitorDestinationPort": port });
            if let Some(asks) = asks {
                step["requireLdapAnswer"] = json!(asks);
            }
            step
        };
        let mut template = steps(389, of_template);
        template["doNotSyncFields"] = json!(["monitorDestinationPort"]);
        let own = steps(8443, of_monitor);
        let synced = worker_build_synced_steps(
            "Port",
            &json!({ "monitorStepsInstanceArray": [template] }),
            Some(&json!({ "monitorStepsInstanceArray": [own.clone()] })),
            None,
            Targets::OfTheTemplate,
        );
        assert_eq!(synced, Ok(json!({ "monitorStepsInstanceArray": [own] })));
    }
    // Step count mismatch with doNotSyncFields fails!
    let two_steps = json!({
        "monitorStepsInstanceArray": [
            { "id": "s1" },
            { "id": "s2" }
        ]
    });
    assert!(worker_build_synced_steps(
        "API",
        &tpl_api,
        Some(&two_steps),
        None,
        Targets::OfTheTemplate
    )
    .is_err());

    // Network device multi-step / missing device / auto_dev_id provenance.
    let tpl_nd = json!({
        "monitorStepsInstanceArray": [{
            "id": "s1",
            "networkDeviceMonitor": { "networkDeviceId": "tpl-dev", "snmpVersion": "v3" }
        }]
    });
    let synced_auto = worker_build_synced_steps(
        "Network Device",
        &tpl_nd,
        None,
        Some("auto-dev-7"),
        Targets::OfTheTemplate,
    )
    .unwrap_or_default();
    assert_eq!(
        synced_auto["monitorStepsInstanceArray"][0]["networkDeviceMonitor"]["networkDeviceId"],
        "auto-dev-7"
    );
    // Multi-device monitor fails cleanly.
    let multi_nd = json!({
        "monitorStepsInstanceArray": [
            { "id": "s1", "networkDeviceMonitor": { "networkDeviceId": "dev-a" } },
            { "id": "s2", "networkDeviceMonitor": { "networkDeviceId": "dev-b" } }
        ]
    });
    assert!(worker_build_synced_steps(
        "Network Device",
        &tpl_nd,
        Some(&multi_nd),
        None,
        Targets::OfTheTemplate
    )
    .is_err());
    // Missing network device fails cleanly.
    assert!(worker_build_synced_steps(
        "Network Device",
        &tpl_nd,
        None,
        None,
        Targets::OfTheTemplate
    )
    .is_err());

    // Ping / Port destination preservation.
    let tpl_ping = json!({
        "monitorStepsInstanceArray": [{
            "id": "s1",
            "monitorDestination": "1.1.1.1",
            "monitorDestinationPort": 443
        }]
    });
    let cur_ping = json!({
        "monitorStepsInstanceArray": [{
            "id": "s1",
            "monitorDestination": "10.20.30.40",
            "monitorDestinationPort": 8443
        }]
    });
    let synced_ping = worker_build_synced_steps(
        "Port",
        &tpl_ping,
        Some(&cur_ping),
        Some("dev-1"),
        Targets::OfTheTemplate,
    )
    .unwrap_or_default();
    assert_eq!(
        synced_ping["monitorStepsInstanceArray"][0]["monitorDestination"],
        "10.20.30.40"
    );
    assert_eq!(
        synced_ping["monitorStepsInstanceArray"][0]["monitorDestinationPort"],
        443
    );

    // Receiving silence cutoff with loss periods + open gap + max extension cap.
    let base = DateTime::parse_from_rfc3339("2026-04-15T12:00:00Z")
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    let loss = vec![(base - ChronoDuration::minutes(2), base)];
    let cutoff_loss = silence_cutoff(&[], &loss, 3, base);
    assert_eq!(cutoff_loss, base - ChronoDuration::minutes(5));
    let open_gap = vec![(
        base - ChronoDuration::minutes(30),
        base - ChronoDuration::minutes(10),
    )];
    let cutoff_open = silence_cutoff(&open_gap, &[], 3, base);
    assert!(cutoff_open < base - ChronoDuration::minutes(10));
}

/// Stands in for the lifecycle hooks of monitors, which another crate registers: the criteria that
/// each write of a change takes away had opened an incident and an alert.
struct ResolvesOneOfEach;

#[async_trait]
impl ModelHooks for ResolvesOneOfEach {
    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(change) = running_criteria_change() {
            change.count(ResolvedRecords {
                incidents: 1,
                alerts: 1,
            });
        }
        Ok(())
    }
}

#[tokio::test]
async fn live_pg_template_changes_link_unlink_stop_sweep_and_probe_status_flips(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let mut hooks = PgHookRegistry::new();
    hooks.register("Monitor", Arc::new(ResolvesOneOfEach))?;
    let pg_service = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig {
            hooks,
            ..ou_db_pg::PgServiceConfig::default()
        },
    ));
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(128));
    let deps = ExecutorDeps::new(pool.clone(), pg_service, cache);
    let queue = PgJobQueue::new(pool.clone());
    queue.ensure_schema().await?;

    let project_id = Uuid::new_v4();
    crate::test_helpers::seed_row(
        &pool,
        &project_id.to_string(),
        "Project",
        json!({ "_id": project_id, "name": "MonProj", "slug": "monproj" }),
    )
    .await?;

    let label_id = Uuid::new_v4();
    crate::test_helpers::seed_row(
        &pool,
        &project_id.to_string(),
        "Label",
        json!({ "_id": label_id, "projectId": project_id, "name": "Prod", "slug": "prod", "color": "#ff0000" }),
    )
    .await?;

    let mon_status_id = Uuid::new_v4();
    crate::test_helpers::seed_row(
        &pool,
        &project_id.to_string(),
        "MonitorStatus",
        json!({ "_id": mon_status_id, "projectId": project_id, "name": "Operational", "slug": "operational", "color": "#22c55e", "priority": 1 }),
    )
    .await?;
    // Seed a Website MonitorTemplate + label + two monitors (Website + mismatched Ping).
    let tpl_id = Uuid::new_v4();
    let tpl_steps = json!({
        "monitorStepsInstanceArray": [{
            "id": "s1",
            "monitorDestination": { "_type": "URL", "value": "https://tpl.example/health" },
            "monitorCriteria": { "monitorCriteriaInstanceArray": [] }
        }]
    });
    crate::test_helpers::seed_row(
        &pool,
        &project_id.to_string(),
        "MonitorTemplate",
        json!({
            "_id": tpl_id,
            "projectId": project_id,
            "templateName": "Web Health",
            "slug": "web-health",
            "monitorType": "Website",
            "monitorSteps": tpl_steps,
            "monitoringInterval": "*/5 * * * *",
            "minimumProbeAgreement": 2,
            "customFields": { "tier": "gold" },
        }),
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorTemplateLabel" ("monitorTemplateId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(tpl_id)
    .bind(label_id)
    .execute(&pool)
    .await?;

    let web_mon_id = Uuid::new_v4();
    let ping_mon_id = Uuid::new_v4();
    let old_steps = json!({
        "monitorStepsInstanceArray": [{
            "id": "s1",
            "monitorDestination": { "_type": "URL", "value": "https://prod.example/old" },
            "monitorCriteria": {
                "monitorCriteriaInstanceArray": [{
                    "id": "crit-old",
                    "incidents": [{ "id": "inc-tpl-old", "autoResolveIncident": true }],
                    "alerts": [{ "id": "alert-tpl-old", "autoResolveAlert": true }]
                }]
            }
        }]
    });
    crate::test_helpers::seed_row(
        &pool,
        &project_id.to_string(),
        "Monitor",
        json!({
            "_id": web_mon_id,
            "projectId": project_id,
            "name": "Prod Web",
            "slug": "prod-web",
            "monitorType": "Website",
            "currentMonitorStatusId": mon_status_id,
            "monitorSteps": old_steps,
        }),
    )
    .await?;
    crate::test_helpers::seed_row(
        &pool,
        &project_id.to_string(),
        "Monitor",
        json!({
            "_id": ping_mon_id,
            "projectId": project_id,
            "name": "Prod Ping",
            "slug": "prod-ping",
            "monitorType": "Ping",
            "currentMonitorStatusId": mon_status_id,
        }),
    )
    .await?;

    let owner_user_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "User" (version, email, name, slug, "isMasterAdmin")
           VALUES (1, $1, 'Template Owner', $2, true) RETURNING _id"#,
    )
    .bind(format!(
        "tpl-owner-{}@example.test",
        Uuid::new_v4().simple()
    ))
    .bind(format!("tpl-owner-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;

    // 1. Link change with applyTemplateSettings=true + invalid monitorId + missing monitorId + type-mismatch monitor!
    let link_change_id = Uuid::new_v4();
    let missing_mon_id = Uuid::new_v4();
    crate::test_helpers::seed_row(
        &pool,
        &project_id.to_string(),
        "MonitorTemplateChange",
        json!({
            "_id": link_change_id,
            "projectId": project_id,
            "monitorTemplateId": tpl_id,
            "monitorTemplateName": "Web Health",
            "createdByUserId": owner_user_id,
            "status": "Queued",
            "settings": { "kind": "link", "applyTemplateSettings": true },
            "monitorIds": [web_mon_id.to_string(), ping_mon_id.to_string(), missing_mon_id.to_string(), "bad-uuid"],
            "progress": {},
            "results": [],
            "resumeCount": 0,
        }),
    )
    .await?;

    let ctx = WorkerJobContext::new(
        RUN_TEMPLATE_CHANGES_JOB_NAME,
        QueueName::Worker,
        json!({ "data": { "projectId": project_id.to_string(), "monitorTemplateChangeId": link_change_id.to_string() } }),
        JobDeadline::none(),
    );
    let processed = run_template_changes(&deps, &ctx).await?;
    assert_eq!(processed, 1);

    let (status, progress): (String, Value) = sqlx::query_as(
        r#"SELECT "status", "progress" FROM "MonitorTemplateChange" WHERE "_id" = $1"#,
    )
    .bind(link_change_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "Completed");
    assert_eq!(progress["changed"], 1);
    assert_eq!(progress["skipped"], 3);
    assert_eq!(progress["failed"], 0);
    assert_eq!(progress["resolvedIncidents"], 1);
    assert_eq!(progress["resolvedAlerts"], 1);

    // 2. Unlink change with clearTemplateSettings=true and deleteTemplateWhenDone=true!
    let unlink_change_id = Uuid::new_v4();
    crate::test_helpers::seed_row(
        &pool,
        &project_id.to_string(),
        "MonitorTemplateChange",
        json!({
            "_id": unlink_change_id,
            "projectId": project_id,
            "monitorTemplateId": tpl_id,
            "monitorTemplateName": "Web Health",
            "createdByUserId": owner_user_id,
            "status": "Queued",
            "settings": { "kind": "unlink", "clearTemplateSettings": true, "deleteTemplateWhenDone": true },
            "monitorIds": [web_mon_id.to_string(), ping_mon_id.to_string()],
            "progress": {},
            "results": [],
            "resumeCount": 0,
        }),
    )
    .await?;
    assert!(execute_single_template_change(&deps, unlink_change_id, &JobDeadline::none()).await?);
    let tpl_row: Option<Option<DateTime<Utc>>> =
        sqlx::query_scalar(r#"SELECT "deletedAt" FROM "MonitorTemplate" WHERE "_id" = $1"#)
            .bind(tpl_id)
            .fetch_optional(&pool)
            .await?;
    assert!(
        tpl_row.is_none() || tpl_row.flatten().is_some(),
        "MonitorTemplate must be deleted after deleteTemplateWhenDone"
    );

    // 3. Link change targeting now-deleted template -> Failed!
    let missing_tpl_change = Uuid::new_v4();
    crate::test_helpers::seed_row(
        &pool,
        &project_id.to_string(),
        "MonitorTemplateChange",
        json!({
            "_id": missing_tpl_change,
            "projectId": project_id,
            "monitorTemplateId": tpl_id,
            "createdByUserId": owner_user_id,
            "status": "Queued",
            "settings": { "kind": "link" },
            "monitorIds": [web_mon_id.to_string()],
            "progress": {},
            "results": [],
            "resumeCount": 0,
        }),
    )
    .await?;
    assert!(execute_single_template_change(&deps, missing_tpl_change, &JobDeadline::none()).await?);
    let failed_st: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "MonitorTemplateChange" WHERE "_id" = $1"#)
            .bind(missing_tpl_change)
            .fetch_one(&pool)
            .await?;
    assert_eq!(failed_st, "Failed");

    // 4. Stop-requested change -> Stopped!
    let stopped_change = Uuid::new_v4();
    crate::test_helpers::seed_row(
        &pool,
        &project_id.to_string(),
        "MonitorTemplateChange",
        json!({
            "_id": stopped_change,
            "projectId": project_id,
            "createdByUserId": owner_user_id,
            "status": "Queued",
            "stopRequestedAt": Utc::now().to_rfc3339(),
            "settings": { "kind": "unlink" },
            "monitorIds": [web_mon_id.to_string()],
            "progress": {},
            "results": [],
            "resumeCount": 0,
        }),
    )
    .await?;
    assert!(execute_single_template_change(&deps, stopped_change, &JobDeadline::none()).await?);
    let stopped_st: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "MonitorTemplateChange" WHERE "_id" = $1"#)
            .bind(stopped_change)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stopped_st, "Stopped");

    // 5. Sweep stale template changes: stale Running (< max resumes -> bumped & enqueued),
    // stale Running (>= max resumes -> Failed), and stale Queued (> 6h -> Failed)!
    let stale_running_ok = Uuid::new_v4();
    let stale_running_max = Uuid::new_v4();
    let stale_queued_old = Uuid::new_v4();
    for (cid, st, resumes, created_ago_hrs, updated_ago_mins) in [
        (stale_running_ok, "Running", 1_i32, 1_i64, 10_i64),
        (
            stale_running_max,
            "Running",
            MAX_TEMPLATE_CHANGE_RESUMES,
            1_i64,
            10_i64,
        ),
        (stale_queued_old, "Queued", 0_i32, 8_i64, 10_i64),
    ] {
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "MonitorTemplateChange",
            json!({
                "_id": cid,
                "projectId": project_id,
                "status": st,
                "settings": { "kind": "link" },
                "progress": {},
                "results": [],
                "resumeCount": resumes,
                "monitorIds": [web_mon_id.to_string()],
            }),
        )
        .await?;
        sqlx::query(
            r#"UPDATE "MonitorTemplateChange"
               SET "createdAt" = NOW() - make_interval(hours => $2::int),
                   "updatedAt" = NOW() - make_interval(mins => $3::int)
               WHERE "_id" = $1"#,
        )
        .bind(cid)
        .bind(created_ago_hrs as i32)
        .bind(updated_ago_mins as i32)
        .execute(&pool)
        .await?;
    }
    let swept = sweep_template_changes(&deps, &JobDeadline::none()).await?;
    assert_eq!(swept, 1);

    // 6. Probe:UpdateConnectionStatus flips connected <-> disconnected, notifies owner, and enqueues CheckProbeStatus!
    let owner_id = Uuid::new_v4();
    crate::test_helpers::seed_row(
        &pool,
        &project_id.to_string(),
        "User",
        json!({ "_id": owner_id, "email": "probe-owner@example.com", "name": "Owner", "slug": "probe-owner" }),
    )
    .await?;
    let stale_probe = Uuid::new_v4();
    let fresh_probe = Uuid::new_v4();
    crate::test_helpers::seed_row(
        &pool,
        &project_id.to_string(),
        "Probe",
        json!({
            "_id": stale_probe,
            "projectId": project_id,
            "key": "k-stale",
            "name": "Edge-1",
            "slug": "edge-1",
            "probeVersion": "18.8.0",
            "connectionStatus": "connected",
            "lastAlive": (Utc::now() - ChronoDuration::minutes(15)).to_rfc3339(),
        }),
    )
    .await?;
    crate::test_helpers::seed_row(
        &pool,
        &project_id.to_string(),
        "Probe",
        json!({
            "_id": fresh_probe,
            "projectId": project_id,
            "key": "k-fresh",
            "name": "Edge-2",
            "slug": "edge-2",
            "probeVersion": "18.8.0",
            "connectionStatus": "disconnected",
            "lastAlive": Utc::now().to_rfc3339(),
        }),
    )
    .await?;
    crate::test_helpers::seed_row(
        &pool,
        &project_id.to_string(),
        "ProbeOwnerUser",
        json!({ "_id": Uuid::new_v4(), "projectId": project_id, "probeId": stale_probe, "userId": owner_id }),
    )
    .await?;
    crate::test_helpers::has_been_up(&deps).await?;
    let flipped = update_probe_connection_status(&deps, &JobDeadline::none()).await?;
    assert_eq!(flipped, 2);

    // 7. MonitorsExecutor dispatch errors for ou_monitor-owned and unknown jobs.
    let exec = MonitorsExecutor::new(deps.clone());
    if let Some(spec) = crate::catalog::find_job_spec("Probe:UpdateBehind", false) {
        let err_ctx = WorkerJobContext::new(spec.name, spec.queue, json!({}), JobDeadline::none());
        assert!(exec.execute(spec, &err_ctx).await.is_err());
    }
    Ok(())
}

/// A probe that was started while OneUptime was away registers once its pause is over: within two
/// minutes from 19.0 on, and within six in the releases before (#18698). One that was silent before
/// is not waited for.
#[tokio::test]
async fn live_pg_a_probe_started_in_an_outage_has_the_time_to_register(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let project = project_id.to_string();
    crate::test_helpers::seed_row(
        &pool,
        &project,
        "Project",
        json!({ "_id": project_id, "name": "Acme" }),
    )
    .await?;
    let probes = [
        ("new", Some("19.0.0")),
        ("old", Some("18.7.6")),
        ("says no release", None),
        ("silent before", Some("18.7.6")),
    ];
    for (name, release) in probes {
        let row = json!({
            "_id": Uuid::new_v4(), "projectId": project_id, "key": name, "name": name,
            "slug": name, "probeVersion": "1.0.0", "reportedVersion": release,
        });
        crate::test_helpers::seed_row(&pool, &project, "Probe", row).await?;
    }
    let deps = crate::test_helpers::test_deps(pool.clone());
    crate::test_helpers::has_been_up(&deps).await?;

    // How long OneUptime is back after twenty minutes away, and who is called disconnected.
    for (back_for, disconnected) in [
        (100, vec!["silent before"]),
        (320, vec!["new", "silent before"]),
        (380, vec!["new", "old", "says no release", "silent before"]),
    ] {
        let now = Utc::now();
        let ago = |seconds: i64| now - ChronoDuration::seconds(seconds);
        let left_at = back_for + 20 * 60;
        sqlx::query(
            r#"WITH "gone" AS (DELETE FROM "InstanceReceivingPeriod")
               INSERT INTO "InstanceReceivingPeriod" ("startedAt", "lastReceivingAt", "version")
               VALUES ($1, $2, 1), ($3, $4, 1)"#,
        )
        .bind(ago(left_at + 3_600))
        .bind(ago(left_at))
        .bind(ago(back_for))
        .bind(now)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"UPDATE "Probe" SET "connectionStatus" = 'connected',
                      "lastAlive" = CASE "name" WHEN 'silent before' THEN $1::timestamptz
                                                 ELSE $2::timestamptz END"#,
        )
        .bind(ago(left_at + 600))
        .bind(ago(left_at + 30))
        .execute(&pool)
        .await?;
        update_probe_connection_status(&deps, &JobDeadline::none()).await?;
        let found: Vec<String> = sqlx::query_scalar(
            r#"SELECT "name" FROM "Probe" WHERE "connectionStatus" = 'disconnected' ORDER BY "name""#,
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(found, disconnected, "{back_for} seconds after");
    }
    Ok(())
}

/// Somebody on a team of `project` that may change what is in it, and a template there.
async fn an_editor(pool: &PgPool, project: Uuid) -> Result<(Uuid, Uuid), sqlx::Error> {
    let (user, team, template) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    for (table, row) in [
        ("Project", json!({ "_id": project, "name": "Acme" })),
        (
            "MonitorTemplate",
            json!({ "_id": template, "templateName": "Web", "monitorType": "Website" }),
        ),
        (
            "User",
            json!({ "_id": user, "email": "editor@example.test", "slug": "editor" }),
        ),
        ("Team", json!({ "_id": team, "name": "Editors" })),
        (
            "TeamMember",
            json!({ "userId": user, "teamId": team, "hasAcceptedInvitation": true }),
        ),
        (
            "TeamPermission",
            json!({ "teamId": team, "permission": "ProjectMember" }),
        ),
    ] {
        crate::test_helpers::seed_row(pool, &project.to_string(), table, row).await?;
    }
    Ok((user, template))
}

fn deps_without_hooks(pool: &PgPool) -> ExecutorDeps {
    let service = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig::default(),
    ));
    ExecutorDeps::new(pool.clone(), service, Arc::new(LocalCacheBackend::new(32)))
}

/// A change goes on for as long as whoever asked for it may make it: in OneUptime and on a team of
/// the project, neither of the two blocked, and allowed to edit monitors there. An admin of the
/// server needs no team, and no project that is open to its members.
#[tokio::test]
async fn a_change_goes_on_while_whoever_asked_for_it_may_make_it(
) -> Result<(), Box<dyn std::error::Error>> {
    const AS_IT_WAS: &str = r#"
        UPDATE "User" SET "isBlocked" = false, "isMasterAdmin" = false, "deletedAt" = NULL;
        UPDATE "Project" SET "isBlocked" = false, "deletedAt" = NULL;
        UPDATE "TeamMember" SET "hasAcceptedInvitation" = true, "deletedAt" = NULL;
        UPDATE "TeamPermission" SET "permission" = 'ProjectMember';"#;
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Uuid::new_v4();
    let (user, _) = an_editor(&pool, project).await?;
    let deps = deps_without_hooks(&pool);
    for (now, refused) in [
        (r#"SELECT 1"#, None),
        (
            r#"UPDATE "User" SET "deletedAt" = now()"#,
            Some(ACTOR_GONE_MESSAGE),
        ),
        (
            r#"UPDATE "User" SET "isBlocked" = true"#,
            Some(ACTOR_BLOCKED_MESSAGE),
        ),
        (
            r#"UPDATE "TeamMember" SET "deletedAt" = now()"#,
            Some(ACTOR_NOT_MEMBER_MESSAGE),
        ),
        (
            r#"UPDATE "TeamMember" SET "hasAcceptedInvitation" = false"#,
            Some(ACTOR_NOT_MEMBER_MESSAGE),
        ),
        (
            r#"UPDATE "TeamPermission" SET "permission" = 'Viewer'"#,
            Some(ACTOR_CANNOT_EDIT_MONITORS_MESSAGE),
        ),
        (
            r#"UPDATE "Project" SET "isBlocked" = true"#,
            Some(PROJECT_UNREACHABLE_MESSAGE),
        ),
        (
            r#"UPDATE "Project" SET "deletedAt" = now()"#,
            Some(PROJECT_UNREACHABLE_MESSAGE),
        ),
        (
            r#"UPDATE "User" SET "isMasterAdmin" = true;
               UPDATE "TeamMember" SET "deletedAt" = now();
               UPDATE "Project" SET "isBlocked" = true"#,
            None,
        ),
        (
            r#"UPDATE "User" SET "isMasterAdmin" = true, "isBlocked" = true"#,
            Some(ACTOR_BLOCKED_MESSAGE),
        ),
    ] {
        sqlx::raw_sql(AS_IT_WAS).execute(&pool).await?;
        sqlx::raw_sql(now).execute(&pool).await?;
        let told = match TemplateChangeActor::load(&deps, project, Some(user), None).await {
            Ok(_) => None,
            Err(CannotAct::Refused(told)) => Some(told),
            Err(CannotAct::NotRead(error)) => return Err(error.into()),
        };
        assert_eq!(told, refused, "{now}");
    }
    Ok(())
}

/// A person's roll-out reads its template while a failed payment of the project is tried again,
/// and no more once the plan's subscription or the metered one has ended (#17243). Its plan is
/// the one the server's settings define for what it pays, the free one like any other.
#[tokio::test]
async fn live_pg_a_persons_roll_out_goes_by_the_projects_subscriptions(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pid = Uuid::new_v4();
    let (user, template) = an_editor(&pool, pid).await?;
    let plans = ou_config::EnvSource::from_pairs([
        ("SUBSCRIPTION_PLAN_FREE", "Free,free_m,free_y,0,0,1,0"),
        ("SUBSCRIPTION_PLAN_SCALE", "Scale,scale_m,scale_y,99,84,3,0"),
    ]);
    let deps = deps_without_hooks(&pool)
        .with_env(plans)
        .with_billing_enabled(true);

    for (pays, plan) in [
        ("free_m", Some(PlanType::Free)),
        ("scale_y", Some(PlanType::Scale)),
        ("no_more", None),
    ] {
        sqlx::query(r#"UPDATE "Project" SET "paymentProviderPlanId" = $1"#)
            .bind(pays)
            .execute(&pool)
            .await?;
        let actor = TemplateChangeActor::load(&deps, pid, Some(user), None).await?;
        assert_eq!(actor.props().current_plan, plan, "{pays}");
    }

    for (column, status, goes_on) in [
        ("paymentProviderSubscriptionStatus", "past_due", true),
        ("paymentProviderSubscriptionStatus", "unpaid", false),
        ("paymentProviderSubscriptionStatus", "active", true),
        ("paymentProviderMeteredSubscriptionStatus", "past_due", true),
        (
            "paymentProviderMeteredSubscriptionStatus",
            "canceled",
            false,
        ),
        ("paymentProviderMeteredSubscriptionStatus", "expired", false),
    ] {
        let set = format!(r#"UPDATE "Project" SET "{column}" = $2 WHERE "_id" = $1"#);
        sqlx::query(sqlx::AssertSqlSafe(set))
            .bind(pid)
            .bind(status)
            .execute(&pool)
            .await?;
        let actor = TemplateChangeActor::load(&deps, pid, Some(user), None).await?;
        let reads = actor_can_read_template(&deps, &actor, template).await?;
        assert_eq!(reads, goes_on, "{column} {status}");
    }
    Ok(())
}

/// Retry takes up the monitors that failed, so what would be refused again is left out. The
/// database's own words are for the log.
#[test]
fn a_refused_monitor_is_left_out_and_no_words_of_the_database_are_given() {
    let taken = DbError::ValueTaken {
        message: "Its device has one already.".to_string(),
        key_columns: Vec::new(),
        constraint: None,
        field: None,
        taken_by: None,
    };
    let try_again = "The monitor could not be changed. Try again, or ask a Project Admin to check the server's logs.";
    for (error, outcome, reason) in [
        (taken, "skipped", "Its device has one already."),
        (DbError::BadData("Not so.".into()), "skipped", "Not so."),
        (
            DbError::NotAuthorized("Not you.".into()),
            "skipped",
            "Not you.",
        ),
        (DbError::Failed("Not now.".into()), "failed", "Not now."),
        (
            DbError::Database("deadlock detected".into()),
            "failed",
            try_again,
        ),
        (
            DbError::QueryTimeout("timed out".into()),
            "failed",
            try_again,
        ),
    ] {
        assert_eq!(left_out_or_failed(&error), (outcome, reason.to_string()));
    }
}

#[test]
fn template_sync_remaining_paths_and_errors() {
    // worker_preserve_path nested creation & removal when missing from source.
    let mut target = json!({ "a": 1, "dropMe": 2 });
    let source = json!({ "nested": { "k": "v" } });
    if let (Some(t), Some(s)) = (target.as_object_mut(), source.as_object()) {
        worker_preserve_path(t, s, &["dropMe"]);
        worker_preserve_path(t, s, &["nested", "k"]);
        worker_preserve_path(t, s, &["missing", "deep"]);
        assert!(t.get("dropMe").is_none());
        assert_eq!(t["nested"]["k"], "v");
        assert!(t.get("missing").is_none());
    }

    // worker_replace_url_host edge errors & IPv6 brackets.
    assert!(worker_replace_url_host("ftp://host/x", "10.0.0.1").is_err());
    assert!(worker_replace_url_host("https://{{host}}/x", "10.0.0.1").is_err());
    assert!(worker_replace_url_host("https://[]/x", "10.0.0.1").is_err());
    assert!(worker_replace_url_host("https://a.example/x", "  ").is_err());
    assert_eq!(
        worker_replace_url_host("https://[::1]:8443/x", "[2001:db8::1]").as_deref(),
        Ok("https://[2001:db8::1]:8443/x")
    );
    assert_eq!(
        worker_read_url_from_step(&json!({ "monitorDestination": "no-scheme" })),
        None
    );
    assert_eq!(
        worker_read_url_host("https://[::1]:443/a").as_deref(),
        Some("::1")
    );
    assert_eq!(worker_read_url_host("https://{{v}}/a"), None);
    assert_eq!(worker_read_url_host("https:///a"), None);

    // worker_unwrap_container_mut value/data wrappers & worker_build_synced_steps error paths.
    let mut wrapped_val = json!({ "value": { "monitorStepsInstanceArray": [{ "id": "s1" }] } });
    assert!(worker_unwrap_container_mut(&mut wrapped_val).is_some());
    let mut wrapped_data = json!({ "data": { "monitorStepsInstanceArray": [{ "id": "s1" }] } });
    assert!(worker_unwrap_container_mut(&mut wrapped_data).is_some());

    // Single-step template matching single-step monitor with different ID, plus duplicate ID failure.
    let single_tpl = json!({
        "monitorStepsInstanceArray": [{
            "id": "tpl-1",
            "requestBody": "tpl",
            "doNotSyncFields": ["requestBody"]
        }]
    });
    let single_cur = json!({
        "monitorStepsInstanceArray": [{
            "id": "cur-1",
            "requestBody": "keep-me"
        }]
    });
    let merged = worker_build_synced_steps(
        "API",
        &single_tpl,
        Some(&single_cur),
        None,
        Targets::OfTheTemplate,
    );
    assert_eq!(
        merged
            .ok()
            .and_then(|v| v["monitorStepsInstanceArray"][0]["requestBody"]
                .as_str()
                .map(str::to_string))
            .as_deref(),
        Some("keep-me")
    );
    let dup_tpl = json!({
        "monitorStepsInstanceArray": [
            { "id": "dup", "doNotSyncFields": ["requestBody"] },
            { "id": "dup" }
        ]
    });
    assert!(worker_build_synced_steps(
        "API",
        &dup_tpl,
        Some(&single_cur),
        None,
        Targets::OfTheTemplate
    )
    .is_err());

    // Network Device empty steps / missing networkDeviceMonitor object errors.
    let empty_nd = json!({ "monitorStepsInstanceArray": [] });
    assert!(worker_build_synced_steps(
        "Network Device",
        &empty_nd,
        None,
        Some("dev-1"),
        Targets::OfTheTemplate
    )
    .is_err());
    let bad_nd = json!({ "monitorStepsInstanceArray": [{ "id": "s1" }] });
    assert!(worker_build_synced_steps(
        "Network Device",
        &bad_nd,
        None,
        Some("dev-1"),
        Targets::OfTheTemplate
    )
    .is_err());

    // Device-provisioned Website with string destination & missing host error; Ping with missing dest & object dest.
    let str_web_tpl = json!({ "monitorStepsInstanceArray": [{ "id": "s1", "monitorDestination": "https://tpl.example/a" }] });
    let no_host_cur =
        json!({ "monitorStepsInstanceArray": [{ "id": "s1", "monitorDestination": "not-a-url" }] });
    assert!(worker_build_synced_steps(
        "Website",
        &str_web_tpl,
        Some(&no_host_cur),
        Some("dev-1"),
        Targets::OfTheTemplate
    )
    .is_err());
    let str_web_cur = json!({ "monitorStepsInstanceArray": [{ "id": "s1", "monitorDestination": "http://10.0.0.9/old" }] });
    let synced_str_web = worker_build_synced_steps(
        "Website",
        &str_web_tpl,
        Some(&str_web_cur),
        Some("dev-1"),
        Targets::OfTheTemplate,
    );
    assert_eq!(
        synced_str_web
            .ok()
            .and_then(|v| v["monitorStepsInstanceArray"][0]["monitorDestination"]
                .as_str()
                .map(str::to_string))
            .as_deref(),
        Some("https://10.0.0.9/a")
    );
    let ping_tpl =
        json!({ "monitorStepsInstanceArray": [{ "id": "s1", "monitorDestination": "1.1.1.1" }] });
    let ping_empty_cur =
        json!({ "monitorStepsInstanceArray": [{ "id": "s1", "monitorDestination": "  " }] });
    assert!(worker_build_synced_steps(
        "Ping",
        &ping_tpl,
        Some(&ping_empty_cur),
        Some("dev-1"),
        Targets::OfTheTemplate
    )
    .is_err());
    let ping_obj_cur = json!({ "monitorStepsInstanceArray": [{ "id": "s1", "monitorDestination": { "value": "10.9.8.7" } }] });
    let synced_ping = worker_build_synced_steps(
        "Ping",
        &ping_tpl,
        Some(&ping_obj_cur),
        Some("dev-1"),
        Targets::OfTheTemplate,
    );
    assert_eq!(
        synced_ping
            .ok()
            .and_then(
                |v| v["monitorStepsInstanceArray"][0]["monitorDestination"]["value"]
                    .as_str()
                    .map(str::to_string)
            )
            .as_deref(),
        Some("10.9.8.7")
    );

    // Clear criteria inserts monitorCriteria when missing.
    let no_crit = json!({ "monitorStepsInstanceArray": [{ "id": "s1" }] });
    let cleared = worker_clear_monitor_criteria(&no_crit);
    assert_eq!(
        cleared["monitorStepsInstanceArray"][0]["monitorCriteria"]["value"]
            ["monitorCriteriaInstanceArray"],
        json!([])
    );
}

/// Rules whose devices have no monitor from their template.
#[derive(Debug)]
struct NoMonitorsLeft;

#[async_trait]
impl AutoImportRuleMonitors for NoMonitorsLeft {
    async fn of_rule(&self, _project_id: Uuid, _rule_id: Uuid) -> Result<Vec<Uuid>, String> {
        Ok(Vec::new())
    }
}

/// The change goes on later: it does not say that a template was kept, a rule left as it was or
/// its person refused for a reason it does not know.
#[tokio::test]
async fn a_template_or_a_rule_that_cannot_be_read_does_not_end_a_change(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = deps_without_hooks(&pool);
    let [project, template, rule] = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    let actor = TemplateChangeActor::load(&deps, project, None, Some(Uuid::new_v4())).await?;
    pool.close().await;

    let person = TemplateChangeActor::load(&deps, project, Some(Uuid::new_v4()), None).await;
    assert!(matches!(person, Err(CannotAct::NotRead(_))));
    let template_end = delete_unlinked_template(&deps, &actor, project, template).await;
    assert!(template_end.is_err(), "{template_end:?}");
    let rule_move = point_auto_import_rule(&deps, &actor, project, rule, template).await;
    assert!(rule_move.is_err(), "{rule_move:?}");
    Ok(())
}

#[tokio::test]
async fn live_pg_monitors_template_unchanged_different_tpl_delete_blocks_and_auto_import_rules(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let pid = Uuid::new_v4();
    let pid_str = pid.to_string();
    crate::test_helpers::seed_row(
        &pool,
        &pid_str,
        "Project",
        json!({ "_id": pid, "name": "M2", "slug": "m2" }),
    )
    .await?;
    let st_id = Uuid::new_v4();
    crate::test_helpers::seed_row(
        &pool,
        &pid_str,
        "MonitorStatus",
        json!({ "_id": st_id, "name": "Up", "slug": "up", "color": "#22c55e", "priority": 1 }),
    )
    .await?;
    let tpl_a = Uuid::new_v4();
    let tpl_b = Uuid::new_v4();
    for (tid, name, slug, mtype) in [
        (tpl_a, "Tpl A", "tpl-a", "Network Device"),
        (tpl_b, "Tpl B", "tpl-b", "Website"),
    ] {
        crate::test_helpers::seed_row(
            &pool,
            &pid_str,
            "MonitorTemplate",
            json!({
                "_id": tid,
                "templateName": name,
                "slug": slug,
                "monitorType": mtype,
                "monitorSteps": { "monitorStepsInstanceArray": [{ "id": "s1", "networkDeviceMonitor": { "networkDeviceId": "x" } }] }
            }),
        )
        .await?;
    }

    let mon_a = Uuid::new_v4();
    let mon_unlinked = Uuid::new_v4();
    crate::test_helpers::seed_row(
        &pool,
        &pid_str,
        "Monitor",
        json!({ "_id": mon_a, "name": "ND Mon", "slug": "nd-mon", "monitorType": "Network Device", "currentMonitorStatusId": st_id, "monitorTemplateId": tpl_a }),
    )
    .await?;
    crate::test_helpers::seed_row(
        &pool,
        &pid_str,
        "Monitor",
        json!({ "_id": mon_unlinked, "name": "Free Mon", "slug": "free-mon", "monitorType": "Website", "currentMonitorStatusId": st_id }),
    )
    .await?;

    let pg_service = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig::default(),
    ));
    let deps = ExecutorDeps::new(
        pool.clone(),
        pg_service,
        Arc::new(LocalCacheBackend::new(32)),
    );
    let root_actor = TemplateChangeActor::load(&deps, pid, None, Some(Uuid::new_v4()))
        .await
        .map_err(std::io::Error::other)?;
    let owner_user_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "User" (version, email, name, slug, "isMasterAdmin")
           VALUES (1, $1, 'Template Owner', $2, true) RETURNING _id"#,
    )
    .bind(format!(
        "tpl-owner-{}@example.test",
        Uuid::new_v4().simple()
    ))
    .bind(format!("tpl-owner-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;

    let loaded_a = LoadedTemplate {
        id: tpl_a,
        name: "Tpl A".into(),
        monitor_type: "Network Device".into(),
        monitor_steps: Some(
            json!({ "monitorStepsInstanceArray": [{ "id": "s1", "networkDeviceMonitor": { "networkDeviceId": "x" } }] }),
        ),
        monitoring_interval: None,
        minimum_probe_agreement: None,
        custom_fields: None,
        label_ids: Vec::new(),
    };
    // 1. Link with template=None -> failed; already linked with apply=false -> unchanged; apply=true with no ND binding -> skipped.
    let (r_none, _, _) = process_single_monitor_in_template_change(
        &deps,
        &root_actor,
        &TemplateMonitorChangeInput {
            project_id: pid,
            monitor_id_str: &mon_a.to_string(),
            kind: "link",
            target_template_id: Some(tpl_a),
            template: None,
            template_name: "",
            brings: None,
            clear_template_settings: false,
            alert_policy_id: None,
        },
    )
    .await;
    assert_eq!(r_none["outcome"], "failed");
    let (r_unch, _, _) = process_single_monitor_in_template_change(
        &deps,
        &root_actor,
        &TemplateMonitorChangeInput {
            project_id: pid,
            monitor_id_str: &mon_a.to_string(),
            kind: "link",
            target_template_id: Some(tpl_a),
            template: Some(&loaded_a),
            template_name: "Tpl A",
            brings: None,
            clear_template_settings: false,
            alert_policy_id: None,
        },
    )
    .await;
    assert_eq!(r_unch["outcome"], "unchanged");
    let (r_nd_fail, _, _) = process_single_monitor_in_template_change(
        &deps,
        &root_actor,
        &TemplateMonitorChangeInput {
            project_id: pid,
            monitor_id_str: &mon_a.to_string(),
            kind: "link",
            target_template_id: Some(tpl_a),
            template: Some(&loaded_a),
            template_name: "Tpl A",
            brings: Some(&BroughtSettings::of_a_link()),
            clear_template_settings: false,
            alert_policy_id: None,
        },
    )
    .await;
    assert_eq!(r_nd_fail["outcome"], "skipped");

    // 2. Unlink: different template -> skipped; not linked -> unchanged; empty template_name fallback lookup.
    let (r_diff, _, _) = process_single_monitor_in_template_change(
        &deps,
        &root_actor,
        &TemplateMonitorChangeInput {
            project_id: pid,
            monitor_id_str: &mon_a.to_string(),
            kind: "unlink",
            target_template_id: Some(tpl_b),
            template: None,
            template_name: "",
            brings: None,
            clear_template_settings: false,
            alert_policy_id: None,
        },
    )
    .await;
    assert_eq!(r_diff["outcome"], "skipped");
    let (r_un_unch, _, _) = process_single_monitor_in_template_change(
        &deps,
        &root_actor,
        &TemplateMonitorChangeInput {
            project_id: pid,
            monitor_id_str: &mon_unlinked.to_string(),
            kind: "unlink",
            target_template_id: Some(tpl_a),
            template: None,
            template_name: "",
            brings: None,
            clear_template_settings: false,
            alert_policy_id: None,
        },
    )
    .await;
    assert_eq!(r_un_unch["outcome"], "unchanged");
    let (r_un_ok, _, _) = process_single_monitor_in_template_change(
        &deps,
        &root_actor,
        &TemplateMonitorChangeInput {
            project_id: pid,
            monitor_id_str: &mon_a.to_string(),
            kind: "unlink",
            target_template_id: Some(tpl_a),
            template: None,
            template_name: "",
            brings: None,
            clear_template_settings: false,
            alert_policy_id: None,
        },
    )
    .await;
    assert_eq!(r_un_ok["outcome"], "changed");

    // 3. A template that a monitor is linked to is kept.
    let link = |template: Option<Uuid>| {
        sqlx::query(r#"UPDATE "Monitor" SET "monitorTemplateId" = $1 WHERE "_id" = $2"#)
            .bind(template)
            .bind(mon_unlinked)
            .execute(&pool)
    };
    link(Some(tpl_a)).await?;
    assert_eq!(
        delete_unlinked_template(&deps, &root_actor, pid, tpl_a).await?,
        TemplateEnd::StillLinked(1)
    );
    link(None).await?;
    let rule_id = Uuid::new_v4();
    crate::test_helpers::seed_row(
        &pool,
        &pid_str,
        "NetworkDeviceAutoImportRule",
        json!({ "_id": rule_id, "name": "Rule 1", "monitorTemplateId": tpl_a }),
    )
    .await?;

    // 4. point_auto_import_rule: missing rule, already pointing, 0 monitors left -> repointed, cleared template.
    let deps = deps.with_auto_import_rules(Arc::new(NoMonitorsLeft));
    let point = |rule, template| point_auto_import_rule(&deps, &root_actor, pid, rule, template);
    let refused = |reason: &str| RuleMove::Refused(reason.to_string());
    assert_eq!(
        point(Uuid::new_v4(), tpl_b).await?,
        refused("The rule was deleted while its monitors moved, so no rule was pointed at the template.")
    );
    assert_eq!(point(rule_id, tpl_a).await?, RuleMove::Pointed);
    // Re-point rule_id from tpl_a -> tpl_b when 0 auto-provisioned monitors remain on tpl_a!
    assert_eq!(point(rule_id, tpl_b).await?, RuleMove::Pointed);
    // Now tpl_a has no monitors, policies, or rules -> delete succeeds, and a change that goes
    // on after it finds it gone.
    for _ in 0..2 {
        assert_eq!(
            delete_unlinked_template(&deps, &root_actor, pid, tpl_a).await?,
            TemplateEnd::Deleted
        );
    }
    // Clear rule's monitorTemplateId -> the rule is left as it is.
    sqlx::query(
        r#"UPDATE "NetworkDeviceAutoImportRule" SET "monitorTemplateId" = NULL WHERE "_id" = $1"#,
    )
    .bind(rule_id)
    .execute(&pool)
    .await?;
    assert_eq!(
        point(rule_id, tpl_b).await?,
        refused("The rule's monitor template was cleared while its monitors moved, so it was left as it is.")
    );

    // 5. execute_single_template_change with expired deadline leaves status Running for sweep resume.
    let dl_change = Uuid::new_v4();
    crate::test_helpers::seed_row(
        &pool,
        &pid_str,
        "MonitorTemplateChange",
        json!({
            "_id": dl_change,
            "projectId": pid,
            "monitorTemplateId": tpl_b,
            "createdByUserId": owner_user_id,
            "status": "Queued",
            "settings": { "kind": "link" },
            "monitorIds": [mon_unlinked.to_string()],
            "progress": {},
            "results": [],
            "resumeCount": 0,
        }),
    )
    .await?;
    let expired = JobDeadline::with_timeout(std::time::Duration::from_secs(60));
    expired.end(crate::execution::DeadlineReason::Timeout("expired".into()));
    assert!(execute_single_template_change(&deps, dl_change, &expired).await?);
    let st_running: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "MonitorTemplateChange" WHERE "_id" = $1"#)
            .bind(dl_change)
            .fetch_one(&pool)
            .await?;
    assert_eq!(st_running, "Running");
    assert_eq!(update_probe_connection_status(&deps, &expired).await?, 0);

    // 6. probe_status: receiving silence cutoff with gaps, open gap, loss periods, earliest_ms cap;
    //    can_mark_disconnected_in_cache grace/cooldown/failing-cache; notify_probe_owners edge cases.
    let now = Utc::now();
    let p1 = (
        now - ChronoDuration::minutes(90),
        now - ChronoDuration::minutes(70),
    );
    let p2 = (
        now - ChronoDuration::minutes(50),
        now - ChronoDuration::minutes(20),
    );
    let loss = (
        now - ChronoDuration::minutes(35),
        now - ChronoDuration::minutes(25),
    );
    let cutoff = silence_cutoff(&[p1, p2], &[loss], 15, now);
    assert!(cutoff < now - ChronoDuration::minutes(15));
    // Huge loss triggers earliest_ms cap!
    let huge_loss = (now - ChronoDuration::hours(24), now);
    let capped = silence_cutoff(&[], &[huge_loss], 5, now);
    assert!(capped <= now - ChronoDuration::minutes(5));
    // Short silence with receiving time before gap breaks out early!
    let old_gap = (
        now - ChronoDuration::minutes(60),
        now - ChronoDuration::minutes(40),
    );
    let early_break = silence_cutoff(&[], &[old_gap], 5, now);
    assert_eq!(
        early_break.timestamp_millis(),
        (now - ChronoDuration::minutes(5)).timestamp_millis()
    );

    // can_mark_disconnected_in_cache: first call starts grace (returns false), second call during grace returns false!
    let grace_cache = LocalCacheBackend::new(32);
    assert!(!can_mark_disconnected_in_cache(&grace_cache, "probe-test-ns", 60).await);
    assert!(!can_mark_disconnected_in_cache(&grace_cache, "probe-test-ns", 60).await);
    assert!(!can_mark_probes_disconnected_in_cache(&grace_cache, 60).await);

    // Failing cache fails open (returns true).
    #[derive(Debug)]
    struct BrokenCache;
    #[async_trait::async_trait]
    impl ou_cache::CacheBackend for BrokenCache {
        async fn get(&self, _key: &str) -> Result<Option<String>, ou_cache::CacheError> {
            Err(ou_cache::CacheError::Backend("down".into()))
        }
        async fn set(
            &self,
            _key: &str,
            _value: String,
            _ttl: std::time::Duration,
        ) -> Result<(), ou_cache::CacheError> {
            Err(ou_cache::CacheError::Backend("down".into()))
        }
        async fn delete(&self, _key: &str) -> Result<(), ou_cache::CacheError> {
            Err(ou_cache::CacheError::Backend("down".into()))
        }
    }
    assert!(can_mark_disconnected_in_cache(&BrokenCache, "probe-err-ns", 60).await);

    // Nobody is told of a probe without a project, nor of a global one on OneUptime Cloud, nor
    // where there is no owner.
    let no_proj = ProbeFlipCandidate {
        id: Uuid::new_v4(),
        project_id: None,
        name: String::new(),
        description: String::new(),
        previous_status: Some("connected".into()),
        last_alive: None,
        is_global_probe: false,
        new_status: "disconnected",
    };
    let service = UserNotificationService::from_executor_deps(&deps);
    let news = ProbeNews::Connection(pid);
    let told = start_telling_owners_of_probe(&deps, &service, &no_proj, news).await;
    assert!(told.is_empty());

    let mut deps_billing = deps.clone();
    deps_billing.billing_enabled = true;
    let global_probe = ProbeFlipCandidate {
        id: Uuid::new_v4(),
        project_id: Some(pid),
        name: String::new(),
        description: String::new(),
        previous_status: Some("connected".into()),
        last_alive: None,
        is_global_probe: true,
        new_status: "disconnected",
    };
    for deps in [&deps_billing, &deps] {
        let told = start_telling_owners_of_probe(deps, &service, &global_probe, news).await;
        assert!(told.is_empty());
    }

    // Seed InstanceReceivingPeriod + InstanceIngestLossPeriod and verify that the cutoff reads both tables!
    crate::test_helpers::seed_row(
        &pool,
        &pid_str,
        "InstanceReceivingPeriod",
        json!({
            "startedAt": (now - ChronoDuration::minutes(30)).to_rfc3339(),
            "lastReceivingAt": (now - ChronoDuration::minutes(10)).to_rfc3339()
        }),
    )
    .await?;
    crate::test_helpers::seed_row(
        &pool,
        &pid_str,
        "InstanceIngestLossPeriod",
        json!({
            "startedAt": (now - ChronoDuration::minutes(8)).to_rfc3339(),
            "lastLostAt": (now - ChronoDuration::minutes(4)).to_rfc3339()
        }),
    )
    .await?;
    let coverage = ReceivingCoverage::new(pool.clone());
    let live_cutoff = coverage
        .get_heartbeat_cutoff(PROBE_OFFLINE_AFTER_MINUTES, now, ComesBack::SOON)
        .await?;
    assert!(live_cutoff < now);

    // 7. apply_unlink_template_from_monitor: skipped (different tpl), unchanged (none), changed with clear_template_settings=true & empty template_name!
    let mon_linked_id = Uuid::new_v4();
    let crit_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "crit-1",
                                    "name": "Down",
                                    "createIncidents": true,
                                    "createAlerts": true
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    crate::test_helpers::seed_row(
        &pool,
        &pid_str,
        "Monitor",
        json!({
            "_id": mon_linked_id,
            "name": "LinkedMon",
            "slug": "linked-mon",
            "monitorType": "API",
            "currentMonitorStatusId": st_id,
            "monitorTemplateId": tpl_b,
            "monitorSteps": crit_steps
        }),
    )
    .await?;
    let loaded_mon = LoadedMonitorForTemplate {
        monitor_id: mon_linked_id,
        monitor_id_str: mon_linked_id.to_string(),
        monitor_name: "LinkedMon".to_string(),
        monitor_type: "API".to_string(),
        current_template_id: Some(tpl_b),
        current_steps: Some(crit_steps),
        current_interval: None,
        current_probe_agreement: None,
        current_custom_fields: None,
        current_label_ids: Vec::new(),
        auto_dev_id: None,
    };
    let (res_skip, _, _) = apply_unlink_template_from_monitor(
        &deps,
        &root_actor,
        loaded_mon.clone(),
        Some(Uuid::new_v4()),
        "",
        false,
    )
    .await;
    assert_eq!(res_skip["outcome"], json!("skipped"));
    let mut unlinked_mon = loaded_mon.clone();
    unlinked_mon.current_template_id = None;
    let (res_unch, _, _) = apply_unlink_template_from_monitor(
        &deps,
        &root_actor,
        unlinked_mon,
        Some(tpl_b),
        "",
        false,
    )
    .await;
    assert_eq!(res_unch["outcome"], json!("unchanged"));
    let (res_clr, _, _) =
        apply_unlink_template_from_monitor(&deps, &root_actor, loaded_mon, Some(tpl_b), "", true)
            .await;
    assert_eq!(res_clr["outcome"], json!("changed"));
    Ok(())
}
