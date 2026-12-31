//! What incidents declared by hand and maintenance events do to their monitors (#14852): each
//! status change is one on the monitor's status timeline, made through its hooks, so its
//! owners, its feed and channels and its network devices hear of it.

use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::service::{RecordingRealtimeEmitter, RecordingWorkflowEmitter};
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, InteractionProps, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::monitor_status_hooks::register_monitor_status_hooks;
use ou_domain_incidents::hooks::{
    register_model_hooks, register_monitor_pause_hooks, IncidentsHookDeps,
    MONITOR_STATUS_LOCKED_AFTER_START_MESSAGE,
};
use ou_domain_incidents::register_executors;
use ou_jobs::PgJobQueue;
use ou_model_hooks::{
    register_model_hooks as register_base_model_hooks, DashboardUrl, ModelHookDeps,
};
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn table(name: &str) -> TestResult<&'static ou_schema_ir::PgTableDescriptor> {
    find_table(name).ok_or_else(|| format!("missing table {name}").into())
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn id_of(row: &PgRow) -> TestResult<Uuid> {
    let id = row.get("_id").and_then(Value::as_str).ok_or("no _id")?;
    Ok(Uuid::parse_str(id)?)
}

/// A status event, as its row says it.
#[derive(Debug, Clone, PartialEq)]
struct Event {
    status: Uuid,
    cause: Option<String>,
    is_off: bool,
    paused_by: Option<String>,
    is_owner_notified: bool,
    made_by: Option<Uuid>,
}

/// A project whose person declares incidents and runs maintenance on its monitors.
pub(super) struct World {
    _db: ou_testkit::TestPgDatabase,
    pub(super) pool: PgPool,
    pub(super) service: Arc<PgService>,
    /// Where a monitor's status is locked while it changes.
    pub(super) locks: Arc<LocalCacheBackend>,
    workflows: Arc<RecordingWorkflowEmitter>,
    pages: Arc<RecordingRealtimeEmitter>,
    pub(super) project: Uuid,
    person: Uuid,
    pub(super) severity: Uuid,
    incident_resolved: Uuid,
    scheduled: Uuid,
    ongoing: Uuid,
    verifying: Uuid,
    ended: Uuid,
    reviewing: Uuid,
    completed: Uuid,
    pub(super) operational: Uuid,
    pub(super) degraded: Uuid,
    pub(super) down: Uuid,
}

impl World {
    pub(super) async fn start() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let (project, person) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Holds', $2)"#,
        )
        .bind(project)
        .bind(format!("holds-{}", project.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
               VALUES ($1, 1, 'ada@holds.test', 'Ada', $2)"#,
        )
        .bind(person)
        .bind(format!("ada-{}", person.simple()))
        .execute(&pool)
        .await?;
        let state = |table: &'static str, name: &'static str, order: i16, flag: &'static str| {
            let pool = pool.clone();
            async move {
                let id = Uuid::new_v4();
                let (flag_column, flag_value) = if flag.is_empty() {
                    (String::new(), "")
                } else {
                    (format!(r#", "{flag}""#), ", TRUE")
                };
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "{table}"
                         ("_id", "version", "projectId", "name", "slug", "color", "order"{flag_column})
                       VALUES ($1, 1, $2, $3, $4, '#3b82f6', $5{flag_value})"#
                )))
                .bind(id)
                .bind(project)
                .bind(name)
                .bind(format!("s-{}", id.simple()))
                .bind(order)
                .execute(&pool)
                .await?;
                Ok::<Uuid, sqlx::Error>(id)
            }
        };
        state("IncidentState", "Created", 1, "isCreatedState").await?;
        state("IncidentState", "Acknowledged", 2, "isAcknowledgedState").await?;
        let incident_resolved = state("IncidentState", "Resolved", 3, "isResolvedState").await?;
        let maintenance = "ScheduledMaintenanceState";
        let scheduled = state(maintenance, "Scheduled", 1, "isScheduledState").await?;
        let ongoing = state(maintenance, "Ongoing", 2, "isOngoingState").await?;
        let verifying = state(maintenance, "Verifying", 3, "").await?;
        let ended = state(maintenance, "Ended", 4, "isEndedState").await?;
        let reviewing = state(maintenance, "Reviewing", 5, "").await?;
        let completed = state(maintenance, "Completed", 6, "isResolvedState").await?;
        let severity = state("IncidentSeverity", "Sev 1", 1, "").await?;
        let mut statuses = Vec::new();
        for (name, priority, is_up) in [
            ("Operational", 1, true),
            ("Degraded", 2, false),
            ("Down", 3, false),
        ] {
            let status: Uuid = sqlx::query_scalar(
                r#"INSERT INTO "MonitorStatus"
                     ("version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
                   VALUES (1, $1, $2, $3, '#2ab57d', $4, $5) RETURNING "_id""#,
            )
            .bind(project)
            .bind(name)
            .bind(format!("{name}-{}", project.simple()))
            .bind(priority)
            .bind(is_up)
            .fetch_one(&pool)
            .await?;
            statuses.push(status);
        }
        let mut hooks = PgHookRegistry::new();
        let base = ModelHookDeps::default().with_postgres(pool.clone());
        register_base_model_hooks(&mut hooks, &base)?;
        let deps = IncidentsHookDeps::new(false)
            .with_postgres(pool.clone())
            .with_encryption_secret("holds-test-secret");
        register_model_hooks(&mut hooks, &deps)?;
        let locks = Arc::new(LocalCacheBackend::new(1_000));
        register_monitor_status_hooks(
            &mut hooks,
            locks.clone(),
            DashboardUrl::new(false, "localhost"),
        )?;
        register_monitor_pause_hooks(&mut hooks, &pool)?;
        let workflows = Arc::new(RecordingWorkflowEmitter::default());
        let pages = Arc::new(RecordingRealtimeEmitter::default());
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                workflow_emitter: Some(workflows.clone()),
                realtime_emitter: Some(pages.clone()),
                encryption_secret: "holds-test-secret".to_string(),
                ..PgServiceConfig::default()
            },
        );
        Ok(Some(Self {
            _db: db,
            pool,
            service: Arc::new(service),
            locks,
            workflows,
            pages,
            project,
            person,
            severity,
            incident_resolved,
            scheduled,
            ongoing,
            verifying,
            ended,
            reviewing,
            completed,
            operational: statuses[0],
            degraded: statuses[1],
            down: statuses[2],
        }))
    }

    /// The person, with these permissions in the project.
    fn person_with(&self, permissions: &[&str]) -> InteractionProps {
        let project = self.project.to_string();
        let mut props = InteractionProps::for_user(self.person.to_string(), Some(project.clone()));
        props.current_plan = Some(PlanType::Enterprise);
        props.user_tenant_access_permission.insert(
            project,
            UserTenantAccessPermission {
                permissions: permissions
                    .iter()
                    .map(|p| UserPermission::allow(*p))
                    .collect(),
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    pub(super) fn owner(&self) -> InteractionProps {
        self.person_with(&["ProjectOwner"])
    }

    /// A Manual monitor in `status` since an hour ago.
    pub(super) async fn monitor(&self, name: &str, status: Uuid) -> TestResult<Uuid> {
        let monitor: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Monitor"
                 ("version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
               VALUES (1, $1, $2, $3, 'Manual', $4) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(name)
        .bind(format!("m-{}", Uuid::new_v4().simple()))
        .bind(status)
        .fetch_one(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorStatusTimeline"
                 ("version", "projectId", "monitorId", "monitorStatusId", "startsAt", "isOwnerNotified")
               VALUES (1, $1, $2, $3, NOW() - INTERVAL '1 hour', TRUE)"#,
        )
        .bind(self.project)
        .bind(monitor)
        .bind(status)
        .execute(&self.pool)
        .await?;
        Ok(monitor)
    }

    /// Declares an incident by hand on `monitors`, with `more` of it.
    async fn declare(
        &self,
        by: &InteractionProps,
        monitors: &[Uuid],
        more: Value,
    ) -> Result<Uuid, Box<dyn std::error::Error + Send + Sync>> {
        let mut incident = object(json!({
            "projectId": self.project,
            "title": "Checkout is down",
            "incidentSeverityId": self.severity,
            "monitors": monitors.iter().map(|id| json!({ "_id": id })).collect::<Vec<_>>(),
        }));
        incident.extend(object(more));
        let created = self
            .service
            .create_with(table("Incident")?, CreateBy::new(incident, by.clone()))
            .await?;
        id_of(&created.record)
    }

    async fn resolve(&self, incident: Uuid) -> TestResult {
        self.create(
            "IncidentStateTimeline",
            json!({
                "projectId": self.project,
                "incidentId": incident,
                "incidentStateId": self.incident_resolved,
            }),
        )
        .await
        .map(|_| ())
    }

    /// A scheduled event on `monitors` that puts them in `status`.
    async fn event(&self, monitors: &[Uuid], status: Option<Uuid>) -> TestResult<Uuid> {
        let created = self
            .create(
                "ScheduledMaintenance",
                json!({
                    "projectId": self.project,
                    "title": "Database upgrade",
                    "currentScheduledMaintenanceStateId": self.scheduled,
                    "startsAt": Utc::now() + Duration::hours(1),
                    "endsAt": Utc::now() + Duration::hours(2),
                    "monitors": monitors.iter().map(|id| json!({ "_id": id })).collect::<Vec<_>>(),
                    "changeMonitorStatusToId": status,
                }),
            )
            .await?;
        id_of(&created)
    }

    /// Moves an event into a state, as its page does.
    async fn move_event(&self, event: Uuid, state: Uuid) -> TestResult {
        self.create(
            "ScheduledMaintenanceStateTimeline",
            json!({
                "projectId": self.project,
                "scheduledMaintenanceId": event,
                "scheduledMaintenanceStateId": state,
            }),
        )
        .await
        .map(|_| ())
    }

    /// Deletes the state from the event's timeline, as its page does.
    async fn delete_state(&self, event: Uuid, state: Uuid) -> TestResult {
        let id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "ScheduledMaintenanceStateTimeline"
               WHERE "scheduledMaintenanceId" = $1 AND "scheduledMaintenanceStateId" = $2"#,
        )
        .bind(event)
        .bind(state)
        .fetch_one(&self.pool)
        .await?;
        self.delete("ScheduledMaintenanceStateTimeline", id).await
    }

    /// The states of the event's timeline, each with what its subscribers were told of it.
    async fn states_told(&self, event: Uuid) -> TestResult<Vec<(Uuid, Option<String>)>> {
        Ok(sqlx::query_as(
            r#"SELECT "scheduledMaintenanceStateId", "subscriberNotificationStatus"
               FROM "ScheduledMaintenanceStateTimeline"
               WHERE "scheduledMaintenanceId" = $1 AND "deletedAt" IS NULL
               ORDER BY "startsAt""#,
        )
        .bind(event)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Changes a monitor's status, as its page does.
    async fn set_status(&self, monitor: Uuid, status: Uuid) -> TestResult {
        self.create(
            "MonitorStatusTimeline",
            json!({
                "projectId": self.project,
                "monitorId": monitor,
                "monitorStatusId": status,
            }),
        )
        .await
        .map(|_| ())
    }

    async fn create(&self, name: &str, record: Value) -> TestResult<PgRow> {
        let create = CreateBy::new(object(record), self.owner());
        Ok(self.service.create_with(table(name)?, create).await?.record)
    }

    pub(super) async fn update(&self, name: &str, id: Uuid, data: Value) -> Result<(), DbError> {
        let table = find_table(name).ok_or_else(|| DbError::Database(name.to_string()))?;
        let update = UpdateBy::new(
            object(json!({ "_id": id.to_string() })),
            object(data),
            self.owner(),
        );
        self.service.update_by(table, update).await.map(|_| ())
    }

    async fn delete(&self, name: &str, id: Uuid) -> TestResult {
        let delete = DeleteBy::new(object(json!({ "_id": id.to_string() })), self.owner());
        self.service.delete_by(table(name)?, delete).await?;
        Ok(())
    }

    /// While a table has another name, every read of it fails.
    async fn rename_table(&self, from: &str, to: &str) -> TestResult {
        let rename = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
        sqlx::query(sqlx::AssertSqlSafe(rename))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Whether the incident is marked as holding its monitors.
    async fn holds(&self, incident: Uuid) -> TestResult<Option<bool>> {
        Ok(
            sqlx::query_scalar(r#"SELECT "holdsMonitors" FROM "Incident" WHERE "_id" = $1"#)
                .bind(incident)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// Minutes go by after the state changes made so far.
    async fn minutes_go_by(&self) -> TestResult {
        for timeline in ["IncidentStateTimeline", "ScheduledMaintenanceStateTimeline"] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{timeline}" SET "createdAt" = "createdAt" - INTERVAL '5 minutes'"#
            )))
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Runs the job that gives back the monitors nothing pauses, and pauses those of events in
    /// progress, as a server does: how many.
    async fn run_job(&self) -> TestResult<u64> {
        self.run_job_of_its_own("Monitor:GiveBackMonitorsNothingPauses")
            .await
    }

    /// Runs a job that Node did not have, as a server does: how many records it changed.
    async fn run_job_of_its_own(&self, name: &str) -> TestResult<u64> {
        let cache = Arc::new(LocalCacheBackend::new(100));
        let deps = ExecutorDeps::new(self.pool.clone(), self.service.clone(), cache);
        let mut registry = DomainExecutorRegistry::ported_only();
        register_executors(&mut registry, &deps);
        let job = registry
            .extra_jobs()
            .iter()
            .copied()
            .find(|job| job.name == name)
            .ok_or("no such job")?;
        assert!(registry.runs(job));
        let context = WorkerJobContext::new(job.name, job.queue, json!({}), JobDeadline::none());
        let ran = registry.resolve(job).execute(job, &context).await?;
        Ok(ran.records_processed)
    }

    pub(super) async fn status_of(&self, monitor: Uuid) -> TestResult<Uuid> {
        Ok(
            sqlx::query_scalar(
                r#"SELECT "currentMonitorStatusId" FROM "Monitor" WHERE "_id" = $1"#,
            )
            .bind(monitor)
            .fetch_one(&self.pool)
            .await?,
        )
    }

    /// Whether an incident, and whether maintenance, pauses the monitor.
    async fn pauses_of(&self, monitor: Uuid) -> TestResult<(bool, bool)> {
        Ok(sqlx::query_as(
            r#"SELECT COALESCE("disableActiveMonitoringBecauseOfManualIncident", FALSE),
                      COALESCE("disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", FALSE)
               FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(monitor)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The monitor's status events since it was made, the first first.
    async fn events_of(&self, monitor: Uuid) -> TestResult<Vec<Event>> {
        type Row = (
            Uuid,
            Option<String>,
            bool,
            Option<String>,
            bool,
            Option<Uuid>,
        );
        let rows: Vec<Row> = sqlx::query_as(
            r#"SELECT "monitorStatusId", "rootCause", COALESCE("isMonitoringOff", FALSE),
                      "pausedBy", "isOwnerNotified", "createdByUserId"
               FROM "MonitorStatusTimeline"
               WHERE "monitorId" = $1 AND "deletedAt" IS NULL
               ORDER BY "startsAt", "createdAt" OFFSET 1"#,
        )
        .bind(monitor)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(
                |(status, cause, is_off, paused_by, is_owner_notified, made_by)| Event {
                    status,
                    cause,
                    is_off,
                    paused_by,
                    is_owner_notified,
                    made_by,
                },
            )
            .collect())
    }

    async fn last_event(&self, monitor: Uuid) -> TestResult<Event> {
        let events = self.events_of(monitor).await?;
        events
            .last()
            .cloned()
            .ok_or_else(|| "no status event".into())
    }

    /// How many new status events started the workflows that listen for one.
    fn workflow_starts(&self) -> usize {
        let events = self.workflows.events();
        events
            .iter()
            .filter(|event| {
                event.table_name == "MonitorStatusTimeline" && event.trigger == "on-create"
            })
            .count()
    }

    /// The monitors open pages were told of a change to, in its order.
    fn monitors_told(&self) -> Vec<String> {
        let events = self.pages.events();
        events
            .into_iter()
            .filter(|event| event.table_name == "Monitor" && event.event_type == "update")
            .map(|event| event.record_id)
            .collect()
    }

    /// The monitors each waiting follow-up job is about: one a status change made alone has,
    /// and the changes made together share one.
    async fn follow_ups(&self) -> TestResult<Vec<usize>> {
        let payloads: Vec<Value> = sqlx::query_scalar(
            r#"SELECT "payload" FROM "ou_jobs"
               WHERE "idempotency_key" LIKE 'monitor-status-followup%' ORDER BY "id""#,
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(payloads
            .iter()
            .map(|payload| find_list(payload, "monitorStatusTimelineIds").map_or(1, Vec::len))
            .collect())
    }
}

/// The list a payload holds under `key`, wherever in it.
fn find_list<'a>(value: &'a Value, key: &str) -> Option<&'a Vec<Value>> {
    match value {
        Value::Object(fields) => fields
            .get(key)
            .and_then(Value::as_array)
            .or_else(|| fields.values().find_map(|field| find_list(field, key))),
        _ => None,
    }
}

fn says(event: &Event, words: &str) -> bool {
    event
        .cause
        .as_deref()
        .is_some_and(|cause| cause.contains(words))
}

/// An incident declared on two monitors puts each in its status as whoever declared it, with
/// why, tells their owners, pauses both, and is followed up once for both. Resolved, it gives
/// them back to operational the same way.
#[tokio::test]
async fn an_incident_moves_its_monitors_and_gives_them_back() -> TestResult {
    let Some(world) = World::start().await? else {
        return Ok(());
    };
    let monitors = [
        world.monitor("API", world.operational).await?,
        world.monitor("Web", world.operational).await?,
    ];
    let more = json!({ "changeMonitorStatusToId": world.down });
    let incident = world.declare(&world.owner(), &monitors, more).await?;
    for monitor in monitors {
        assert_eq!(world.status_of(monitor).await?, world.down);
        assert_eq!(world.pauses_of(monitor).await?, (true, false));
        let events = world.events_of(monitor).await?;
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(
            says(&events[0], "Status was changed because Incident "),
            "{events:?}"
        );
        assert!(says(&events[0], " was created."), "{events:?}");
        assert_eq!(events[0].made_by, Some(world.person));
        assert!(
            !events[0].is_owner_notified,
            "the owners are still to be told"
        );
        assert!(!events[0].is_off, "a status someone declared counts");
    }
    assert_eq!(world.follow_ups().await?, [2], "one follow-up for both");
    assert_eq!(world.workflow_starts(), 2);

    world.resolve(incident).await?;
    for monitor in monitors {
        assert_eq!(world.status_of(monitor).await?, world.operational);
        assert_eq!(world.pauses_of(monitor).await?, (false, false));
        let last = world.last_event(monitor).await?;
        assert_eq!((last.status, last.is_off), (world.operational, false));
        assert!(!last.is_owner_notified);
    }
    assert_eq!(world.follow_ups().await?, [2, 2]);
    Ok(())
}

/// Whoever reads a monitor reads why its status changed. A private incident says its number there
/// and nothing of its own, also when it has a root cause; another says the root cause it has
/// (#18807).
#[tokio::test]
async fn a_private_incident_says_only_its_number_on_its_monitors() -> TestResult {
    const ROOT_CAUSE: &str = "A customer's card data was read";
    let Some(world) = World::start().await? else {
        return Ok(());
    };
    let log = json!({ "monitorResponse": "example" });
    for (name, is_private, root_cause) in [
        ("API", true, Some(ROOT_CAUSE)),
        ("Web", true, None),
        ("Mail", false, Some(ROOT_CAUSE)),
    ] {
        let monitor = world.monitor(name, world.operational).await?;
        let more = json!({
            "changeMonitorStatusToId": world.down,
            "isPrivate": is_private,
            "rootCause": root_cause,
            "createdStateLog": log,
        });
        // As the check that found it declares one.
        let by = InteractionProps::root();
        let incident = world.declare(&by, &[monitor], more).await?;
        let number: i32 =
            sqlx::query_scalar(r#"SELECT "incidentNumber" FROM "Incident" WHERE "_id" = $1"#)
                .bind(incident)
                .fetch_one(&world.pool)
                .await?;
        let event = world.last_event(monitor).await?;
        assert_eq!(event.status, world.down);
        let kept_log: Option<Value> = sqlx::query_scalar(
            r#"SELECT "statusChangeLog" FROM "MonitorStatusTimeline"
               WHERE "monitorId" = $1 ORDER BY "startsAt" DESC LIMIT 1"#,
        )
        .bind(monitor)
        .fetch_one(&world.pool)
        .await?;
        if is_private {
            let created = format!("Status was changed because Incident #{number} was created.");
            assert_eq!(event.cause, Some(created), "{name}");
            assert_eq!(kept_log, None, "{name}");
        } else {
            assert_eq!(event.cause.as_deref(), root_cause);
            assert_eq!(kept_log.as_ref(), Some(&log));
        }
    }
    Ok(())
}

/// A monitor two incidents hold is in the more severe status, whichever came last, and goes to
/// the other's once that one lets go (#11432).
#[tokio::test]
async fn a_monitor_two_incidents_hold_is_in_the_more_severe_status() -> TestResult {
    let Some(world) = World::start().await? else {
        return Ok(());
    };
    let monitor = world.monitor("API", world.operational).await?;
    let owner = world.owner();
    let major = world
        .declare(
            &owner,
            &[monitor],
            json!({ "changeMonitorStatusToId": world.down }),
        )
        .await?;
    let minor = world
        .declare(
            &owner,
            &[monitor],
            json!({ "changeMonitorStatusToId": world.degraded }),
        )
        .await?;
    assert_eq!(world.status_of(monitor).await?, world.down);
    assert_eq!(world.events_of(monitor).await?.len(), 1);

    world.resolve(major).await?;
    assert_eq!(world.status_of(monitor).await?, world.degraded);
    let last = world.last_event(monitor).await?;
    assert!(
        says(
            &last,
            " is still open, so the monitor is in the status it puts it in."
        ),
        "{last:?}"
    );
    assert!(
        says(&last, &format!("/{}/incidents/{minor})", world.project)),
        "{last:?}"
    );
    assert_eq!(world.pauses_of(monitor).await?, (true, false));

    world.resolve(minor).await?;
    assert_eq!(world.status_of(monitor).await?, world.operational);
    assert_eq!(world.pauses_of(monitor).await?, (false, false));
    Ok(())
}

/// While an incident pauses a monitor without a status for it, its status is only what its
/// last check saw: that time is left out of uptime, and counted again once it resumes
/// (#11141). Nobody is told of either mark.
#[tokio::test]
async fn time_paused_without_a_status_is_left_out_of_uptime() -> TestResult {
    let Some(world) = World::start().await? else {
        return Ok(());
    };
    let monitor = world.monitor("API", world.operational).await?;
    let incident = world.declare(&world.owner(), &[monitor], json!({})).await?;
    let paused = world.last_event(monitor).await?;
    assert_eq!(paused.status, world.operational);
    assert_eq!(
        (paused.is_off, paused.paused_by.as_deref()),
        (true, Some("Incident"))
    );
    assert!(
        says(
            &paused,
            "declared by hand without a status for this monitor"
        ),
        "{paused:?}"
    );
    assert!(paused.is_owner_notified);

    // Maintenance that sets none either joins in: what pauses it is both.
    let event = world.event(&[monitor], None).await?;
    world.move_event(event, world.ongoing).await?;
    let both = world.last_event(monitor).await?;
    assert_eq!(
        both.paused_by.as_deref(),
        Some("IncidentAndScheduledMaintenance")
    );
    world.resolve(incident).await?;
    let maintenance = world.last_event(monitor).await?;
    assert_eq!(
        (maintenance.is_off, maintenance.paused_by.as_deref()),
        (true, Some("ScheduledMaintenance"))
    );
    world.move_event(event, world.ended).await?;
    let resumed = world.last_event(monitor).await?;
    assert_eq!((resumed.is_off, resumed.paused_by), (false, None));
    assert_eq!(
        resumed.cause.as_deref(),
        Some("Monitoring resumed. Uptime, status pages and SLOs count the monitor's time again from here.")
    );
    assert_eq!(
        world.follow_ups().await?,
        [0usize; 0],
        "a mark is followed up by nothing"
    );
    Ok(())
}

/// An event puts its monitors in its status when it starts and gives them back when it ends,
/// once: a monitor that went down since stays down when the event is completed or deleted, and
/// one that never started leaves them alone.
#[tokio::test]
async fn an_event_gives_its_monitors_back_once() -> TestResult {
    let Some(world) = World::start().await? else {
        return Ok(());
    };
    let monitors = [
        world.monitor("API", world.operational).await?,
        world.monitor("Web", world.operational).await?,
    ];
    let event = world.event(&monitors, Some(world.degraded)).await?;
    assert_eq!(world.status_of(monitors[0]).await?, world.operational);
    world.move_event(event, world.ongoing).await?;
    for monitor in monitors {
        assert_eq!(world.status_of(monitor).await?, world.degraded);
        assert_eq!(world.pauses_of(monitor).await?, (false, true));
        let last = world.last_event(monitor).await?;
        assert_eq!(
            last.cause,
            Some(format!("Changed because of maintenance event: {event}"))
        );
        assert_eq!(last.made_by, None, "OneUptime's own");
    }
    assert_eq!(world.follow_ups().await?, [2]);

    // On to a state of the project's own where it is still in progress: no second start.
    world.set_status(monitors[0], world.down).await?;
    world.move_event(event, world.verifying).await?;
    assert_eq!(world.status_of(monitors[0]).await?, world.down);
    assert_eq!(world.pauses_of(monitors[0]).await?, (false, true));

    world.move_event(event, world.ended).await?;
    for monitor in monitors {
        assert_eq!(world.status_of(monitor).await?, world.operational);
        assert_eq!(world.pauses_of(monitor).await?, (false, false));
    }
    world.set_status(monitors[0], world.down).await?;
    world.move_event(event, world.reviewing).await?;
    world.move_event(event, world.completed).await?;
    assert_eq!(
        world.status_of(monitors[0]).await?,
        world.down,
        "it let go of it already"
    );

    let never_started = world.event(&monitors, Some(world.degraded)).await?;
    for id in [event, never_started] {
        let delete = DeleteBy::new(object(json!({ "_id": id.to_string() })), world.owner());
        world
            .service
            .delete_by(table("ScheduledMaintenance")?, delete)
            .await?;
    }
    assert_eq!(world.status_of(monitors[0]).await?, world.down);
    Ok(())
}

/// An event moved from Ongoing straight past Ended, into a state of the project's own, lets go
/// of its monitors; one that went straight there never held them, and leaves their status.
#[tokio::test]
async fn an_event_past_its_end_lets_go_of_the_monitors_it_held() -> TestResult {
    let Some(world) = World::start().await? else {
        return Ok(());
    };
    let monitor = world.monitor("API", world.operational).await?;
    let event = world.event(&[monitor], Some(world.degraded)).await?;
    world.move_event(event, world.verifying).await?;
    assert_eq!(
        world.status_of(monitor).await?,
        world.degraded,
        "it starts in Verifying too"
    );
    assert_eq!(world.pauses_of(monitor).await?, (false, true));
    world.move_event(event, world.reviewing).await?;
    assert_eq!(world.status_of(monitor).await?, world.operational);
    assert_eq!(world.pauses_of(monitor).await?, (false, false));

    world.set_status(monitor, world.down).await?;
    let cancelled = world.event(&[monitor], Some(world.degraded)).await?;
    world.move_event(cancelled, world.reviewing).await?;
    assert_eq!(world.status_of(monitor).await?, world.down);
    Ok(())
}

/// An open incident's monitors follow its edits: one put on it is held, one taken off is given
/// back, and another status moves them all. A status sent back as it is moves none, and one
/// taken away leaves the time out of uptime.
#[tokio::test]
async fn an_incidents_monitors_follow_its_edits() -> TestResult {
    let Some(world) = World::start().await? else {
        return Ok(());
    };
    let (first, second) = (
        world.monitor("API", world.operational).await?,
        world.monitor("Web", world.operational).await?,
    );
    let more = json!({ "changeMonitorStatusToId": world.degraded });
    let incident = world.declare(&world.owner(), &[first], more).await?;
    let listed =
        |monitors: &[Uuid]| -> Value { monitors.iter().map(|id| json!({ "_id": id })).collect() };

    world
        .update(
            "Incident",
            incident,
            json!({ "monitors": listed(&[first, second]) }),
        )
        .await?;
    assert_eq!(world.status_of(second).await?, world.degraded);
    assert_eq!(world.pauses_of(second).await?, (true, false));
    let put_on = world.last_event(second).await?;
    assert!(
        says(&put_on, "Status was changed because Incident "),
        "{put_on:?}"
    );
    assert!(says(&put_on, " was updated."), "{put_on:?}");
    assert_eq!(put_on.made_by, Some(world.person));
    assert_eq!(
        world.events_of(first).await?.len(),
        1,
        "the one on it already is left alone"
    );

    // A save that sends the status back moves nothing a check has seen since.
    world.set_status(first, world.down).await?;
    world
        .update(
            "Incident",
            incident,
            json!({ "changeMonitorStatusToId": world.degraded }),
        )
        .await?;
    assert_eq!(world.status_of(first).await?, world.down);

    world
        .update(
            "Incident",
            incident,
            json!({ "changeMonitorStatusToId": world.down }),
        )
        .await?;
    assert_eq!(world.status_of(second).await?, world.down);

    world
        .update(
            "Incident",
            incident,
            json!({ "monitors": listed(&[first]) }),
        )
        .await?;
    assert_eq!(world.status_of(second).await?, world.operational);
    assert_eq!(world.pauses_of(second).await?, (false, false));
    assert_eq!(world.status_of(first).await?, world.down);

    world
        .update(
            "Incident",
            incident,
            json!({ "changeMonitorStatusToId": null }),
        )
        .await?;
    let left_out = world.last_event(first).await?;
    assert_eq!((left_out.status, left_out.is_off), (world.down, true));

    world
        .update("Incident", incident, json!({ "pauseMonitoring": false }))
        .await?;
    assert_eq!(world.pauses_of(first).await?, (false, false));
    assert!(!world.last_event(first).await?.is_off);

    // Resolved, it does nothing more to a monitor put on it.
    world.resolve(incident).await?;
    world
        .update(
            "Incident",
            incident,
            json!({ "monitors": listed(&[first, second]), "changeMonitorStatusToId": world.down }),
        )
        .await?;
    assert_eq!(world.status_of(second).await?, world.operational);
    Ok(())
}

/// An event in progress holds the monitors an edit puts on it and gives back those one takes
/// off, and the status it puts them in can no longer be changed.
#[tokio::test]
async fn an_events_monitors_follow_its_edits_while_it_is_in_progress() -> TestResult {
    let Some(world) = World::start().await? else {
        return Ok(());
    };
    let (first, second) = (
        world.monitor("API", world.operational).await?,
        world.monitor("Web", world.operational).await?,
    );
    let event = world.event(&[first], Some(world.down)).await?;
    let name = "ScheduledMaintenance";
    // Waiting to start, it holds nothing yet, and its status may still change.
    world
        .update(
            name,
            event,
            json!({ "changeMonitorStatusToId": world.degraded }),
        )
        .await?;
    assert_eq!(world.status_of(first).await?, world.operational);
    world.move_event(event, world.ongoing).await?;
    assert_eq!(world.status_of(first).await?, world.degraded);

    world
        .update(name, event, json!({ "monitors": [{ "_id": second }] }))
        .await?;
    assert_eq!(world.status_of(second).await?, world.degraded);
    assert_eq!(world.pauses_of(second).await?, (false, true));
    assert_eq!(world.status_of(first).await?, world.operational);
    assert_eq!(world.pauses_of(first).await?, (false, false));

    let changed = world
        .update(
            name,
            event,
            json!({ "changeMonitorStatusToId": world.down }),
        )
        .await;
    assert!(
        matches!(&changed, Err(DbError::BadData(message)) if message == MONITOR_STATUS_LOCKED_AFTER_START_MESSAGE),
        "{changed:?}"
    );
    // The status it holds, sent back with the rest of the form, is no change.
    world
        .update(
            name,
            event,
            json!({ "changeMonitorStatusToId": world.degraded, "title": "Upgrade" }),
        )
        .await?;
    Ok(())
}

/// An incident changes its monitors' status with the permissions of whoever declares it: one
/// who may change no monitor's status changes none. What it holds is OneUptime's to keep, so
/// its monitors are still paused when it pauses them.
#[tokio::test]
async fn an_incident_changes_a_status_only_as_its_person_may() -> TestResult {
    let Some(world) = World::start().await? else {
        return Ok(());
    };
    let monitor = world.monitor("API", world.operational).await?;
    let reporter = world.person_with(&["IncidentMember", "MonitorViewer"]);
    let more = json!({ "changeMonitorStatusToId": world.down, "pauseMonitoring": false });
    world.declare(&reporter, &[monitor], more.clone()).await?;
    assert_eq!(world.status_of(monitor).await?, world.operational);
    assert_eq!(world.events_of(monitor).await?, []);

    let responder = world.person_with(&["IncidentMember", "MonitorMember"]);
    world.declare(&responder, &[monitor], more).await?;
    assert_eq!(world.status_of(monitor).await?, world.down);
    Ok(())
}

/// Open pages hear once that an incident or maintenance paused a monitor's checks, and once
/// that they go on; a second incident on a monitor that is paused already tells nobody (#17123).
#[tokio::test]
async fn a_pause_and_its_end_are_told_to_open_pages_once() -> TestResult {
    let Some(world) = World::start().await? else {
        return Ok(());
    };
    let monitor = world.monitor("API", world.operational).await?;
    let told = |times: usize| vec![monitor.to_string(); times];

    let first = world.declare(&world.owner(), &[monitor], json!({})).await?;
    assert_eq!(world.monitors_told(), told(1));
    let second = world.declare(&world.owner(), &[monitor], json!({})).await?;
    world.resolve(first).await?;
    assert_eq!(world.monitors_told(), told(1), "it stayed paused");
    world.resolve(second).await?;
    assert_eq!(world.pauses_of(monitor).await?, (false, false));
    assert_eq!(world.monitors_told(), told(2));

    let event = world.event(&[monitor], None).await?;
    assert_eq!(world.monitors_told(), told(2), "it has not started");
    world.move_event(event, world.ongoing).await?;
    assert_eq!(world.monitors_told(), told(3));
    world.move_event(event, world.ended).await?;
    assert_eq!(world.pauses_of(monitor).await?, (false, false));
    assert_eq!(world.monitors_told(), told(4));
    Ok(())
}

/// Keep monitoring during incidents, switched on a monitor an incident holds, resumes or pauses
/// it at once; and monitoring turned back on while one pauses it is marked as paused again.
#[tokio::test]
async fn a_monitors_own_switches_take_effect_at_once() -> TestResult {
    let Some(world) = World::start().await? else {
        return Ok(());
    };
    let monitor = world.monitor("API", world.operational).await?;
    world.declare(&world.owner(), &[monitor], json!({})).await?;
    assert_eq!(world.pauses_of(monitor).await?, (true, false));
    for (keeps, is_paused) in [(true, false), (false, true)] {
        let data = json!({ "keepMonitoringDuringIncidents": keeps });
        world.update("Monitor", monitor, data).await?;
        assert_eq!(world.pauses_of(monitor).await?, (is_paused, false));
        assert_eq!(world.last_event(monitor).await?.is_off, is_paused);
    }
    for is_off in [true, false] {
        let data = json!({ "disableActiveMonitoring": is_off });
        world.update("Monitor", monitor, data).await?;
    }
    let last = world.last_event(monitor).await?;
    assert_eq!(
        (last.is_off, last.paused_by.as_deref()),
        (true, Some("Incident"))
    );
    Ok(())
}

/// A time the incident was declared at in the past starts its monitors' status then.
#[tokio::test]
async fn a_status_starts_when_the_incident_was_declared() -> TestResult {
    let Some(world) = World::start().await? else {
        return Ok(());
    };
    let monitor = world.monitor("API", world.operational).await?;
    let declared_at = Utc::now() - Duration::minutes(20);
    let more = json!({ "changeMonitorStatusToId": world.down, "declaredAt": declared_at });
    world.declare(&world.owner(), &[monitor], more).await?;
    let starts: Vec<Option<DateTime<Utc>>> = sqlx::query_scalar(
        r#"SELECT "startsAt" FROM "MonitorStatusTimeline" WHERE "monitorId" = $1
           ORDER BY "startsAt" DESC LIMIT 1"#,
    )
    .bind(monitor)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(
        starts
            .first()
            .copied()
            .flatten()
            .map(|at| at.timestamp_millis()),
        Some(declared_at.timestamp_millis())
    );
    let followed_up: BTreeSet<usize> = world.follow_ups().await?.into_iter().collect();
    assert_eq!(followed_up, BTreeSet::from([1]));
    Ok(())
}

/// A read fails while two incidents are resolved, so their monitors stay paused. The incidents
/// hold them still: the next resolve of one gives its monitor back, and the delete of the other
/// (#17520).
#[tokio::test]
async fn monitors_a_resolve_left_paused_are_given_back_by_the_next_or_by_a_delete() -> TestResult {
    let Some(world) = World::start().await? else {
        return Ok(());
    };
    let monitors = [
        world.monitor("API", world.operational).await?,
        world.monitor("Web", world.operational).await?,
    ];
    let more = json!({ "changeMonitorStatusToId": world.down });
    let owner = world.owner();
    let reopened = world.declare(&owner, &monitors[..1], more.clone()).await?;
    let deleted = world.declare(&owner, &monitors[1..], more).await?;
    world
        .rename_table("ScheduledMaintenanceState", "Away")
        .await?;
    world.resolve(reopened).await?;
    world.resolve(deleted).await?;
    world
        .rename_table("Away", "ScheduledMaintenanceState")
        .await?;
    for monitor in monitors {
        assert_eq!(world.status_of(monitor).await?, world.down);
        assert_eq!(world.pauses_of(monitor).await?, (true, false));
    }

    // An incident is opened again by taking its resolve off its timeline.
    let resolve: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "IncidentStateTimeline"
           WHERE "incidentId" = $1 AND "incidentStateId" = $2"#,
    )
    .bind(reopened)
    .bind(world.incident_resolved)
    .fetch_one(&world.pool)
    .await?;
    world.delete("IncidentStateTimeline", resolve).await?;
    world.resolve(reopened).await?;
    world.delete("Incident", deleted).await?;
    for monitor in monitors {
        assert_eq!(world.status_of(monitor).await?, world.operational);
        assert_eq!(world.pauses_of(monitor).await?, (false, false));
    }
    assert_eq!(world.holds(reopened).await?, Some(false));
    Ok(())
}

/// The server stops right after the states of an incident and of a maintenance event were
/// saved, so nothing gives their monitors back. A job does some minutes later, once, and leaves
/// those alone that something pauses (#17520).
#[tokio::test]
async fn a_job_gives_back_the_monitors_nothing_pauses() -> TestResult {
    let Some(world) = World::start().await? else {
        return Ok(());
    };
    let left_by_incident = world.monitor("API", world.operational).await?;
    let left_by_event = world.monitor("Cluster", world.operational).await?;
    let in_open_incident = world.monitor("Web", world.operational).await?;
    let in_maintenance = world.monitor("Database", world.operational).await?;
    let more = json!({ "changeMonitorStatusToId": world.down });
    let owner = world.owner();
    let both = [left_by_incident, in_open_incident];
    let incident = world.declare(&owner, &both, more.clone()).await?;
    world.declare(&owner, &both[1..], more).await?;
    let degraded = Some(world.degraded);
    let event = world.event(&[left_by_event], degraded).await?;
    world.move_event(event, world.ongoing).await?;
    // Still in progress, in a state of the project's own.
    let going_on = world.event(&[in_maintenance], degraded).await?;
    world.move_event(going_on, world.verifying).await?;
    for (saved, record, state) in [
        (
            r#"UPDATE "Incident" SET "currentIncidentStateId" = $2 WHERE "_id" = $1"#,
            incident,
            world.incident_resolved,
        ),
        (
            r#"UPDATE "ScheduledMaintenance"
               SET "currentScheduledMaintenanceStateId" = $2 WHERE "_id" = $1"#,
            event,
            world.ended,
        ),
    ] {
        sqlx::query(saved)
            .bind(record)
            .bind(state)
            .execute(&world.pool)
            .await?;
    }

    let too_soon = "what the last change does to the monitors may still be under way";
    assert_eq!(world.run_job().await?, 0, "{too_soon}");
    assert_eq!(world.pauses_of(left_by_incident).await?, (true, false));
    assert_eq!(world.pauses_of(left_by_event).await?, (false, true));

    world.minutes_go_by().await?;
    assert_eq!(world.run_job().await?, 2);
    for monitor in [left_by_incident, left_by_event] {
        assert_eq!(world.status_of(monitor).await?, world.operational);
        assert_eq!(world.pauses_of(monitor).await?, (false, false));
    }
    assert_eq!(world.status_of(in_open_incident).await?, world.down);
    assert_eq!(world.pauses_of(in_open_incident).await?, (true, false));
    assert_eq!(world.status_of(in_maintenance).await?, world.degraded);
    assert_eq!(world.pauses_of(in_maintenance).await?, (false, true));

    // The incident holds nothing from here: what a check finds later is left as it is.
    assert_eq!(world.holds(incident).await?, Some(false));
    world.set_status(left_by_incident, world.down).await?;
    assert_eq!(world.run_job().await?, 0);
    world.delete("Incident", incident).await?;
    assert_eq!(world.status_of(left_by_incident).await?, world.down);
    Ok(())
}

/// One of an incident's three monitors cannot be given back when it is resolved. The two others
/// are, for good, and the job gives the one back later (#17520).
#[tokio::test]
async fn a_monitor_that_cannot_be_given_back_holds_no_other_up() -> TestResult {
    let Some(world) = World::start().await? else {
        return Ok(());
    };
    let [first, second, third] = [
        world.monitor("API", world.operational).await?,
        world.monitor("Web", world.operational).await?,
        world.monitor("Mail", world.operational).await?,
    ];
    let more = json!({ "changeMonitorStatusToId": world.down });
    let owner = world.owner();
    let incident = world.declare(&owner, &[first, second, third], more).await?;
    for statement in [
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql
         AS $$ BEGIN RAISE EXCEPTION 'this row cannot be written'; END $$"
            .to_string(),
        format!(
            r#"CREATE TRIGGER refuse BEFORE UPDATE ON "Monitor"
               FOR EACH ROW WHEN (OLD."_id" = '{second}') EXECUTE FUNCTION refuse()"#
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&world.pool)
            .await?;
    }
    world.resolve(incident).await?;
    for monitor in [first, third] {
        assert_eq!(world.status_of(monitor).await?, world.operational);
        assert_eq!(world.pauses_of(monitor).await?, (false, false));
    }
    assert_eq!(world.pauses_of(second).await?, (true, false));
    assert_eq!(world.holds(incident).await?, Some(false));

    world.set_status(first, world.down).await?;
    world.minutes_go_by().await?;
    assert_eq!(world.run_job().await?, 0, "it still cannot be written");
    sqlx::query(r#"DROP TRIGGER refuse ON "Monitor""#)
        .execute(&world.pool)
        .await?;
    assert_eq!(world.run_job().await?, 1);
    assert_eq!(world.status_of(second).await?, world.operational);
    assert_eq!(world.pauses_of(second).await?, (false, false));
    assert_eq!(world.status_of(first).await?, world.down);
    Ok(())
}

/// A read fails as a maintenance event ends: its monitor stays paused until the job gives it
/// back (#17520).
#[tokio::test]
async fn a_monitor_an_event_left_paused_is_given_back_by_the_job() -> TestResult {
    let Some(world) = World::start().await? else {
        return Ok(());
    };
    let monitor = world.monitor("API", world.operational).await?;
    let event = world.event(&[monitor], Some(world.degraded)).await?;
    world.move_event(event, world.ongoing).await?;
    world.rename_table("IncidentState", "Away").await?;
    world.move_event(event, world.ended).await?;
    world.rename_table("Away", "IncidentState").await?;
    assert_eq!(world.status_of(monitor).await?, world.degraded);
    assert_eq!(world.pauses_of(monitor).await?, (false, true));

    world.minutes_go_by().await?;
    assert_eq!(world.run_job().await?, 1);
    assert_eq!(world.status_of(monitor).await?, world.operational);
    assert_eq!(world.pauses_of(monitor).await?, (false, false));
    Ok(())
}

/// An event is ended by mistake, and its state is put right by deleting that one: its monitors are
/// paused again, in its status, but one taken off it meanwhile, and none leaves a more severe status
/// that something else holds it in. Its subscribers are told nothing (#18590).
#[tokio::test]
async fn an_event_whose_end_is_deleted_holds_its_monitors_again() -> TestResult {
    let world = ou_testkit::or_skip!(World::start().await?);
    let [api, web, database, mail] = [
        world.monitor("API", world.operational).await?,
        world.monitor("Web", world.operational).await?,
        world.monitor("Database", world.operational).await?,
        world.monitor("Mail", world.operational).await?,
    ];
    let event = world
        .event(&[api, web, database, mail], Some(world.degraded))
        .await?;
    let other = world.event(&[database], Some(world.down)).await?;
    let more = json!({ "changeMonitorStatusToId": world.down });
    world.declare(&world.owner(), &[mail], more).await?;
    world.move_event(event, world.ongoing).await?;
    world.move_event(other, world.ongoing).await?;
    sqlx::query(
        r#"UPDATE "ScheduledMaintenanceStateTimeline" SET "subscriberNotificationStatus" = 'Success'
           WHERE "scheduledMaintenanceId" = $1"#,
    )
    .bind(event)
    .execute(&world.pool)
    .await?;
    let told = world.states_told(event).await?;

    world.move_event(event, world.ended).await?;
    assert_eq!(world.pauses_of(api).await?, (false, false));
    assert_eq!(world.status_of(api).await?, world.operational);
    let without_web = [api, database, mail].map(|id| json!({ "_id": id }));
    let name = "ScheduledMaintenance";
    let monitors = json!({ "monitors": without_web });
    world.update(name, event, monitors).await?;
    // A check sees what the work does.
    world.set_status(api, world.down).await?;

    world.delete_state(event, world.ended).await?;
    assert_eq!(world.pauses_of(api).await?, (false, true));
    assert_eq!(world.status_of(api).await?, world.degraded);
    let cause = format!("Changed because of maintenance event: {event}");
    assert_eq!(world.last_event(api).await?.cause, Some(cause));
    assert_eq!(world.pauses_of(web).await?, (false, false));
    assert_eq!(world.status_of(web).await?, world.operational);
    assert_eq!(world.pauses_of(database).await?, (false, true));
    assert_eq!(world.status_of(database).await?, world.down);
    assert_eq!(world.pauses_of(mail).await?, (true, true));
    assert_eq!(world.status_of(mail).await?, world.down);
    assert_eq!(world.states_told(event).await?, told);

    // In progress all along, it leaves a monitor in the status that somebody gave it.
    world.move_event(event, world.verifying).await?;
    world.set_status(api, world.down).await?;
    world.delete_state(event, world.verifying).await?;
    assert_eq!(world.pauses_of(api).await?, (false, true));
    assert_eq!(world.status_of(api).await?, world.down);

    world.move_event(event, world.ended).await?;
    assert_eq!(world.pauses_of(api).await?, (false, false));
    assert_eq!(world.status_of(api).await?, world.operational);
    Ok(())
}

/// The time of a monitor whose event sets no status is left out of uptime again once the event goes
/// on. One of an event that is over, before a state is deleted and after it, is left alone (#18590).
#[tokio::test]
async fn a_deleted_state_moves_monitors_only_when_the_event_goes_on() -> TestResult {
    let world = ou_testkit::or_skip!(World::start().await?);
    let monitor = world.monitor("API", world.operational).await?;
    let event = world.event(&[monitor], None).await?;
    for state in [world.ongoing, world.ended, world.completed] {
        world.move_event(event, state).await?;
    }
    world.set_status(monitor, world.down).await?;
    let events = world.events_of(monitor).await?;

    world.delete_state(event, world.completed).await?;
    assert_eq!(world.events_of(monitor).await?, events);
    assert_eq!(world.pauses_of(monitor).await?, (false, false));

    world.delete_state(event, world.ended).await?;
    assert_eq!(world.pauses_of(monitor).await?, (false, true));
    let last = world.last_event(monitor).await?;
    assert_eq!(last.status, world.down);
    assert!(last.is_off, "{last:?}");
    assert_eq!(last.paused_by.as_deref(), Some("ScheduledMaintenance"));
    Ok(())
}

/// A read fails as one event starts, and the server stops right after another one was started: a
/// job holds their monitors some minutes later, as their starts would have. It leaves those of
/// events that wait or are over, and one that was taken off its event (#18590).
#[tokio::test]
async fn a_job_pauses_the_monitors_of_an_event_in_progress() -> TestResult {
    let world = ou_testkit::or_skip!(World::start().await?);
    let [api, web, database, over, waiting] = [
        world.monitor("API", world.operational).await?,
        world.monitor("Web", world.operational).await?,
        world.monitor("Database", world.operational).await?,
        world.monitor("Mail", world.operational).await?,
        world.monitor("Search", world.operational).await?,
    ];
    let degraded = Some(world.degraded);
    let failed = world.event(&[api, web], degraded).await?;
    world.rename_table("IncidentState", "Away").await?;
    world.move_event(failed, world.ongoing).await?;
    world.rename_table("Away", "IncidentState").await?;
    let stopped = world.event(&[database], None).await?;
    let finished = world.event(&[over], degraded).await?;
    world.event(&[waiting], degraded).await?;
    // The project's own states: an event in the first is in progress, one in the other is over.
    for (event, state) in [
        (stopped, world.verifying),
        (finished, world.ongoing),
        (finished, world.reviewing),
    ] {
        sqlx::query(
            r#"WITH line AS (
                 INSERT INTO "ScheduledMaintenanceStateTimeline"
                   ("version", "projectId", "scheduledMaintenanceId",
                    "scheduledMaintenanceStateId", "startsAt")
                 VALUES (1, $1, $2, $3, clock_timestamp()))
               UPDATE "ScheduledMaintenance"
               SET "currentScheduledMaintenanceStateId" = $3 WHERE "_id" = $2"#,
        )
        .bind(world.project)
        .bind(event)
        .bind(state)
        .execute(&world.pool)
        .await?;
    }
    let monitors = json!({ "monitors": [{ "_id": api }] });
    world
        .update("ScheduledMaintenance", failed, monitors)
        .await?;

    let too_soon = "their starts may still be at it";
    assert_eq!(world.run_job().await?, 0, "{too_soon}");
    for monitor in [api, web, database, over, waiting] {
        assert_eq!(world.pauses_of(monitor).await?, (false, false));
    }

    world.minutes_go_by().await?;
    assert_eq!(world.run_job().await?, 2);
    assert_eq!(world.pauses_of(api).await?, (false, true));
    assert_eq!(world.status_of(api).await?, world.degraded);
    assert_eq!(world.pauses_of(database).await?, (false, true));
    let last = world.last_event(database).await?;
    assert!(last.is_off, "{last:?}");
    assert_eq!(last.paused_by.as_deref(), Some("ScheduledMaintenance"));
    for monitor in [web, over, waiting] {
        assert_eq!(world.pauses_of(monitor).await?, (false, false));
        assert_eq!(world.status_of(monitor).await?, world.operational);
    }
    assert_eq!(world.run_job().await?, 0);
    Ok(())
}

/// An incident that is open while its timeline says "Resolved", as an earlier version left it when
/// PostgreSQL failed in the middle of the change (#17760). The job resolves it, and its monitor is
/// checked again.
#[tokio::test]
async fn a_monitor_is_checked_again_once_its_incident_follows_its_timeline() -> TestResult {
    let world = ou_testkit::or_skip!(World::start().await?);
    let monitor = world.monitor("Shop", world.operational).await?;
    let more = json!({ "changeMonitorStatusToId": world.down });
    let incident = world.declare(&world.owner(), &[monitor], more).await?;
    sqlx::query(
        r#"INSERT INTO "IncidentStateTimeline"
             ("version", "projectId", "incidentId", "incidentStateId", "startsAt")
           VALUES (1, $1, $2, $3, now())"#,
    )
    .bind(world.project)
    .bind(incident)
    .bind(world.incident_resolved)
    .execute(&world.pool)
    .await?;
    world.minutes_go_by().await?;
    sqlx::query(r#"UPDATE "Incident" SET "updatedAt" = now() - INTERVAL '5 minutes'"#)
        .execute(&world.pool)
        .await?;
    assert_eq!(world.pauses_of(monitor).await?, (true, false));
    assert_eq!(world.status_of(monitor).await?, world.down);

    let put_right = "Incident:KeepCurrentStateConsistent";
    assert_eq!(world.run_job_of_its_own(put_right).await?, 1);
    assert_eq!(world.pauses_of(monitor).await?, (false, false));
    assert_eq!(world.status_of(monitor).await?, world.operational);
    assert_eq!(world.holds(incident).await?, Some(false));
    Ok(())
}

/// Issue #22009: a network site's health counts the monitors at the site, but those that planned
/// work holds, so it is worked out again when an event holds one and when it gives it back.
#[tokio::test]
async fn the_site_of_a_monitor_is_rolled_up_when_maintenance_holds_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::start().await?);
    let monitor = world.monitor("Till server", world.operational).await?;
    let site: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkSite" ("version", "projectId", "name", "slug", "nextRollupDueAt")
           VALUES (1, $1, 'Store 1', 'store-1', now() + interval '1 year') RETURNING "_id""#,
    )
    .bind(world.project)
    .fetch_one(&world.pool)
    .await?;
    sqlx::query(r#"UPDATE "Monitor" SET "siteId" = $1 WHERE "_id" = $2"#)
        .bind(site)
        .bind(monitor)
        .execute(&world.pool)
        .await?;
    // Whether the site is due, and due a year from now again afterwards.
    let is_due = || async {
        let due = sqlx::query(
            r#"UPDATE "NetworkSite" SET "nextRollupDueAt" = now() + interval '1 year'
               WHERE "nextRollupDueAt" <= now()"#,
        )
        .execute(&world.pool)
        .await?;
        Ok::<bool, sqlx::Error>(due.rows_affected() == 1)
    };

    world.set_status(monitor, world.down).await?;
    assert!(is_due().await?, "its status changed");
    let event = world.event(&[monitor], None).await?;
    assert!(!is_due().await?, "the work is only planned");
    world.move_event(event, world.ongoing).await?;
    assert_eq!(world.pauses_of(monitor).await?, (false, true));
    assert!(is_due().await?, "the event holds the monitor");
    world.move_event(event, world.completed).await?;
    assert_eq!(world.pauses_of(monitor).await?, (false, false));
    assert!(is_due().await?, "the event gave it back");

    // An incident somebody declared holds its checks, not what its status says.
    world.declare(&world.owner(), &[monitor], json!({})).await?;
    assert_eq!(world.pauses_of(monitor).await?, (true, false));
    assert!(!is_due().await?, "an incident without a status of its own");
    Ok(())
}
