//! What incidents declared by hand and scheduled maintenance events do to their monitors
//! (`MonitorIncidentPause`, `IncidentService.markMonitorsActiveForMonitoring`,
//! `ScheduledMaintenanceStateTimelineService`'s start and end).
//!
//! An open incident someone declares pauses its monitors' checks - unless it was declared with
//! Pause Monitoring off, or the monitor keeps monitoring during incidents - and an event in
//! progress pauses those it holds. Either may put them in a status of its own. Whether a
//! monitor is paused is always worked out from what holds it now, never kept apart from it:
//!
//! - **Its status** is the most severe of those that what pauses it puts it in: the last in the
//!   project's list of monitor statuses, the older first at one place. A new incident puts its
//!   status only on the monitors no more severe one holds, and one that lets go leaves each
//!   monitor in the most severe status of what still holds it - or gives it back to
//!   operational, once no incident is open on it and no event holds it.
//! - **Its time** counts as the status it is put in, and is left out of uptime while nothing
//!   that pauses it puts it in one: its status is then only what its last check saw. That is
//!   marked on its status timeline, with what paused it.
//!
//! Every change of a monitor's status is a `MonitorStatusTimeline` record, made through its
//! hooks (`ou_domain_core::monitor_status_hooks`): under the lock a probe result's change
//! takes, its owners told, its network devices moved and workflows started. The changes one
//! incident or event makes are filed and posted together, so a channel hears once of every
//! monitor it would have heard of.

use crate::rules::{load_maintenance_states, load_state_definitions};
use crate::state::{is_resolved_among, DomainError};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_config::EnvSource;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{CreateBy, DbError, InteractionProps, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::DashboardUrl;
use ou_workers::executors::monitor_status_follow_up::{
    queue_follow_up_together, FOLLOWED_UP_TOGETHER, MARKS_MONITORING,
    MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE, MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::sync::OnceLock;
use std::time::Duration;
use uuid::Uuid;

/// How often a status change waits for a monitor's lock before that monitor keeps its status
/// (`createStatusTimelineWithRetry`).
const LOCK_ATTEMPTS: u32 = 3;
const LOCK_RETRY_DELAY: Duration = Duration::from_secs(2);

fn pg_failed(context: &str, err: sqlx::Error) -> DomainError {
    tracing::error!(context, error = %err, "monitor_pause PostgreSQL error");
    DomainError::ServiceUnavailable(crate::pg::STORE_UNAVAILABLE_MESSAGE.to_string())
}

/// What holds a monitor: an incident declared by hand, or a maintenance event in progress.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Holder {
    id: Uuid,
    /// "INC-12", as a link to it reads.
    name: String,
    /// The status it puts its monitors in.
    status_id: Option<Uuid>,
}

/// How a monitor stands, worked out from what holds it (`MonitorIncidentPauseState`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct PauseState {
    monitor_id: Uuid,
    current_status_id: Option<Uuid>,
    /// Its monitoring is turned off by hand: its own switch speaks for its time.
    is_switched_off: bool,
    /// Whether it is marked paused by an incident now.
    is_marked_paused: bool,
    /// Whether a maintenance event in progress pauses it.
    is_in_maintenance: bool,
    /// The open incidents declared by hand that pause it, oldest first.
    incidents: Vec<Holder>,
    /// The events in progress that hold it, oldest first: read while maintenance pauses it.
    events: Vec<Holder>,
}

impl PauseState {
    fn is_paused_by_incident(&self) -> bool {
        !self.incidents.is_empty()
    }

    /// Whether its time is left out of uptime (`isLeftOutOfUptime`): it is paused, and none of
    /// what pauses it puts it in a status.
    fn is_left_out_of_uptime(&self) -> bool {
        (self.is_paused_by_incident() || self.is_in_maintenance) && self.status_ids().is_empty()
    }

    /// The statuses what pauses it puts it in (`getStatusIdsSet`), each once.
    fn status_ids(&self) -> Vec<Uuid> {
        let mut ids = Vec::new();
        for status in self
            .incidents
            .iter()
            .chain(&self.events)
            .filter_map(|holder| holder.status_id)
        {
            if !ids.contains(&status) {
                ids.push(status);
            }
        }
        ids
    }

    /// What pauses it (`MonitorPausedBy`).
    fn paused_by(&self) -> Option<&'static str> {
        match (self.is_paused_by_incident(), self.is_in_maintenance) {
            (true, true) => Some("IncidentAndScheduledMaintenance"),
            (true, false) => Some("Incident"),
            (false, true) => Some("ScheduledMaintenance"),
            (false, false) => None,
        }
    }
}

/// A monitor status's place in its project's list (`compareListOrderItems`): by its order,
/// the older first at one, then by id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct StatusPlace {
    priority: i32,
    created_at: DateTime<Utc>,
    id: Uuid,
}

/// The status what pauses a monitor holds it in, and what puts it there
/// (`MonitorHeldStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HeldStatus<'a> {
    status_id: Uuid,
    /// The newest of the pausing incidents that set it, else the newest of the events.
    by: &'a Holder,
    is_by_incident: bool,
    /// Whether what pauses the monitor sets more than one status.
    is_most_severe_of_several: bool,
}

/// The rule (`pickHeldStatus`): of the statuses what pauses the monitor puts it in, the most
/// severe. `places` are those that exist; one not among them is passed over.
fn held_status<'a>(state: &'a PauseState, places: &[StatusPlace]) -> Option<HeldStatus<'a>> {
    let set = state.status_ids();
    let candidates: Vec<&StatusPlace> = places
        .iter()
        .filter(|place| set.contains(&place.id))
        .collect();
    let most_severe = candidates.iter().max()?;
    let sets_it = |holder: &&Holder| holder.status_id == Some(most_severe.id);
    let incident = state.incidents.iter().rev().find(sets_it);
    let by = incident.or_else(|| state.events.iter().rev().find(sets_it))?;
    Some(HeldStatus {
        status_id: most_severe.id,
        by,
        is_by_incident: incident.is_some(),
        is_most_severe_of_several: candidates.len() > 1,
    })
}

/// What puts a status on monitors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Writer {
    Incident(Uuid),
    MaintenanceEvent(Uuid),
}

/// Whether a writer's status may be put on a monitor as it stands (`isTakingStatus`): nothing
/// pausing it sets one, or the writer holds it and none that does sets one more severe.
fn is_taking_status(
    state: &PauseState,
    status_id: Uuid,
    writer: Writer,
    places: &[StatusPlace],
) -> bool {
    if state.status_ids().is_empty() {
        return true;
    }
    let is_holding = match writer {
        Writer::Incident(id) => state.incidents.iter().any(|holder| holder.id == id),
        Writer::MaintenanceEvent(id) => state.events.iter().any(|holder| holder.id == id),
    };
    if !is_holding {
        return false;
    }
    let place_of = |id: Uuid| places.iter().find(|place| place.id == id);
    // A status it cannot weigh is put on it: the write decides.
    let (Some(held), Some(status)) = (
        held_status(state, places).and_then(|held| place_of(held.status_id)),
        place_of(status_id),
    ) else {
        return true;
    };
    status >= held
}

/// Works monitors out, and moves them (one project's).
struct MonitorPauses<'a> {
    service: &'a PgService,
    pool: &'a PgPool,
    project_id: Uuid,
    dashboard_url: DashboardUrl,
    /// The project's incident states that are not resolved.
    open_incident_states: Vec<Uuid>,
    /// The project's maintenance states an event is in progress in.
    in_progress_states: Vec<Uuid>,
    /// Whether the status changes made are followed up together.
    is_many: bool,
    /// The status changes made, as (monitor, status change), in their order.
    made: Vec<(Uuid, Uuid)>,
}

impl<'a> MonitorPauses<'a> {
    async fn new(
        service: &'a PgService,
        pool: &'a PgPool,
        project_id: Uuid,
        monitors: usize,
    ) -> Result<Self, DomainError> {
        let incident_states = load_state_definitions(pool, "IncidentState", project_id).await?;
        let open_incident_states = incident_states
            .iter()
            .filter(|state| !is_resolved_among(&incident_states, &state.id))
            .filter_map(|state| Uuid::parse_str(&state.id).ok())
            .collect();
        let states = load_maintenance_states(pool, project_id).await?;
        let ongoing = states.iter().find(|s| s.is_ongoing).map(|s| s.order);
        let ended = states
            .iter()
            .find(|s| s.is_ended || s.is_resolved)
            .map(|s| s.order);
        let in_progress_states = states
            .iter()
            .filter(|s| !(s.is_ended || s.is_resolved))
            .filter(|s| {
                s.is_ongoing
                    || ongoing.is_some_and(|ongoing| {
                        s.order >= ongoing && ended.is_none_or(|ended| s.order < ended)
                    })
            })
            .map(|s| s.id)
            .collect();
        Ok(Self {
            service,
            pool,
            project_id,
            dashboard_url: process_dashboard_url(),
            open_incident_states,
            in_progress_states,
            is_many: monitors > 1,
            made: Vec::new(),
        })
    }

    /// How a monitor stands (`readPause`): none for one that is gone.
    async fn read(&self, monitor_id: Uuid) -> Result<Option<PauseState>, DomainError> {
        let failed = |e| pg_failed("monitor_pause.read", e);
        let monitor = sqlx::query(
            r#"SELECT "currentMonitorStatusId",
                      COALESCE("keepMonitoringDuringIncidents", FALSE) AS "keeps",
                      COALESCE("disableActiveMonitoring", FALSE) AS "off",
                      COALESCE("disableActiveMonitoringBecauseOfManualIncident", FALSE) AS "paused",
                      COALESCE("disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", FALSE)
                        AS "maintenance"
               FROM "Monitor"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(monitor_id)
        .bind(self.project_id)
        .fetch_optional(self.pool)
        .await
        .map_err(failed)?;
        let Some(monitor) = monitor else {
            return Ok(None);
        };
        let keeps: bool = monitor.try_get("keeps").map_err(failed)?;
        let is_in_maintenance: bool = monitor.try_get("maintenance").map_err(failed)?;
        let incidents = if keeps {
            Vec::new()
        } else {
            self.incidents_pausing(monitor_id).await?
        };
        let events = if is_in_maintenance {
            self.events_holding(monitor_id).await?
        } else {
            Vec::new()
        };
        Ok(Some(PauseState {
            monitor_id,
            current_status_id: monitor.try_get("currentMonitorStatusId").map_err(failed)?,
            is_switched_off: monitor.try_get("off").map_err(failed)?,
            is_marked_paused: monitor.try_get("paused").map_err(failed)?,
            is_in_maintenance,
            incidents,
            events,
        }))
    }

    /// The open incidents declared by hand that pause the monitor (`findIncidentsPausing`).
    async fn incidents_pausing(&self, monitor_id: Uuid) -> Result<Vec<Holder>, DomainError> {
        let rows = sqlx::query(
            r#"SELECT i."_id", i."changeMonitorStatusToId",
                      COALESCE(NULLIF(i."incidentNumberWithPrefix", ''),
                               '#' || i."incidentNumber"::text, 'an incident') AS "name"
               FROM "IncidentMonitor" im
               JOIN "Incident" i ON i."_id" = im."incidentId"
               WHERE im."monitorId" = $1
                 AND i."projectId" = $2
                 AND i."deletedAt" IS NULL
                 AND COALESCE(i."isCreatedAutomatically", FALSE) = FALSE
                 AND COALESCE(i."holdsMonitors", TRUE) = TRUE
                 AND COALESCE(i."pauseMonitoring", TRUE) = TRUE
                 AND i."currentIncidentStateId" = ANY($3)
               ORDER BY i."createdAt" ASC, i."_id" ASC"#,
        )
        .bind(monitor_id)
        .bind(self.project_id)
        .bind(&self.open_incident_states)
        .fetch_all(self.pool)
        .await
        .map_err(|e| pg_failed("monitor_pause.incidents", e))?;
        rows.iter()
            .map(holder_of)
            .collect::<Result<_, _>>()
            .map_err(|e| pg_failed("monitor_pause.incident", e))
    }

    /// The maintenance events in progress that hold the monitor (`findEventsHoldingMonitor`).
    async fn events_holding(&self, monitor_id: Uuid) -> Result<Vec<Holder>, DomainError> {
        let rows = sqlx::query(
            r#"SELECT e."_id", e."changeMonitorStatusToId",
                      COALESCE(NULLIF(e."scheduledMaintenanceNumberWithPrefix", ''),
                               '#' || e."scheduledMaintenanceNumber"::text, 'an event') AS "name"
               FROM "ScheduledMaintenanceMonitor" em
               JOIN "ScheduledMaintenance" e ON e."_id" = em."scheduledMaintenanceId"
               WHERE em."monitorId" = $1
                 AND e."projectId" = $2
                 AND e."deletedAt" IS NULL
                 AND e."currentScheduledMaintenanceStateId" = ANY($3)
               ORDER BY e."createdAt" ASC, e."_id" ASC"#,
        )
        .bind(monitor_id)
        .bind(self.project_id)
        .bind(&self.in_progress_states)
        .fetch_all(self.pool)
        .await
        .map_err(|e| pg_failed("monitor_pause.events", e))?;
        rows.iter()
            .map(holder_of)
            .collect::<Result<_, _>>()
            .map_err(|e| pg_failed("monitor_pause.event", e))
    }

    /// The places of these statuses in the project's list.
    async fn places(&self, status_ids: &[Uuid]) -> Result<Vec<StatusPlace>, DomainError> {
        if status_ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<(Uuid, i32, DateTime<Utc>)> = sqlx::query_as(
            r#"SELECT "_id", "priority"::int4, "createdAt" FROM "MonitorStatus"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(self.project_id)
        .bind(status_ids)
        .fetch_all(self.pool)
        .await
        .map_err(|e| pg_failed("monitor_pause.statuses", e))?;
        Ok(rows
            .into_iter()
            .map(|(id, priority, created_at)| StatusPlace {
                priority,
                created_at,
                id,
            })
            .collect())
    }

    /// Pauses the monitor, or resumes it, as its incidents say now (`syncPause`), and says how
    /// it stands. Written only when it changes; a monitor that resumes is due a check now.
    async fn sync_pause(&self, monitor_id: Uuid) -> Result<Option<PauseState>, DomainError> {
        let Some(mut state) = self.read(monitor_id).await? else {
            return Ok(None);
        };
        let is_paused = state.is_paused_by_incident();
        if is_paused != state.is_marked_paused {
            self.mark(
                monitor_id,
                "disableActiveMonitoringBecauseOfManualIncident",
                is_paused,
            )
            .await?;
            state.is_marked_paused = is_paused;
        }
        Ok(Some(state))
    }

    async fn mark(
        &self,
        monitor_id: Uuid,
        column: &str,
        is_paused: bool,
    ) -> Result<(), DomainError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "Monitor"
               SET "{column}" = $3, "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
        )))
        .bind(monitor_id)
        .bind(self.project_id)
        .bind(is_paused)
        .execute(self.pool)
        .await
        .map_err(|e| pg_failed("monitor_pause.mark", e))?;
        if !is_paused {
            // A pause lifted: its probes are due now (`makeDueNowForMonitors`).
            sqlx::query(
                r#"UPDATE "MonitorProbe" SET "nextPingAt" = NOW()
                   WHERE "monitorId" = $1 AND "isEnabled" = TRUE AND "deletedAt" IS NULL
                     AND "nextPingAt" > NOW()"#,
            )
            .bind(monitor_id)
            .execute(self.pool)
            .await
            .map_err(|e| pg_failed("monitor_pause.due_now", e))?;
        }
        Ok(())
    }

    /// Creates a status event of a monitor, as OneUptime for whoever led to it. False when the
    /// monitor is in that status already, or - logged - when it could not be created: the
    /// monitor then keeps its status.
    async fn change_status(
        &mut self,
        monitor_id: Uuid,
        status_id: Uuid,
        change: &StatusChange,
        by: &InteractionProps,
    ) -> bool {
        let Some(table) = find_table("MonitorStatusTimeline") else {
            return false;
        };
        let mut data = Map::new();
        for (key, value) in [
            ("projectId", json!(self.project_id.to_string())),
            ("monitorId", json!(monitor_id.to_string())),
            ("monitorStatusId", json!(status_id.to_string())),
        ] {
            data.insert(key.to_string(), value);
        }
        if let Some(cause) = &change.cause {
            data.insert("rootCause".to_string(), json!(cause));
        }
        if let Some(at) = change.starts_at {
            let at = at.to_rfc3339_opts(SecondsFormat::Millis, true);
            data.insert("startsAt".to_string(), json!(at));
        }
        if let Some(log) = &change.log {
            data.insert("statusChangeLog".to_string(), log.clone());
        }
        let mut create_by = CreateBy::new(data, by.clone());
        if let Some((is_off, paused_by)) = change.marks {
            create_by.misc_data_props.insert(
                MARKS_MONITORING.to_string(),
                json!({ "isOff": is_off, "pausedBy": paused_by }),
            );
        } else if self.is_many {
            create_by
                .misc_data_props
                .insert(FOLLOWED_UP_TOGETHER.to_string(), json!(true));
        }
        for attempt in 1..=LOCK_ATTEMPTS {
            match self.service.create_with(table, create_by.clone()).await {
                Ok(created) => {
                    let id = created
                        .record
                        .get("_id")
                        .and_then(Value::as_str)
                        .and_then(|id| Uuid::parse_str(id).ok());
                    if let (Some(id), None) = (id, change.marks) {
                        self.made.push((monitor_id, id));
                    }
                    return true;
                }
                Err(DbError::BadData(message))
                    if message == MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE =>
                {
                    return false;
                }
                Err(DbError::Database(message))
                    if message == MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE
                        && attempt < LOCK_ATTEMPTS =>
                {
                    tracing::warn!(
                        project_id = %self.project_id,
                        "changeMonitorStatus: could not acquire the status timeline lock for monitor {monitor_id} (attempt {attempt} of {LOCK_ATTEMPTS}); retrying."
                    );
                    tokio::time::sleep(LOCK_RETRY_DELAY).await;
                }
                Err(error) => {
                    tracing::error!(
                        project_id = %self.project_id,
                        error = %error,
                        "changeMonitorStatus: monitor {monitor_id} keeps its current status"
                    );
                    return false;
                }
            }
        }
        false
    }

    /// Puts each monitor in an incident's or an event's status, but those something else
    /// holds in a more severe one (`getMonitorsTakingStatus`, then `changeMonitorStatus`).
    async fn put_in_status(
        &mut self,
        monitor_ids: &[Uuid],
        status_id: Uuid,
        writer: Writer,
        change: &StatusChange,
        by: &InteractionProps,
    ) {
        for &monitor_id in monitor_ids {
            let is_taking = match self.is_taking(monitor_id, status_id, writer).await {
                Ok(is_taking) => is_taking,
                Err(error) => {
                    tracing::error!(
                        project_id = %self.project_id,
                        error = %error,
                        "Working out whether monitor {monitor_id} is held in a more severe status failed; its status is changed"
                    );
                    true
                }
            };
            if is_taking {
                self.change_status(monitor_id, status_id, change, by).await;
            }
        }
    }

    async fn is_taking(
        &self,
        monitor_id: Uuid,
        status_id: Uuid,
        writer: Writer,
    ) -> Result<bool, DomainError> {
        let Some(state) = self.read(monitor_id).await? else {
            return Ok(true);
        };
        let mut statuses = state.status_ids();
        if statuses.is_empty() {
            return Ok(true);
        }
        statuses.push(status_id);
        let places = self.places(&statuses).await?;
        Ok(is_taking_status(&state, status_id, writer, &places))
    }

    /// Puts the monitor in the status what pauses it holds it in, when it is not in it
    /// (`putInHeldStatus`). Whether anything holds it in one.
    async fn put_in_held_status(
        &mut self,
        state: &mut PauseState,
        starts_at: Option<DateTime<Utc>>,
    ) -> Result<bool, DomainError> {
        let places = self.places(&state.status_ids()).await?;
        let Some(held) = held_status(state, &places) else {
            return Ok(false);
        };
        let status_id = held.status_id;
        if state.current_status_id != Some(status_id) {
            let change = StatusChange {
                cause: Some(self.held_cause(&held)),
                starts_at,
                ..StatusChange::default()
            };
            self.change_status(
                state.monitor_id,
                status_id,
                &change,
                &InteractionProps::root(),
            )
            .await;
            state.current_status_id = Some(status_id);
        }
        Ok(true)
    }

    /// Why the monitor is in the status what pauses it holds it in (`getHeldStatusRootCause`),
    /// in the sentences the Dashboard words in its reader's language.
    fn held_cause(&self, held: &HeldStatus<'_>) -> String {
        let link = self.link(held.by, held.is_by_incident);
        let around: [&str; 2] = match (held.is_by_incident, held.is_most_severe_of_several) {
            (true, true) => [
                "Of what still pauses this monitor, ",
                " puts it in the most severe status, so the monitor is in that status.",
            ],
            (true, false) => [
                "",
                " is still open, so the monitor is in the status it puts it in.",
            ],
            (false, true) => [
                "Of what still pauses this monitor, scheduled maintenance (",
                ") puts it in the most severe status, so the monitor is in that status.",
            ],
            (false, false) => [
                "Scheduled maintenance (",
                ") is still in progress, so the monitor is in the status it puts it in.",
            ],
        };
        FeedMarkdown::template(&around, &[MarkdownArg::Markdown(&link)]).into_string()
    }

    fn link(&self, holder: &Holder, is_incident: bool) -> MarkdownText {
        let page = if is_incident {
            "incidents"
        } else {
            "scheduled-maintenance-events"
        };
        let address = self
            .dashboard_url
            .add_route(&format!("/{}/{page}/{}", self.project_id, holder.id));
        FeedMarkdown::link(MarkdownArg::Text(&holder.name), &address)
    }

    /// Links as a list: "A", "A and B", "A, B and C".
    fn links(&self, holders: &[&Holder], is_incident: bool) -> MarkdownText {
        let links: Vec<MarkdownText> = holders
            .iter()
            .map(|holder| self.link(holder, is_incident))
            .collect();
        let Some((last, others)) = links.split_last() else {
            let none = if is_incident {
                "an incident"
            } else {
                "an event"
            };
            return FeedMarkdown::template(&[none], &[]);
        };
        if others.is_empty() {
            return last.clone();
        }
        let others: Vec<MarkdownArg<'_>> = others.iter().map(MarkdownArg::Markdown).collect();
        FeedMarkdown::template(
            &["", " and ", ""],
            &[
                MarkdownArg::Markdown(&FeedMarkdown::join(&others, ", ")),
                MarkdownArg::Markdown(last),
            ],
        )
    }

    /// Marks on the monitor's status timeline whether its time counts from here (`markUptime`):
    /// nothing while its latest status event says so already, nor while its monitoring is
    /// turned off by hand, whose own marks speak for it.
    async fn mark_uptime(&mut self, state: &PauseState) -> Result<(), DomainError> {
        if state.is_switched_off {
            return Ok(());
        }
        let is_left_out = state.is_left_out_of_uptime();
        let paused_by = state.paused_by().filter(|_| is_left_out);
        let latest: Option<(Uuid, Option<bool>, Option<String>)> = sqlx::query_as(
            r#"SELECT "monitorStatusId", "isMonitoringOff", "pausedBy"
               FROM "MonitorStatusTimeline"
               WHERE "monitorId" = $1 AND "deletedAt" IS NULL
               ORDER BY "startsAt" DESC LIMIT 1"#,
        )
        .bind(state.monitor_id)
        .fetch_optional(self.pool)
        .await
        .map_err(|e| pg_failed("monitor_pause.latest", e))?;
        let Some((status_id, was_left_out, was_paused_by)) = latest else {
            return Ok(());
        };
        if was_left_out.unwrap_or(false) == is_left_out
            && (!is_left_out || was_paused_by.as_deref() == paused_by)
        {
            return Ok(());
        }
        let change = StatusChange {
            cause: Some(self.uptime_cause(state, is_left_out)),
            marks: Some((is_left_out, paused_by)),
            ..StatusChange::default()
        };
        self.change_status(
            state.monitor_id,
            status_id,
            &change,
            &InteractionProps::root(),
        )
        .await;
        Ok(())
    }

    /// Why the monitor's time is left out from here, or counted again (`getUptimeRootCause`).
    fn uptime_cause(&self, state: &PauseState, is_left_out: bool) -> String {
        let all = |holders: &'_ [Holder], is_incident| {
            self.links(&holders.iter().collect::<Vec<_>>(), is_incident)
        };
        let setting = |holders: &'_ [Holder], is_incident| {
            let setting: Vec<&Holder> = holders
                .iter()
                .filter(|holder| holder.status_id.is_some())
                .collect();
            (!setting.is_empty()).then(|| self.links(&setting, is_incident))
        };
        if is_left_out {
            let incidents = all(&state.incidents, true);
            let events = all(&state.events, false);
            return match (state.is_paused_by_incident(), state.is_in_maintenance) {
                (true, true) => FeedMarkdown::template(
                    &[
                        "Monitoring is paused by ",
                        ", declared by hand, and by scheduled maintenance (",
                        "), with no status set for this monitor. Nothing checks the monitor until both are over, so its status stays at the last one recorded, and uptime, status pages and SLOs leave this time out.",
                    ],
                    &[
                        MarkdownArg::Markdown(&incidents),
                        MarkdownArg::Markdown(&events),
                    ],
                ),
                (false, _) => FeedMarkdown::template(
                    &[
                        "Monitoring is paused by scheduled maintenance (",
                        "), with no status set for this monitor. Nothing checks the monitor until the maintenance ends, so its status stays at the last one recorded, and uptime, status pages and SLOs leave this time out.",
                    ],
                    &[MarkdownArg::Markdown(&events)],
                ),
                (true, false) => FeedMarkdown::template(
                    &[
                        "Monitoring is paused by ",
                        ", declared by hand without a status for this monitor. Nothing checks the monitor until the incident is resolved, so its status stays at the last one recorded, and uptime, status pages and SLOs leave this time out.",
                    ],
                    &[MarkdownArg::Markdown(&incidents)],
                ),
            }
            .into_string();
        }
        const COUNTED: &str =
            "puts this monitor in its status, so uptime, status pages and SLOs count the monitor's time again from here.";
        if let Some(incidents) = setting(&state.incidents, true) {
            return format!("{} {COUNTED}", incidents.as_str());
        }
        if let Some(events) = setting(&state.events, false) {
            return format!("Scheduled maintenance ({}) {COUNTED}", events.as_str());
        }
        "Monitoring resumed. Uptime, status pages and SLOs count the monitor's time again from here."
            .to_string()
    }

    /// Works each monitor out again (`syncMonitors` with `putInHeldStatus`): its pause, the
    /// status what pauses it holds it in, and what its time counts as. One that fails is
    /// logged and the rest go on, since a monitor left paused by mistake is never checked.
    async fn sync(&mut self, monitor_ids: &[Uuid]) {
        for &monitor_id in monitor_ids {
            if let Err(error) = self.sync_one(monitor_id).await {
                tracing::error!(
                    project_id = %self.project_id,
                    error = %error,
                    "Working out whether monitor {monitor_id} is paused, and what its time counts as, failed; continuing with the remaining monitors."
                );
            }
        }
    }

    async fn sync_one(&mut self, monitor_id: Uuid) -> Result<(), DomainError> {
        if let Some(mut state) = self.sync_pause(monitor_id).await? {
            self.put_in_held_status(&mut state, None).await?;
            self.mark_uptime(&state).await?;
        }
        Ok(())
    }

    /// Gives a monitor back once an incident or an event lets go of it: to the most severe
    /// status of what still holds it, or to operational - unless, for an incident, another is
    /// still open on it, whoever declared it, or, for an event, another still holds it.
    async fn give_back(
        &mut self,
        monitor_id: Uuid,
        operational: Option<Uuid>,
        let_go: LetGo,
    ) -> Result<(), DomainError> {
        let events = self.events_holding(monitor_id).await?;
        let Some(state) = self.read(monitor_id).await? else {
            return Ok(());
        };
        if state.is_in_maintenance && events.is_empty() {
            self.mark(
                monitor_id,
                "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
                false,
            )
            .await?;
        }
        let Some(mut state) = self.sync_pause(monitor_id).await? else {
            return Ok(());
        };
        let starts_at = match let_go {
            LetGo::Incident { starts_at } => starts_at,
            LetGo::MaintenanceEvent => None,
        };
        if !self.put_in_held_status(&mut state, starts_at).await? {
            let keeps_its_status = match let_go {
                LetGo::Incident { .. } => self.has_open_incident(monitor_id).await?,
                LetGo::MaintenanceEvent => !events.is_empty(),
            };
            if let (false, Some(operational)) = (keeps_its_status, operational) {
                if state.current_status_id != Some(operational) {
                    let change = StatusChange {
                        starts_at,
                        ..StatusChange::default()
                    };
                    self.change_status(monitor_id, operational, &change, &InteractionProps::root())
                        .await;
                }
            }
        }
        self.mark_uptime(&state).await
    }

    /// Whether any incident is open on the monitor, whoever declared it
    /// (`doesMonitorHaveActiveIncidents`).
    async fn has_open_incident(&self, monitor_id: Uuid) -> Result<bool, DomainError> {
        sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1
                   FROM "IncidentMonitor" im
                   JOIN "Incident" i ON i."_id" = im."incidentId"
                   WHERE im."monitorId" = $1
                     AND i."projectId" = $2
                     AND i."deletedAt" IS NULL
                     AND i."currentIncidentStateId" = ANY($3)
               )"#,
        )
        .bind(monitor_id)
        .bind(self.project_id)
        .bind(&self.open_incident_states)
        .fetch_one(self.pool)
        .await
        .map_err(|e| pg_failed("monitor_pause.open_incident", e))
    }

    /// Follows the status changes made up, together when they are many: filed in each
    /// monitor's feed, and said once in each channel.
    async fn follow_up(self) {
        if !self.is_many {
            return;
        }
        let queued = queue_follow_up_together(self.pool, self.project_id, &self.made).await;
        if let Err(error) = queued {
            tracing::error!(
                project_id = %self.project_id,
                error = %error,
                "{} monitors' status changes are not filed in their feeds or posted to their channels: their follow-up job could not be queued",
                self.made.len()
            );
        }
    }
}

/// What lets go of monitors: resolved or ended, deleted, or no longer listing them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LetGo {
    /// An incident, whose end starts the status its monitors go to then.
    Incident {
        /// When: now when not said.
        starts_at: Option<DateTime<Utc>>,
    },
    /// A maintenance event.
    MaintenanceEvent,
}

/// What a status change says beside the status.
#[derive(Debug, Clone, Default)]
struct StatusChange {
    /// Why: Markdown. None says nothing.
    cause: Option<String>,
    /// When it starts: now when not said.
    starts_at: Option<DateTime<Utc>>,
    /// The check that caused it.
    log: Option<Value>,
    /// For one that only marks the monitor's time: whether it is left out, and what paused it.
    marks: Option<(bool, Option<&'static str>)>,
}

fn holder_of(row: &sqlx::postgres::PgRow) -> Result<Holder, sqlx::Error> {
    Ok(Holder {
        id: row.try_get("_id")?,
        name: row.try_get("name")?,
        status_id: row.try_get("changeMonitorStatusToId")?,
    })
}

/// Where the Dashboard is, as this process's settings say (`DatabaseConfig.getDashboardUrl`).
fn process_dashboard_url() -> DashboardUrl {
    static DASHBOARD: OnceLock<DashboardUrl> = OnceLock::new();
    DASHBOARD
        .get_or_init(|| match EnvSource::from_process_env() {
            Ok(env) => DashboardUrl::from_env(&env),
            Err(error) => {
                tracing::warn!(error = %error, "The server's settings could not be read for the Dashboard's address");
                DashboardUrl::new(false, "localhost")
            }
        })
        .clone()
}

/// The project's operational status: the first of them in its list.
async fn operational_status(pool: &PgPool, project_id: Uuid) -> Result<Option<Uuid>, DomainError> {
    sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "MonitorStatus"
           WHERE "projectId" = $1
             AND "isOperationalState" = TRUE
             AND "deletedAt" IS NULL
           ORDER BY "priority" ASC, "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| pg_failed("monitor_pause.operational_status", e))
}

/// Each monitor once, in order.
fn each_once(monitor_ids: Vec<Uuid>) -> Vec<Uuid> {
    let mut seen = HashSet::new();
    monitor_ids
        .into_iter()
        .filter(|id| seen.insert(*id))
        .collect()
}

/// What a new incident does to its monitors: puts them in its status, and - declared by hand -
/// pauses them (`handleMonitorStatusChangeAsync`, `disableActiveMonitoringIfManualIncident`).
/// `by` is who declared it.
pub async fn apply_monitors_on_incident_create(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
    declared_at: Option<DateTime<Utc>>,
    by: &InteractionProps,
) -> Result<(), DomainError> {
    let failed = |e| pg_failed("incident_create.read", e);
    let row = sqlx::query(
        r#"SELECT COALESCE("isCreatedAutomatically", FALSE) AS "isAuto",
                  COALESCE("holdsMonitors", TRUE) AS "holdsMonitors",
                  "changeMonitorStatusToId",
                  NULLIF("rootCause", '') AS "rootCause",
                  "createdStateLog",
                  COALESCE(NULLIF("incidentNumberWithPrefix", ''), '#' || "incidentNumber"::text,
                           '') AS "name"
           FROM "Incident"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    let Some(row) = row else {
        return Ok(());
    };
    // One declared already resolved holds nothing.
    if !row.try_get::<bool, _>("holdsMonitors").map_err(failed)? {
        return Ok(());
    }
    let monitor_ids = each_once(
        sqlx::query_scalar(r#"SELECT "monitorId" FROM "IncidentMonitor" WHERE "incidentId" = $1"#)
            .bind(incident_id)
            .fetch_all(pool)
            .await
            .map_err(|e| pg_failed("incident_create.monitors", e))?,
    );
    if monitor_ids.is_empty() {
        return Ok(());
    }
    let mut pauses = MonitorPauses::new(service, pool, project_id, monitor_ids.len()).await?;
    let status: Option<Uuid> = row.try_get("changeMonitorStatusToId").map_err(failed)?;
    if let Some(status) = status {
        let name: String = row.try_get("name").map_err(failed)?;
        let cause: Option<String> = row.try_get("rootCause").map_err(failed)?;
        let change = StatusChange {
            cause: Some(cause.unwrap_or_else(|| {
                format!("Status was changed because Incident {name} was created.")
            })),
            starts_at: declared_at,
            log: row.try_get("createdStateLog").map_err(failed)?,
            marks: None,
        };
        pauses
            .put_in_status(
                &monitor_ids,
                status,
                Writer::Incident(incident_id),
                &change,
                by,
            )
            .await;
    }
    if !row.try_get::<bool, _>("isAuto").map_err(failed)? {
        pauses.sync(&monitor_ids).await;
    }
    pauses.follow_up().await;
    Ok(())
}

/// Releases the monitors an incident holds when it resolves: it holds nothing from here, also
/// when it is reopened.
pub async fn release_monitors_on_incident_resolve(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
    starts_at: DateTime<Utc>,
) -> Result<(), DomainError> {
    let released: Option<Uuid> = sqlx::query_scalar(
        r#"UPDATE "Incident"
           SET "holdsMonitors" = FALSE,
               "updatedAt" = NOW(),
               "version" = "version" + 1
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
             AND COALESCE("holdsMonitors", TRUE) = TRUE
           RETURNING "_id""#,
    )
    .bind(incident_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| pg_failed("incident_resolve.clear_holds", e))?;
    if released.is_none() {
        return Ok(());
    }
    let monitor_ids: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "monitorId" FROM "IncidentMonitor" WHERE "incidentId" = $1"#)
            .bind(incident_id)
            .fetch_all(pool)
            .await
            .map_err(|e| pg_failed("incident_resolve.monitors", e))?;
    let let_go = LetGo::Incident {
        starts_at: Some(starts_at),
    };
    give_monitors_back(service, pool, project_id, &monitor_ids, let_go).await
}

/// What a maintenance event that starts does to its monitors: pauses them, puts them in its
/// status, and works out what their time counts as (`disableActiveMonitoringForMonitors`,
/// `changeAttachedMonitorStates`).
pub async fn pause_monitors_on_maintenance_start(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    event_id: Uuid,
    by: &InteractionProps,
) -> Result<(), DomainError> {
    let status: Option<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "changeMonitorStatusToId"
           FROM "ScheduledMaintenance"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(event_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| pg_failed("maint_start.read", e))?;
    let Some(status) = status else {
        return Ok(());
    };
    let monitor_ids = maintenance_monitors(pool, event_id).await?;
    if monitor_ids.is_empty() {
        return Ok(());
    }
    sqlx::query(
        r#"UPDATE "Monitor"
           SET "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = TRUE,
               "updatedAt" = NOW(),
               "version" = "version" + 1
           WHERE "projectId" = $1
             AND "_id" = ANY($2)
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&monitor_ids)
    .execute(pool)
    .await
    .map_err(|e| pg_failed("maint_start.pause_monitors", e))?;
    let mut pauses = MonitorPauses::new(service, pool, project_id, monitor_ids.len()).await?;
    if let Some(status) = status {
        let change = StatusChange {
            cause: Some(format!("Changed because of maintenance event: {event_id}")),
            ..StatusChange::default()
        };
        pauses
            .put_in_status(
                &monitor_ids,
                status,
                Writer::MaintenanceEvent(event_id),
                &change,
                by,
            )
            .await;
    }
    pauses.sync(&monitor_ids).await;
    pauses.follow_up().await;
    Ok(())
}

/// Releases the monitors of a maintenance event that ended
/// (`enableActiveMonitoringForMonitors`).
pub async fn release_monitors_on_maintenance_end(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    event_id: Uuid,
) -> Result<(), DomainError> {
    let monitor_ids = maintenance_monitors(pool, event_id).await?;
    give_monitors_back(
        service,
        pool,
        project_id,
        &monitor_ids,
        LetGo::MaintenanceEvent,
    )
    .await
}

async fn maintenance_monitors(pool: &PgPool, event_id: Uuid) -> Result<Vec<Uuid>, DomainError> {
    sqlx::query_scalar(
        r#"SELECT "monitorId"
           FROM "ScheduledMaintenanceMonitor"
           WHERE "scheduledMaintenanceId" = $1"#,
    )
    .bind(event_id)
    .fetch_all(pool)
    .await
    .map(each_once)
    .map_err(|e| pg_failed("maintenance.monitors", e))
}

/// Gives back the monitors an incident or an event lets go of - resolved, ended, deleted, or
/// the monitors taken off it - each to what still holds it, or to operational. One that fails
/// is logged and the rest go on: a monitor left paused is never checked again.
pub async fn give_monitors_back(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    monitor_ids: &[Uuid],
    let_go: LetGo,
) -> Result<(), DomainError> {
    if monitor_ids.is_empty() {
        return Ok(());
    }
    let monitor_ids = each_once(monitor_ids.to_vec());
    let mut pauses = MonitorPauses::new(service, pool, project_id, monitor_ids.len()).await?;
    let operational = operational_status(pool, project_id).await?;
    for &monitor_id in &monitor_ids {
        if let Err(error) = pauses.give_back(monitor_id, operational, let_go).await {
            tracing::error!(
                %project_id,
                error = %error,
                "Giving monitor {monitor_id} back failed; continuing with the remaining monitors."
            );
        }
    }
    pauses.follow_up().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(id: u128, priority: i32) -> StatusPlace {
        StatusPlace {
            priority,
            created_at: DateTime::UNIX_EPOCH,
            id: Uuid::from_u128(id),
        }
    }

    fn holder(id: u128, status: Option<u128>) -> Holder {
        Holder {
            id: Uuid::from_u128(id),
            name: format!("INC-{id}"),
            status_id: status.map(Uuid::from_u128),
        }
    }

    fn state(incidents: Vec<Holder>, events: Vec<Holder>) -> PauseState {
        PauseState {
            monitor_id: Uuid::from_u128(1),
            current_status_id: None,
            is_switched_off: false,
            is_marked_paused: !incidents.is_empty(),
            is_in_maintenance: !events.is_empty(),
            incidents,
            events,
        }
    }

    const DEGRADED: u128 = 20;
    const DOWN: u128 = 30;

    /// A monitor several hold is in the most severe of their statuses, whichever came last,
    /// and the newest that sets it is named (`pickHeldStatus`, #11432).
    #[test]
    fn a_monitor_several_hold_is_in_the_most_severe_status() {
        let places = [place(DEGRADED, 2), place(DOWN, 3)];
        let held = state(
            vec![
                holder(1, Some(DOWN)),
                holder(2, Some(DEGRADED)),
                holder(3, None),
            ],
            vec![holder(4, Some(DOWN))],
        );
        let status = held_status(&held, &places);
        assert_eq!(
            status.map(|held| (held.status_id, held.by.name.as_str(), held.is_by_incident)),
            Some((Uuid::from_u128(DOWN), "INC-1", true))
        );
        assert!(status.is_some_and(|held| held.is_most_severe_of_several));
        // A status deleted since is no status to be in.
        assert_eq!(
            held_status(&held, &places[..1]).map(|held| held.status_id),
            Some(Uuid::from_u128(DEGRADED))
        );
        assert_eq!(
            held_status(&state(vec![holder(1, None)], vec![]), &places),
            None
        );
    }

    /// A lesser status is not put over a more severe one something else holds the monitor in,
    /// nor any by one that does not hold it (`isTakingStatus`).
    #[test]
    fn a_lesser_status_leaves_a_more_severe_one() {
        let places = [place(DEGRADED, 2), place(DOWN, 3)];
        let both = state(
            vec![holder(1, Some(DOWN)), holder(2, Some(DEGRADED))],
            vec![],
        );
        let takes = |status: u128, writer: u128| {
            is_taking_status(
                &both,
                Uuid::from_u128(status),
                Writer::Incident(Uuid::from_u128(writer)),
                &places,
            )
        };
        assert!(!takes(DEGRADED, 2));
        assert!(takes(DOWN, 1));
        assert!(!takes(DOWN, 9));
        assert!(is_taking_status(
            &state(vec![holder(2, None)], vec![]),
            Uuid::from_u128(DEGRADED),
            Writer::Incident(Uuid::from_u128(9)),
            &places
        ));
    }

    /// Paused time is left out of uptime only while nothing that pauses the monitor puts it in
    /// a status (`isLeftOutOfUptime`), and says what paused it.
    #[test]
    fn paused_time_is_left_out_while_no_status_is_set() {
        let left_out = |state: &PauseState| (state.is_left_out_of_uptime(), state.paused_by());
        assert_eq!(left_out(&state(vec![], vec![])), (false, None));
        assert_eq!(
            left_out(&state(vec![holder(1, None)], vec![])),
            (true, Some("Incident"))
        );
        assert_eq!(
            left_out(&state(vec![holder(1, None)], vec![holder(2, None)])),
            (true, Some("IncidentAndScheduledMaintenance"))
        );
        assert_eq!(
            left_out(&state(vec![holder(1, None)], vec![holder(2, Some(DOWN))])),
            (false, Some("IncidentAndScheduledMaintenance"))
        );
    }
}
