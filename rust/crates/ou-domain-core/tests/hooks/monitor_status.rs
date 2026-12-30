//! A monitor's status, changed as the Dashboard changes it: by creating a
//! `MonitorStatusTimeline` record, or by updating the monitor (#14852).

use crate::api::{id_of, message_of, Api, Res};
use axum::http::StatusCode;
use chrono::{DateTime, Duration as ChronoDuration, SubsecRound, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{
    find_table, HookRegistryError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    RecordingAuditEmitter, SqlxPgExecutor, WorkflowRunAsAudit,
};
use ou_domain_core::monitor_status_hooks::{
    register_monitor_status_hooks, MONITOR_STATUS_SAME_AS_NEXT_ERROR_MESSAGE,
};
use ou_domain_core::monitors_probes::MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE;
use ou_jobs::PgJobQueue;
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

fn register(hooks: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    register_monitor_status_hooks(
        hooks,
        Arc::new(LocalCacheBackend::new(100)),
        DashboardUrl::new(true, "app.example.com"),
    )
}

/// A status event's status, and when it starts and ends.
type Span = (Uuid, Option<DateTime<Utc>>, Option<DateTime<Utc>>);

/// A status event, as its row says it.
#[derive(Debug, Clone, PartialEq)]
struct Event {
    id: Uuid,
    monitor_status_id: Uuid,
    starts_at: Option<DateTime<Utc>>,
    ends_at: Option<DateTime<Utc>>,
    is_monitoring_off: bool,
    is_owner_notified: bool,
    root_cause: Option<String>,
}

struct Seeded {
    api: Api,
    monitor: Uuid,
    operational: Uuid,
    degraded: Uuid,
    offline: Uuid,
}

impl Seeded {
    /// A Manual monitor of the project, with no status event yet, or `None` to skip.
    async fn start() -> Res<Option<Self>> {
        let Some(api) = Api::start(register).await? else {
            return Ok(None);
        };
        PgJobQueue::new(api.pool.clone()).ensure_schema().await?;
        let mut statuses = Vec::new();
        for (name, priority, is_up, is_down) in [
            ("Operational", 1, true, false),
            ("Degraded", 2, false, false),
            ("Offline", 3, false, true),
        ] {
            let status: Uuid = sqlx::query_scalar(
                r#"INSERT INTO "MonitorStatus"
                     (version, "projectId", name, slug, color, priority, "isOperationalState",
                      "isOfflineState")
                   VALUES (1, $1, $2, $3, '#2ab57d', $4, $5, $6) RETURNING _id"#,
            )
            .bind(api.project)
            .bind(name)
            .bind(format!(
                "{}-{}",
                name.to_lowercase(),
                Uuid::new_v4().simple()
            ))
            .bind(priority)
            .bind(is_up)
            .bind(is_down)
            .fetch_one(&api.pool)
            .await?;
            statuses.push(status);
        }
        let monitor: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Monitor"
                 (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
               VALUES (1, $1, 'Front door', $2, 'Manual', $3) RETURNING _id"#,
        )
        .bind(api.project)
        .bind(format!("front-door-{}", Uuid::new_v4().simple()))
        .bind(statuses[0])
        .fetch_one(&api.pool)
        .await?;
        Ok(Some(Self {
            api,
            monitor,
            operational: statuses[0],
            degraded: statuses[1],
            offline: statuses[2],
        }))
    }

    /// A status event of the monitor already there.
    async fn event(
        &self,
        status: Uuid,
        starts_at: DateTime<Utc>,
        ends_at: Option<DateTime<Utc>>,
    ) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            r#"INSERT INTO "MonitorStatusTimeline"
                 (version, "projectId", "monitorId", "monitorStatusId", "startsAt", "endsAt",
                  "isOwnerNotified")
               VALUES (1, $1, $2, $3, $4, $5, TRUE) RETURNING _id"#,
        )
        .bind(self.api.project)
        .bind(self.monitor)
        .bind(status)
        .bind(starts_at)
        .bind(ends_at)
        .fetch_one(&self.api.pool)
        .await
    }

    /// The monitor's status events, the first first.
    async fn events(&self) -> Result<Vec<Event>, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "monitorStatusId", "startsAt", "endsAt", "isMonitoringOff",
                      "isOwnerNotified", "rootCause"
               FROM "MonitorStatusTimeline" WHERE "monitorId" = $1 ORDER BY "startsAt""#,
        )
        .bind(self.monitor)
        .fetch_all(&self.api.pool)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(Event {
                    id: row.try_get("_id")?,
                    monitor_status_id: row.try_get("monitorStatusId")?,
                    starts_at: row.try_get("startsAt")?,
                    ends_at: row.try_get("endsAt")?,
                    is_monitoring_off: row
                        .try_get::<Option<bool>, _>("isMonitoringOff")?
                        .unwrap_or(false),
                    is_owner_notified: row.try_get("isOwnerNotified")?,
                    root_cause: row.try_get("rootCause")?,
                })
            })
            .collect()
    }

    async fn current_status(&self) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(r#"SELECT "currentMonitorStatusId" FROM "Monitor" WHERE _id = $1"#)
            .bind(self.monitor)
            .fetch_one(&self.api.pool)
            .await
    }

    /// What "Change status" on the monitor's page sends, and what "Add status event" adds.
    async fn change_status(
        &self,
        status: Uuid,
        starts_at: Option<DateTime<Utc>>,
    ) -> Res<(StatusCode, Value)> {
        let id = |id: Uuid| json!({ "_type": "ObjectID", "value": id.to_string() });
        let mut event = json!({
            "monitorId": id(self.monitor),
            "monitorStatusId": id(status),
            "projectId": id(self.api.project),
        });
        if let Some(at) = starts_at {
            event["startsAt"] = json!({ "_type": "DateTime", "value": at.to_rfc3339() });
        }
        self.api.create("monitor-status-timeline", event).await
    }
}

/// The status events whose follow-up jobs are queued: filed in the feed, posted to channels.
async fn followed_up(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT payload->'data'->>'monitorStatusTimelineId' FROM "ou_jobs"
           WHERE payload->>'jobName' = 'MonitorStatusTimeline:FollowUpStatusChanges'
           ORDER BY "id""#,
    )
    .fetch_all(pool)
    .await
}

/// "Change status" moves the monitor: the status before it ends where the new one starts, the
/// monitor is in the new one, its cause names who made it, its owners are to be told, and it
/// is filed in the feed. The status the monitor is in already is refused, and a refusal holds
/// up no later change.
#[tokio::test]
async fn a_status_a_person_sets_moves_the_monitor() -> Res<()> {
    let Some(seeded) = Seeded::start().await? else {
        return Ok(());
    };
    let began = (Utc::now() - ChronoDuration::hours(1)).trunc_subsecs(3);
    let before = seeded.event(seeded.operational, began, None).await?;

    let (status, created) = seeded.change_status(seeded.offline, None).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let events = seeded.events().await?;
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].id, before);
    assert_eq!(events[0].ends_at, events[1].starts_at);
    assert!(events[1].starts_at.is_some_and(|at| at > began));
    assert_eq!(events[1].id.to_string(), id_of(&created));
    assert_eq!(events[1].monitor_status_id, seeded.offline);
    assert_eq!(events[1].ends_at, None);
    assert!(!events[1].is_monitoring_off);
    assert!(!events[1].is_owner_notified);
    assert!(
        events[1]
            .root_cause
            .as_deref()
            .is_some_and(|cause| cause.starts_with("Monitor status created by ")),
        "{:?}",
        events[1].root_cause
    );
    assert_eq!(seeded.current_status().await?, seeded.offline);
    assert_eq!(followed_up(&seeded.api.pool).await?, [id_of(&created)]);

    let (status, refused) = seeded.change_status(seeded.offline, None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&refused),
        MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE
    );
    let (status, back) = seeded.change_status(seeded.operational, None).await?;
    assert_eq!(status, StatusCode::OK, "{back}");
    assert_eq!(seeded.current_status().await?, seeded.operational);
    assert_eq!(seeded.events().await?.len(), 3);
    Ok(())
}

/// Who last changed the monitor: when, what kind of caller, and the person or the API key.
type LastChange = (
    Option<DateTime<Utc>>,
    Option<String>,
    Option<Uuid>,
    Option<Uuid>,
);

/// OneUptime sets a monitor's status many times a day, and a monitor says who last edited it all
/// the same: a status a probe found is no one's change (#16976). One that somebody sets is theirs.
#[tokio::test]
async fn a_status_oneuptime_sets_is_no_ones_change_of_the_monitor() -> Res<()> {
    let Some(seeded) = Seeded::start().await? else {
        return Ok(());
    };
    let monitor = seeded.monitor.to_string();
    let last_change = || {
        sqlx::query_as::<_, LastChange>(
            r#"SELECT "lastModifiedAt", "lastModifiedByActorType", "lastModifiedByUserId",
                      "lastModifiedByActorId"
               FROM "Monitor" WHERE _id = $1"#,
        )
        .bind(seeded.monitor)
        .fetch_one(&seeded.api.pool)
    };
    assert_eq!(last_change().await?, (None, None, None, None));
    let renamed = json!({ "name": "Back door" });
    let (status, answer) = seeded.api.update("monitor", &monitor, renamed).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let edited = last_change().await?;
    let (Some(edited_at), Some(kind), Some(_), None) = &edited else {
        return Err(format!("nobody edited it: {edited:?}").into());
    };
    assert_eq!(kind, "User");

    let mut hooks = PgHookRegistry::new();
    register(&mut hooks)?;
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    let pool = seeded.api.pool.clone();
    let service = PgService::new(Arc::new(SqlxPgExecutor::new(pool, None)), config);
    let found = json!({
        "projectId": seeded.api.project,
        "monitorId": seeded.monitor,
        "monitorStatusId": seeded.offline,
    });
    service
        .create(
            find_table("MonitorStatusTimeline").ok_or("no such table")?,
            found.as_object().cloned().unwrap_or_default(),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    assert_eq!(seeded.current_status().await?, seeded.offline);
    assert_eq!(last_change().await?, edited);

    // An API key's status names the key, and nothing of the person before it.
    let key = seeded
        .api
        .api_key(&["ReadProjectMonitor", "EditProjectMonitor"]);
    let back = json!({ "currentMonitorStatusId": seeded.operational.to_string() });
    let (status, answer) = seeded
        .api
        .update_with_api_key(key, "monitor", &monitor, back)
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let by_key = last_change().await?;
    let (Some(at), Some(kind), None, Some(_)) = &by_key else {
        return Err(format!("no key changed it: {by_key:?}").into());
    };
    assert_eq!(kind, "ApiKey");
    assert!(at > edited_at);
    Ok(())
}

/// A status event added in the past fits between its neighbours and leaves the monitor in its
/// current status; one that says the status after it is refused. A monitor's first status
/// tells nobody.
#[tokio::test]
async fn a_status_event_in_the_past_fits_between_its_neighbours() -> Res<()> {
    let Some(seeded) = Seeded::start().await? else {
        return Ok(());
    };
    let now = Utc::now().trunc_subsecs(3);
    let hours_ago = |hours: i64| now - ChronoDuration::hours(hours);

    let (status, first) = seeded
        .change_status(seeded.operational, Some(hours_ago(5)))
        .await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert!(seeded.events().await?[0].is_owner_notified);
    let (status, down) = seeded
        .change_status(seeded.offline, Some(hours_ago(1)))
        .await?;
    assert_eq!(status, StatusCode::OK, "{down}");

    let (status, between) = seeded
        .change_status(seeded.degraded, Some(hours_ago(3)))
        .await?;
    assert_eq!(status, StatusCode::OK, "{between}");
    let spans: Vec<Span> = seeded
        .events()
        .await?
        .into_iter()
        .map(|event| (event.monitor_status_id, event.starts_at, event.ends_at))
        .collect();
    assert_eq!(
        spans,
        [
            (seeded.operational, Some(hours_ago(5)), Some(hours_ago(3))),
            (seeded.degraded, Some(hours_ago(3)), Some(hours_ago(1))),
            (seeded.offline, Some(hours_ago(1)), None),
        ]
    );
    assert_eq!(seeded.current_status().await?, seeded.offline);

    let (status, refused) = seeded
        .change_status(seeded.offline, Some(hours_ago(2)))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&refused),
        MONITOR_STATUS_SAME_AS_NEXT_ERROR_MESSAGE
    );
    Ok(())
}

/// A status that was over already when it was added is part of the monitor's history only: its
/// owners are not told that the monitor is in it, and its follow-up job knows when it ended. One of
/// an earlier time that the monitor is still in is told as any.
#[tokio::test]
async fn a_status_of_the_past_is_not_told_as_the_monitors_own() -> Res<()> {
    let Some(seeded) = Seeded::start().await? else {
        return Ok(());
    };
    let now = Utc::now().trunc_subsecs(3);
    let hours_ago = |hours: i64| now - ChronoDuration::hours(hours);
    let up = seeded.event(seeded.operational, hours_ago(5), None).await?;
    let mut added = Vec::new();
    for (status, hours) in [(seeded.offline, 1), (seeded.degraded, 3)] {
        let at = Some(hours_ago(hours));
        let (answered, event) = seeded.change_status(status, at).await?;
        assert_eq!(answered, StatusCode::OK, "{event}");
        added.push(id_of(&event));
    }
    let [offline, degraded] = added.as_slice() else {
        return Err("two events were added".into());
    };

    let told: Vec<(String, bool)> = seeded
        .events()
        .await?
        .into_iter()
        .map(|event| (event.id.to_string(), event.is_owner_notified))
        .collect();
    let is_told = |event: &str, is_told: bool| (event.to_string(), is_told);
    assert_eq!(
        told,
        [
            is_told(&up.to_string(), true),
            is_told(degraded, true),
            is_told(offline, false),
        ]
    );
    let jobs: Vec<(String, Option<DateTime<Utc>>)> = sqlx::query_as(
        r#"SELECT payload->'data'->>'monitorStatusTimelineId',
                  (payload->'data'->>'endedAt')::timestamptz
           FROM "ou_jobs"
           WHERE payload->>'jobName' = 'MonitorStatusTimeline:FollowUpStatusChanges'
           ORDER BY "id""#,
    )
    .fetch_all(&seeded.api.pool)
    .await?;
    assert_eq!(
        jobs,
        [
            (offline.clone(), None),
            (degraded.clone(), Some(hours_ago(1))),
        ]
    );
    Ok(())
}

/// Monitoring turned off, and back on, is marked on the timeline with the status the monitor
/// holds, so uptime leaves the time between out. No status changed: nothing is filed or
/// posted, and nobody is told.
#[tokio::test]
async fn monitoring_turned_off_and_on_is_marked_on_the_timeline() -> Res<()> {
    let Some(seeded) = Seeded::start().await? else {
        return Ok(());
    };
    seeded
        .event(
            seeded.operational,
            Utc::now() - ChronoDuration::hours(1),
            None,
        )
        .await?;
    for is_off in [true, true, false] {
        let (status, answer) = seeded
            .api
            .update(
                "monitor",
                &seeded.monitor.to_string(),
                json!({ "disableActiveMonitoring": is_off }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    let events = seeded.events().await?;
    let marks: Vec<(Uuid, bool, bool, bool)> = events
        .iter()
        .map(|event| {
            (
                event.monitor_status_id,
                event.is_monitoring_off,
                event.is_owner_notified,
                event.ends_at.is_none(),
            )
        })
        .collect();
    let up = seeded.operational;
    assert_eq!(
        marks,
        [
            (up, false, true, false),
            (up, true, true, false),
            (up, false, true, true)
        ]
    );
    let cause = |at: usize| events[at].root_cause.clone().unwrap_or_default();
    assert!(
        cause(1).ends_with("turned off monitoring. Nothing checks the monitor until it is turned back on, so its status stays at the last one recorded, and uptime, status pages and SLOs leave this time out."),
        "{}",
        cause(1)
    );
    assert!(
        cause(2).ends_with("turned monitoring back on. Uptime, status pages and SLOs count the monitor's time again from here."),
        "{}",
        cause(2)
    );
    assert!(followed_up(&seeded.api.pool).await?.is_empty());
    Ok(())
}

/// A monitor's status written with the monitor is a status event too, whoever may update the
/// monitor writes it, as Node's API took it (#14949): an API key that may edit monitors, the
/// Dashboard's update naming the status by its relation, a master admin. Each status event
/// says why, ends the one before it, is filed and posted, and its owners are to be told; the
/// monitor is in its status. A status of another project is refused in Node's words, and
/// moves nothing.
#[tokio::test]
async fn a_status_written_on_the_monitor_is_a_status_event() -> Res<()> {
    let Some(seeded) = Seeded::start().await? else {
        return Ok(());
    };
    seeded
        .event(
            seeded.operational,
            Utc::now() - ChronoDuration::hours(1),
            None,
        )
        .await?;
    let monitor = seeded.monitor.to_string();
    let key = seeded
        .api
        .api_key(&["ReadProjectMonitor", "EditProjectMonitor"]);
    let degraded = json!({ "currentMonitorStatusId": seeded.degraded.to_string() });
    let (status, answer) = seeded
        .api
        .update_with_api_key(key, "monitor", &monitor, degraded)
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let events = seeded.events().await?;
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].ends_at, events[1].starts_at);
    assert_eq!(events[1].monitor_status_id, seeded.degraded);
    assert_eq!(events[1].ends_at, None);
    assert!(!events[1].is_owner_notified);
    assert_eq!(
        events[1].root_cause.as_deref(),
        Some("This status was changed when the monitor was updated.")
    );
    assert_eq!(seeded.current_status().await?, seeded.degraded);
    assert_eq!(
        followed_up(&seeded.api.pool).await?,
        [events[1].id.to_string()]
    );

    // Another project's status is no status of this monitor's.
    let elsewhere = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Other', $2, 1)"#,
    )
    .bind(elsewhere)
    .bind(format!("other-{elsewhere}"))
    .execute(&seeded.api.pool)
    .await?;
    let foreign: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority)
           VALUES (1, $1, 'Down', $2, '#ff0000', 1) RETURNING _id"#,
    )
    .bind(elsewhere)
    .bind(format!("down-{}", Uuid::new_v4().simple()))
    .fetch_one(&seeded.api.pool)
    .await?;
    let (status, refused) = seeded
        .api
        .update_with_api_key(
            key,
            "monitor",
            &monitor,
            json!({ "currentMonitorStatusId": foreign.to_string() }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(
        message_of(&refused),
        format!("This monitor references records that are not in this project: Current Monitor Status \"{foreign}\". Please pick values from this project and try again.")
    );
    assert_eq!(seeded.events().await?.len(), 2);
    assert_eq!(seeded.current_status().await?, seeded.degraded);

    let offline = json!({ "currentMonitorStatus": { "_id": seeded.offline.to_string() } });
    let (status, answer) = seeded.api.update("monitor", &monitor, offline).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let operational = json!({ "currentMonitorStatusId": seeded.operational.to_string() });
    let (status, answer) = seeded
        .api
        .update_as_master_admin("monitor", &monitor, operational)
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let statuses: Vec<Uuid> = seeded
        .events()
        .await?
        .iter()
        .map(|event| event.monitor_status_id)
        .collect();
    assert_eq!(
        statuses,
        [
            seeded.operational,
            seeded.degraded,
            seeded.offline,
            seeded.operational
        ]
    );
    assert_eq!(seeded.current_status().await?, seeded.operational);
    assert_eq!(followed_up(&seeded.api.pool).await?.len(), 3);
    Ok(())
}

/// The audit entry of a monitor whose status a workflow changed says what the workflow ran as,
/// and who gave it that.
#[tokio::test]
async fn a_monitor_a_workflow_moves_is_audited_with_what_it_ran_as() -> Res<()> {
    let Some(seeded) = Seeded::start().await? else {
        return Ok(());
    };
    let audit = Arc::new(RecordingAuditEmitter::default());
    let mut hooks = PgHookRegistry::new();
    ou_model_hooks::register_model_hooks(&mut hooks, &ou_model_hooks::ModelHookDeps::new())?;
    register(&mut hooks)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(seeded.api.pool.clone(), None)),
        PgServiceConfig {
            hooks,
            audit_emitter: Some(audit.clone()),
            ..PgServiceConfig::default()
        },
    );
    let ran_as = WorkflowRunAsAudit {
        run_as: "ProjectOwner".to_string(),
        given_by_name: Some("Deploys".to_string()),
        given_by_api_key_id: Some(Uuid::new_v4().to_string()),
        ..WorkflowRunAsAudit::default()
    };
    let workflow = InteractionProps {
        workflow_id: Some(Uuid::new_v4().to_string()),
        workflow_name: Some("Watch the door".to_string()),
        workflow_run_as_audit: Some(ran_as.clone()),
        ..InteractionProps::root()
    };
    let event = json!({
        "projectId": seeded.api.project,
        "monitorId": seeded.monitor,
        "monitorStatusId": seeded.offline,
    });
    let timeline = find_table("MonitorStatusTimeline").ok_or("the status events' table")?;
    let event = event.as_object().cloned().unwrap_or_default();
    service
        .create(timeline, event, &workflow, Vec::new())
        .await?;
    assert_eq!(seeded.current_status().await?, seeded.offline);
    let entries: Vec<_> = audit
        .updates()
        .into_iter()
        .filter(|update| update.event.table_name == "Monitor")
        .map(|update| {
            (
                update.event.workflow_name,
                update.event.workflow_run_as_audit,
            )
        })
        .collect();
    assert_eq!(
        entries,
        [(Some("Watch the door".to_string()), Some(ran_as))]
    );
    Ok(())
}

/// Regression test for #21669: creating an event at the exact `startsAt` of an existing event
/// replaces the zero-length row cleanly, and refuses when it matches the strictly preceding status.
#[tokio::test]
async fn same_starts_at_create_replaces_zero_length_row_cleanly() -> Res<()> {
    let Some(seeded) = Seeded::start().await? else {
        return Ok(());
    };
    let now = Utc::now().trunc_subsecs(3);
    let t1 = now - ChronoDuration::hours(2);
    let t2 = now - ChronoDuration::hours(1);

    let (status, _) = seeded.change_status(seeded.operational, Some(t1)).await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = seeded.change_status(seeded.offline, Some(t2)).await?;
    assert_eq!(status, StatusCode::OK);

    // Creating a different status at exact `t2` replaces the Offline row at `t2` with no `[t2, t2]` row.
    let (status, replaced) = seeded.change_status(seeded.degraded, Some(t2)).await?;
    assert_eq!(status, StatusCode::OK, "{replaced}");
    let spans: Vec<Span> = seeded
        .events()
        .await?
        .into_iter()
        .map(|e| (e.monitor_status_id, e.starts_at, e.ends_at))
        .collect();
    assert_eq!(
        spans,
        [
            (seeded.operational, Some(t1), Some(t2)),
            (seeded.degraded, Some(t2), None),
        ]
    );
    assert_eq!(seeded.current_status().await?, seeded.degraded);

    // Replacing at exact `t2` with `operational` (same as strictly-before row at `t1`) is refused.
    let (status, refused) = seeded.change_status(seeded.operational, Some(t2)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&refused),
        MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE
    );
    Ok(())
}

/// Regression test for #21669: deleting a zero-length event sharing `startsAt` with an open
/// event never closes the open event and keeps `Monitor.currentMonitorStatusId` in sync.
#[tokio::test]
async fn deleting_zero_length_event_sharing_starts_at_keeps_open_event_open() -> Res<()> {
    let Some(seeded) = Seeded::start().await? else {
        return Ok(());
    };
    let mut hooks = PgHookRegistry::new();
    ou_domain_core::hooks::register_model_hooks(&mut hooks)?;
    register(&mut hooks)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(seeded.api.pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let now = Utc::now().trunc_subsecs(3);
    let t1 = now - ChronoDuration::hours(2);
    let t2 = now - ChronoDuration::hours(1);

    // Seed legacy degenerate data: Operational [t1, t2], zero-length Offline [t2, t2], open Degraded [t2, NULL].
    let _up = seeded.event(seeded.operational, t1, Some(t2)).await?;
    let zero_len = seeded.event(seeded.offline, t2, Some(t2)).await?;
    let open_id = seeded.event(seeded.degraded, t2, None).await?;
    sqlx::query(r#"UPDATE "Monitor" SET "currentMonitorStatusId" = $2 WHERE "_id" = $1"#)
        .bind(seeded.monitor)
        .bind(seeded.degraded)
        .execute(&seeded.api.pool)
        .await?;

    let timeline = find_table("MonitorStatusTimeline").ok_or("no timeline table")?;
    let del = ou_db_pg::DeleteBy::by_id(zero_len, InteractionProps::root());
    service.delete_by(timeline, del).await?;

    let surviving = seeded.events().await?;
    let open = surviving
        .iter()
        .find(|e| e.id == open_id)
        .ok_or("open event must survive")?;
    assert_eq!(
        open.ends_at, None,
        "surviving open event must stay open (endsAt = NULL)"
    );
    assert_eq!(seeded.current_status().await?, seeded.degraded);
    Ok(())
}

/// Regression test for #21669: updating `MonitorStatusTimeline.monitorStatusId` syncs
/// `Monitor.currentMonitorStatusId` for open events and refuses adjacent duplicate statuses.
#[tokio::test]
async fn updating_timeline_status_syncs_monitor_and_refuses_adjacent_duplicates() -> Res<()> {
    let Some(seeded) = Seeded::start().await? else {
        return Ok(());
    };
    let now = Utc::now().trunc_subsecs(3);
    let t1 = now - ChronoDuration::hours(3);
    let t2 = now - ChronoDuration::hours(2);
    let t3 = now - ChronoDuration::hours(1);

    let (status, first) = seeded.change_status(seeded.operational, Some(t1)).await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    let (status, second) = seeded.change_status(seeded.offline, Some(t2)).await?;
    assert_eq!(status, StatusCode::OK, "{second}");
    let second_id = id_of(&second);

    // Updating the open event to match the preceding status is refused.
    let (status, refused) = seeded
        .api
        .update(
            "monitor-status-timeline",
            &second_id,
            json!({ "monitorStatusId": seeded.operational.to_string() }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(
        message_of(&refused),
        MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE
    );
    assert_eq!(seeded.current_status().await?, seeded.offline);

    // Updating the open event to Degraded succeeds and updates Monitor.currentMonitorStatusId.
    let (status, updated) = seeded
        .api
        .update(
            "monitor-status-timeline",
            &second_id,
            json!({ "monitorStatusId": seeded.degraded.to_string() }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(seeded.current_status().await?, seeded.degraded);

    // Add a third event Offline at t3; updating middle event to match next (Offline) is refused.
    let (status, third) = seeded.change_status(seeded.offline, Some(t3)).await?;
    assert_eq!(status, StatusCode::OK, "{third}");
    let (status, refused_next) = seeded
        .api
        .update(
            "monitor-status-timeline",
            &second_id,
            json!({ "monitorStatusId": seeded.offline.to_string() }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused_next}");
    assert_eq!(
        message_of(&refused_next),
        MONITOR_STATUS_SAME_AS_NEXT_ERROR_MESSAGE
    );
    assert_eq!(seeded.current_status().await?, seeded.offline);
    Ok(())
}
