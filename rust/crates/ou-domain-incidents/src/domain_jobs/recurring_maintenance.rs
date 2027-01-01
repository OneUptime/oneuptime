//! Recurring scheduled maintenance event generation from templates.

use super::*;
use crate::maintenance_schedule::MaintenanceEventTimes;
use ou_db_pg::hooks::create_limit::CreateLimit;
use ou_db_pg::{DbError, PostgresErrorTranslator};
use ou_runtime::faults::caught;
use ou_runtime::job_failures::one_failed;
use sqlx::postgres::PgRow;
use sqlx::PgConnection;

// ============================================================================
// 5. ScheduledMaintenance:ScheduleRecurringEvents (`#14420` Finding 1)
// ============================================================================

/// Relation mapping from `ScheduledMaintenanceTemplate*` join table to `ScheduledMaintenance`
/// `PgService` M2M field name, filtered to live rows belonging to the template's `projectId`.
const TEMPLATE_RELATIONS: [(&str, &str, &str, &str); 19] = [
    (
        "ScheduledMaintenanceTemplateMonitor",
        "monitorId",
        "Monitor",
        "monitors",
    ),
    (
        "ScheduledMaintenanceTemplateStatusPage",
        "statusPageId",
        "StatusPage",
        "statusPages",
    ),
    (
        "ScheduledMaintenanceTemplateLabel",
        "labelId",
        "Label",
        "labels",
    ),
    (
        "ScheduledMaintenanceTemplateHost",
        "hostId",
        "Host",
        "hosts",
    ),
    (
        "ScheduledMaintenanceTemplateKubernetesCluster",
        "kubernetesClusterId",
        "KubernetesCluster",
        "kubernetesClusters",
    ),
    (
        "ScheduledMaintenanceTemplateDockerHost",
        "dockerHostId",
        "DockerHost",
        "dockerHosts",
    ),
    (
        "ScheduledMaintenanceTemplatePodmanHost",
        "podmanHostId",
        "PodmanHost",
        "podmanHosts",
    ),
    (
        "ScheduledMaintenanceTemplateService",
        "serviceId",
        "Service",
        "services",
    ),
    (
        "ScheduledMaintenanceTemplateCephCluster",
        "cephClusterId",
        "CephCluster",
        "cephClusters",
    ),
    (
        "ScheduledMaintenanceTemplateCloudResource",
        "cloudResourceId",
        "CloudResource",
        "cloudResources",
    ),
    (
        "ScheduledMaintenanceTemplateDatabaseServer",
        "databaseServerId",
        "DatabaseServer",
        "databaseServers",
    ),
    (
        "ScheduledMaintenanceTemplateDockerSwarmCluster",
        "dockerSwarmClusterId",
        "DockerSwarmCluster",
        "dockerSwarmClusters",
    ),
    (
        "ScheduledMaintenanceTemplateIoTFleet",
        "iotFleetId",
        "IoTFleet",
        "iotFleets",
    ),
    (
        "ScheduledMaintenanceTemplateNetworkSite",
        "networkSiteId",
        "NetworkSite",
        "networkSites",
    ),
    (
        "ScheduledMaintenanceTemplateOpenStackCloud",
        "openStackCloudId",
        "OpenStackCloud",
        "openStackClouds",
    ),
    (
        "ScheduledMaintenanceTemplateProxmoxCluster",
        "proxmoxClusterId",
        "ProxmoxCluster",
        "proxmoxClusters",
    ),
    (
        "ScheduledMaintenanceTemplateStorageArray",
        "storageArrayId",
        "StorageArray",
        "storageArrays",
    ),
    (
        "ScheduledMaintenanceTemplateVMwareVCenter",
        "vmwareVCenterId",
        "VMwareVCenter",
        "vmwareVCenters",
    ),
    (
        "ScheduledMaintenanceTemplateXcpNgPool",
        "xcpNgPoolId",
        "XcpNgPool",
        "xcpNgPools",
    ),
];

const TEMPLATE: &str = "ScheduledMaintenanceTemplate";

/// What a create is refused with whose template moved on before it was written.
const NOT_DUE_ANY_MORE: &str = "The template does not wait for this event any more: it is created already, or the template was changed.";

/// Moves a template on to its next event in the transaction that writes the event it waits for.
/// Both are written or neither is, whatever ends the create, and of two servers one creates the
/// event.
#[derive(Debug)]
struct MoveOn {
    template_id: Uuid,
    /// The time the template holds while it waits for the event.
    due_at: DateTime<Utc>,
    next_event_at: Option<DateTime<Utc>>,
    lock_key: String,
}

impl MoveOn {
    /// Answers whether the template waited for the event still.
    async fn write(&self, connection: &mut PgConnection) -> Result<bool, DbError> {
        let written = sqlx::query(
            r#"UPDATE "ScheduledMaintenanceTemplate"
               SET "scheduleNextEventAt" = $3,
                   "updatedAt" = NOW()
               WHERE "_id" = $1
                 AND "scheduleNextEventAt" = $2
                 AND "isRecurringEvent" IS TRUE
                 AND "deletedAt" IS NULL"#,
        )
        .bind(self.template_id)
        .bind(self.due_at)
        .bind(self.next_event_at)
        .execute(connection)
        .await
        .map_err(|error| PostgresErrorTranslator::translate_sqlx(&error, Some(TEMPLATE)))?;
        Ok(written.rows_affected() > 0)
    }
}

#[async_trait]
impl CreateLimit for MoveOn {
    fn lock_key(&self) -> &str {
        &self.lock_key
    }

    async fn check(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        if self.write(connection).await? {
            return Ok(());
        }
        Err(DbError::BadData(NOT_DUE_ANY_MORE.to_string()))
    }
}

/// Creates the `ScheduledMaintenance` events that recurring templates are due for, through
/// `deps.service.create_with` so that hooks, rules, timelines and reminders run. A template whose
/// event cannot be created stays due, so the next run tries again, for as long as the event's
/// work is not over. The templates of every other project go on, whatever it ends with: a panic
/// too.
pub async fn schedule_recurring_maintenance_events(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    let now = Utc::now();
    let mut after_id: Option<Uuid> = None;
    let mut created = 0u64;

    while !deadline.has_passed() {
        let templates = sqlx::query(
            r#"SELECT "_id", "projectId", "title", "description", "changeMonitorStatusToId",
                      "shouldStatusPageSubscribersBeNotifiedOnEventCreated",
                      "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing",
                      "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded",
                      "customFields", "recurringInterval",
                      "firstEventScheduledAt", "firstEventStartsAt", "firstEventEndsAt",
                      "scheduleNextEventAt", "sendSubscriberNotificationsOnBeforeTheEvent",
                      "timezone"
               FROM "ScheduledMaintenanceTemplate"
               WHERE "deletedAt" IS NULL
                 AND COALESCE("isRecurringEvent", FALSE) = TRUE
                 AND "scheduleNextEventAt" IS NOT NULL
                 AND "scheduleNextEventAt" <= $1
                 AND ($2::uuid IS NULL OR "_id" > $2)
               ORDER BY "_id" ASC
               LIMIT $3"#,
        )
        .bind(now)
        .bind(after_id)
        .bind(PAGE_SIZE)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;

        for row in &templates {
            if deadline.has_passed() {
                break;
            }
            let template_id: Uuid = row.try_get("_id").map_err(failed)?;
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            after_id = Some(template_id);
            let template = DueTemplate {
                row,
                template_id,
                project_id,
            };
            let ended = caught(template.create_events(deps, now, deadline, &mut created)).await;
            if let Err(error) = ended.unwrap_or_else(|panicked| Err(panicked.with_place())) {
                tracing::error!(
                    %template_id,
                    %project_id,
                    %error,
                    "The event that a recurring maintenance template is due for could not be created; the next run tries again"
                );
                one_failed("recurring maintenance templates", &error);
            }
        }

        if i64::try_from(templates.len()).unwrap_or(0) < PAGE_SIZE {
            break;
        }
    }

    Ok(created)
}

/// A recurring template whose next time has come.
struct DueTemplate<'a> {
    row: &'a PgRow,
    template_id: Uuid,
    project_id: Uuid,
}

impl DueTemplate<'_> {
    /// Creates the events the template is due for at `now` and whose work is not over, the first
    /// first, and counts them in `created`.
    async fn create_events(
        &self,
        deps: &ExecutorDeps,
        now: DateTime<Utc>,
        deadline: &JobDeadline,
        created: &mut u64,
    ) -> Result<(), String> {
        let events = find_table("ScheduledMaintenance").ok_or("no table for events")?;
        let schedule = self
            .schedule()
            .ok_or("the times or the interval of its schedule cannot be read")?;
        let mut waits_for: Option<DateTime<Utc>> = self
            .row
            .try_get("scheduleNextEventAt")
            .map_err(|error| error.to_string())?;

        while let Some(due_at) = waits_for.filter(|at| *at <= now) {
            if deadline.has_passed() {
                break;
            }
            let due = schedule.due_event(due_at, now);
            let move_on = MoveOn {
                template_id: self.template_id,
                due_at,
                next_event_at: due.next_event_at,
                lock_key: format!("maintenance-template:{}", self.template_id),
            };
            if let Some(times) = due.event {
                let mut event = self.event_at(deps, &times).await?;
                event.limits.push(Arc::new(move_on));
                match deps.service.create_with(events, event).await {
                    Ok(_) => *created = created.saturating_add(1),
                    // Another server is at it, or somebody changed the template: no failure.
                    Err(DbError::BadData(why)) if why == NOT_DUE_ANY_MORE => return Ok(()),
                    Err(error) => return Err(error.to_string()),
                }
            } else {
                let mut connection = deps.pool.acquire().await.map_err(|e| e.to_string())?;
                let has_moved = move_on.write(&mut connection).await;
                if !has_moved.map_err(|error| error.to_string())? {
                    return Ok(());
                }
            }
            deps.service
                .announce_update(TEMPLATE, &[self.template_id], &["scheduleNextEventAt"])
                .await;
            waits_for = due.next_event_at;
        }
        Ok(())
    }

    fn schedule(&self) -> Option<MaintenanceTemplateSchedule> {
        let time = |column: &str| self.column::<DateTime<Utc>>(column);
        MaintenanceTemplateSchedule::from_fields(
            time("firstEventScheduledAt")?,
            time("firstEventStartsAt")?,
            time("firstEventEndsAt")?,
            self.column::<Value>("recurringInterval").as_ref(),
            self.column::<String>("timezone").as_deref(),
        )
    }

    fn column<T>(&self, column: &str) -> Option<T>
    where
        T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
    {
        self.row.try_get::<Option<T>, _>(column).ok().flatten()
    }

    /// The event at `times`, with what the template holds for it that is still there: its
    /// relations and its owners.
    async fn event_at(
        &self,
        deps: &ExecutorDeps,
        times: &MaintenanceEventTimes,
    ) -> Result<CreateBy, String> {
        let title = self
            .column::<String>("title")
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| "Scheduled Maintenance".to_string());
        // An event that ends before it starts is refused, and a template may have been saved
        // with such hours: its events are over as they start.
        let ends_at = times.ends_at.max(times.starts_at);
        let mut data = Map::from_iter([
            ("projectId".to_string(), json!(self.project_id)),
            ("title".to_string(), json!(title)),
            ("startsAt".to_string(), json!(times.starts_at.to_rfc3339())),
            ("endsAt".to_string(), json!(ends_at.to_rfc3339())),
        ]);
        if let Some(description) = self.column::<String>("description") {
            data.insert("description".to_string(), json!(description));
        }
        for told in [
            "shouldStatusPageSubscribersBeNotifiedOnEventCreated",
            "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing",
            "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded",
        ] {
            let is_told: bool = self.row.try_get(told).unwrap_or(true);
            data.insert(told.to_string(), json!(is_told));
        }
        for settings in [
            "customFields",
            "sendSubscriberNotificationsOnBeforeTheEvent",
        ] {
            if let Some(settings_of_template) = self.column::<Value>(settings) {
                data.insert(settings.to_string(), settings_of_template);
            }
        }
        if let Some(status_id) = self.column::<Uuid>("changeMonitorStatusToId") {
            let is_there: bool = sqlx::query_scalar(
                r#"SELECT EXISTS(
                       SELECT 1 FROM "MonitorStatus"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                   )"#,
            )
            .bind(status_id)
            .bind(self.project_id)
            .fetch_one(&deps.pool)
            .await
            .map_err(|error| error.to_string())?;
            if is_there {
                data.insert("changeMonitorStatusToId".to_string(), json!(status_id));
            }
        }
        for (join_table, column, table, list) in TEMPLATE_RELATIONS {
            let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT j."{column}"
                   FROM "{join_table}" j
                   JOIN "{table}" t
                     ON t."_id" = j."{column}"
                    AND t."projectId" = $2
                    AND t."deletedAt" IS NULL
                   WHERE j."scheduledMaintenanceTemplateId" = $1"#
            )))
            .bind(self.template_id)
            .bind(self.project_id)
            .fetch_all(&deps.pool)
            .await
            .map_err(|error| error.to_string())?;
            if !ids.is_empty() {
                let records = ids.into_iter().map(|id| json!({ "_id": id }));
                data.insert(list.to_string(), records.collect());
            }
        }

        let mut event = CreateBy::new(data, root());
        for (table, column, owners) in [
            (
                "ScheduledMaintenanceTemplateOwnerUser",
                "userId",
                "ownerUsers",
            ),
            (
                "ScheduledMaintenanceTemplateOwnerTeam",
                "teamId",
                "ownerTeams",
            ),
        ] {
            let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT "{column}"
                   FROM "{table}"
                   WHERE "scheduledMaintenanceTemplateId" = $1
                     AND "projectId" = $2
                     AND "deletedAt" IS NULL"#
            )))
            .bind(self.template_id)
            .bind(self.project_id)
            .fetch_all(&deps.pool)
            .await
            .map_err(|error| error.to_string())?;
            if !ids.is_empty() {
                event.misc_data_props.insert(owners.to_string(), json!(ids));
            }
        }
        Ok(event)
    }
}
