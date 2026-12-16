//! Real `Measurement:Backfill` worker job (`#14438` Finding 2) and post-cutover
//! `TelemetryException` backfill helper (`#14436` Done-when #4).
//!
//! - `Measurement:Backfill`: walks pending `IncidentMeasurement`, `AlertMeasurement`,
//!   and `ScheduledMaintenanceMeasurement` definitions in strict `(createdAt, _id)`
//!   keyset order with CAS cursor writes (`WHERE _id = $1 AND "backfillRequestedAt" = $2`),
//!   computes real `*MeasurementValue` rows from entity anchors & state timelines, and
//!   syncs computed metric points into ClickHouse `MutableMetricItem` when ClickHouse is
//!   attached so charts and dashboards immediately display backfilled values.
//! - `backfill_missing_telemetry_exceptions`: one-shot idempotent backfill reading
//!   distinct `(projectId, primaryEntityId, fingerprint)` groups from ClickHouse
//!   `ExceptionItemV3` and inserting any group missing from PostgreSQL `"TelemetryException"`.

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use sqlx::types::{JsonValue, Uuid};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;

/// Job name for `Measurement:Backfill`.
pub const MEASUREMENT_BACKFILL_JOB: &str = "Measurement:Backfill";

const BACKFILL_PAGE_SIZE: i64 = 500;
const MAX_PAGES_PER_RUN: usize = 10;
const MUTABLE_METRIC_RETENTION_DAYS: i64 = 365;

/// Registers the real `Measurement:Backfill` executor on `registry`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        MEASUREMENT_BACKFILL_JOB,
        Arc::new(MeasurementBackfillExecutor { deps: deps.clone() }),
    );
}

#[derive(Debug, Clone)]
struct MeasurementBackfillExecutor {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for MeasurementBackfillExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let count = run_measurement_backfill(&self.deps, &ctx.deadline).await?;
        Ok(JobExecutionResult {
            records_processed: count,
            summary: format!("{MEASUREMENT_BACKFILL_JOB}: computed {count} measurement value(s)."),
        })
    }
}

#[derive(Debug, Clone, Copy)]
enum MeasurementDomain {
    Incident,
    Alert,
    ScheduledMaintenance,
}

impl MeasurementDomain {
    fn def_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentMeasurement",
            Self::Alert => "AlertMeasurement",
            Self::ScheduledMaintenance => "ScheduledMaintenanceMeasurement",
        }
    }

    fn val_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentMeasurementValue",
            Self::Alert => "AlertMeasurementValue",
            Self::ScheduledMaintenance => "ScheduledMaintenanceMeasurementValue",
        }
    }

    fn entity_table(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
            Self::ScheduledMaintenance => "ScheduledMaintenance",
        }
    }

    fn timeline_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentStateTimeline",
            Self::Alert => "AlertStateTimeline",
            Self::ScheduledMaintenance => "ScheduledMaintenanceStateTimeline",
        }
    }

    fn state_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentState",
            Self::Alert => "AlertState",
            Self::ScheduledMaintenance => "ScheduledMaintenanceState",
        }
    }

    fn entity_fk(self) -> &'static str {
        match self {
            Self::Incident => "incidentId",
            Self::Alert => "alertId",
            Self::ScheduledMaintenance => "scheduledMaintenanceId",
        }
    }

    fn def_fk(self) -> &'static str {
        match self {
            Self::Incident => "incidentMeasurementId",
            Self::Alert => "alertMeasurementId",
            Self::ScheduledMaintenance => "scheduledMaintenanceMeasurementId",
        }
    }

    fn state_fk(self) -> &'static str {
        match self {
            Self::Incident => "incidentStateId",
            Self::Alert => "alertStateId",
            Self::ScheduledMaintenance => "scheduledMaintenanceStateId",
        }
    }

    fn start_state_col(self) -> &'static str {
        match self {
            Self::Incident => "startIncidentStateId",
            Self::Alert => "startAlertStateId",
            Self::ScheduledMaintenance => "startScheduledMaintenanceStateId",
        }
    }

    fn end_state_col(self) -> &'static str {
        match self {
            Self::Incident => "endIncidentStateId",
            Self::Alert => "endAlertStateId",
            Self::ScheduledMaintenance => "endScheduledMaintenanceStateId",
        }
    }

    fn start_role_col(self) -> &'static str {
        match self {
            Self::Incident => "startIncidentStateRole",
            Self::Alert => "startAlertStateRole",
            Self::ScheduledMaintenance => "startScheduledMaintenanceStateRole",
        }
    }

    fn end_role_col(self) -> &'static str {
        match self {
            Self::Incident => "endIncidentStateRole",
            Self::Alert => "endAlertStateRole",
            Self::ScheduledMaintenance => "endScheduledMaintenanceStateRole",
        }
    }

    fn start_timeline_fk(self) -> &'static str {
        match self {
            Self::Incident => "startIncidentStateTimelineId",
            Self::Alert => "startAlertStateTimelineId",
            Self::ScheduledMaintenance => "startScheduledMaintenanceStateTimelineId",
        }
    }

    fn end_timeline_fk(self) -> &'static str {
        match self {
            Self::Incident => "endIncidentStateTimelineId",
            Self::Alert => "endAlertStateTimelineId",
            Self::ScheduledMaintenance => "endScheduledMaintenanceStateTimelineId",
        }
    }

    fn primary_entity_type(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
            Self::ScheduledMaintenance => "ScheduledMaintenance",
        }
    }
}

#[derive(Debug, Clone)]
struct MeasurementDef {
    id: Uuid,
    project_id: Uuid,
    key: Option<String>,
    metric_name: Option<String>,
    unit: Option<String>,
    start_anchor_type: String,
    end_anchor_type: String,
    start_state_id: Option<Uuid>,
    end_state_id: Option<Uuid>,
    start_state_role: Option<String>,
    end_state_role: Option<String>,
    start_occurrence: Option<String>,
    end_occurrence: Option<String>,
    backfill_requested_at: DateTime<Utc>,
    cursor_created_at: Option<DateTime<Utc>>,
    cursor_id: Option<Uuid>,
}

#[derive(Debug, Clone)]
struct EntityAnchors {
    id: Uuid,
    created_at: DateTime<Utc>,
    declared_at: Option<DateTime<Utc>>,
    impact_started_at: Option<DateTime<Utc>>,
    first_paged_at: Option<DateTime<Utc>>,
    starts_at: Option<DateTime<Utc>>,
    ends_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
struct StateFlags {
    is_created: bool,
    is_acknowledged: bool,
    is_resolved: bool,
    is_scheduled: bool,
    is_ongoing: bool,
    is_ended: bool,
}

#[derive(Debug, Clone)]
struct TimelinePoint {
    id: Uuid,
    state_id: Uuid,
    at: DateTime<Utc>,
}

fn state_matches_role(role: &str, flags: &StateFlags) -> bool {
    match role.trim().to_ascii_lowercase().as_str() {
        "created" | "iscreatedstate" => flags.is_created,
        "acknowledged" | "isacknowledgedstate" => flags.is_acknowledged,
        "resolved" | "isresolvedstate" => flags.is_resolved,
        "scheduled" | "isscheduledstate" => flags.is_scheduled,
        "ongoing" | "isongoingstate" => flags.is_ongoing,
        "ended" | "isendedstate" => flags.is_ended,
        _ => false,
    }
}

fn resolve_anchor_time(
    anchor_type: &str,
    state_id: Option<Uuid>,
    state_role: Option<&str>,
    occurrence: Option<&str>,
    entity: &EntityAnchors,
    timeline: &[TimelinePoint],
    states: &HashMap<Uuid, StateFlags>,
) -> (Option<DateTime<Utc>>, Option<Uuid>) {
    let norm = anchor_type.trim().to_ascii_lowercase();
    match norm.as_str() {
        "createdat" | "created" | "incidentcreatedat" | "alertcreatedat" => {
            (Some(entity.created_at), None)
        }
        "declaredat" | "declared" => (entity.declared_at.or(Some(entity.created_at)), None),
        "impactstartedat" | "impactstarted" => (entity.impact_started_at, None),
        "firstpagedat" | "firstpaged" => (entity.first_paged_at, None),
        "startsat" | "starts" | "scheduledstartsat" => (entity.starts_at, None),
        "endsat" | "ends" | "scheduledendsat" => (entity.ends_at, None),
        _ => {
            let pick_last = occurrence
                .map(|o| o.trim().eq_ignore_ascii_case("last"))
                .unwrap_or(false);
            let mut matched: Option<&TimelinePoint> = None;
            for tp in timeline {
                let matches_id = state_id.is_some_and(|sid| sid == tp.state_id);
                let matches_role = state_role.is_some_and(|role| {
                    states
                        .get(&tp.state_id)
                        .is_some_and(|flags| state_matches_role(role, flags))
                });
                if matches_id || matches_role {
                    matched = Some(tp);
                    if !pick_last {
                        break;
                    }
                }
            }
            match matched {
                Some(tp) => (Some(tp.at), Some(tp.id)),
                None => (None, None),
            }
        }
    }
}

fn scale_metric_value(seconds: f64, unit: Option<&str>) -> f64 {
    match unit.map(|u| u.trim().to_ascii_lowercase()).as_deref() {
        Some("minutes") | Some("minute") | Some("min") => seconds / 60.0,
        Some("hours") | Some("hour") | Some("h") => seconds / 3600.0,
        Some("days") | Some("day") | Some("d") => seconds / 86_400.0,
        Some("milliseconds") | Some("ms") => seconds * 1000.0,
        _ => seconds,
    }
}

fn format_ch_dt64(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%d %H:%M:%S%.6f").to_string()
}

fn format_ch_dt(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%d %H:%M:%S").to_string()
}

async fn load_pending_measurements(
    pool: &PgPool,
    domain: MeasurementDomain,
) -> Result<Vec<MeasurementDef>, HandlerError> {
    let sql = format!(
        r#"SELECT "_id", "projectId", "key", "metricName", "unit",
                  "startAnchorType", "endAnchorType",
                  "{start_state}", "{end_state}",
                  "{start_role}", "{end_role}",
                  "startStateOccurrence", "endStateOccurrence",
                  "backfillRequestedAt", "backfillCursorCreatedAt", "backfillCursorId"
           FROM "{table}"
           WHERE "deletedAt" IS NULL
             AND COALESCE("isEnabled", TRUE) = TRUE
             AND "backfillRequestedAt" IS NOT NULL
             AND "backfillCompletedAt" IS NULL
           ORDER BY "backfillRequestedAt" ASC, "_id" ASC
           LIMIT $1"#,
        start_state = domain.start_state_col(),
        end_state = domain.end_state_col(),
        start_role = domain.start_role_col(),
        end_role = domain.end_role_col(),
        table = domain.def_table(),
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(BACKFILL_PAGE_SIZE)
        .fetch_all(pool)
        .await
        .map_err(failed)?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let Ok(project_id) = row.try_get::<Uuid, _>("projectId") else {
            continue;
        };
        let Ok(backfill_requested_at) = row.try_get::<DateTime<Utc>, _>("backfillRequestedAt")
        else {
            continue;
        };
        out.push(MeasurementDef {
            id,
            project_id,
            key: row.try_get("key").ok().flatten(),
            metric_name: row.try_get("metricName").ok().flatten(),
            unit: row.try_get("unit").ok().flatten(),
            start_anchor_type: row
                .try_get::<Option<String>, _>("startAnchorType")
                .ok()
                .flatten()
                .unwrap_or_else(|| "CreatedAt".to_string()),
            end_anchor_type: row
                .try_get::<Option<String>, _>("endAnchorType")
                .ok()
                .flatten()
                .unwrap_or_else(|| "StateRoleEntered".to_string()),
            start_state_id: row.try_get(domain.start_state_col()).ok().flatten(),
            end_state_id: row.try_get(domain.end_state_col()).ok().flatten(),
            start_state_role: row.try_get(domain.start_role_col()).ok().flatten(),
            end_state_role: row.try_get(domain.end_role_col()).ok().flatten(),
            start_occurrence: row.try_get("startStateOccurrence").ok().flatten(),
            end_occurrence: row.try_get("endStateOccurrence").ok().flatten(),
            backfill_requested_at,
            cursor_created_at: row.try_get("backfillCursorCreatedAt").ok().flatten(),
            cursor_id: row.try_get("backfillCursorId").ok().flatten(),
        });
    }
    Ok(out)
}

async fn load_project_states(
    pool: &PgPool,
    domain: MeasurementDomain,
    project_id: Uuid,
) -> Result<HashMap<Uuid, StateFlags>, HandlerError> {
    let sql = match domain {
        MeasurementDomain::Incident | MeasurementDomain::Alert => format!(
            r#"SELECT "_id",
                      COALESCE("isCreatedState", FALSE) AS c,
                      COALESCE("isAcknowledgedState", FALSE) AS a,
                      COALESCE("isResolvedState", FALSE) AS r,
                      FALSE AS s, FALSE AS o, FALSE AS e
               FROM "{}"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            domain.state_table()
        ),
        MeasurementDomain::ScheduledMaintenance => r#"SELECT "_id",
                      FALSE AS c,
                      FALSE AS a,
                      COALESCE("isResolvedState", FALSE) AS r,
                      COALESCE("isScheduledState", FALSE) AS s,
                      COALESCE("isOngoingState", FALSE) AS o,
                      COALESCE("isEndedState", FALSE) AS e
               FROM "ScheduledMaintenanceState"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#
            .to_string(),
    };
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
    let mut map = HashMap::with_capacity(rows.len());
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        map.insert(
            id,
            StateFlags {
                is_created: row.try_get("c").unwrap_or(false),
                is_acknowledged: row.try_get("a").unwrap_or(false),
                is_resolved: row.try_get("r").unwrap_or(false),
                is_scheduled: row.try_get("s").unwrap_or(false),
                is_ongoing: row.try_get("o").unwrap_or(false),
                is_ended: row.try_get("e").unwrap_or(false),
            },
        );
    }
    Ok(map)
}

async fn load_entity_page(
    pool: &PgPool,
    domain: MeasurementDomain,
    project_id: Uuid,
    after_created_at: Option<DateTime<Utc>>,
    after_id: Option<Uuid>,
) -> Result<Vec<EntityAnchors>, HandlerError> {
    let cols = match domain {
        MeasurementDomain::Incident => {
            r#""_id", "createdAt", "declaredAt", "impactStartedAt", "firstPagedAt", NULL::timestamptz AS "startsAt", NULL::timestamptz AS "endsAt""#
        }
        MeasurementDomain::Alert => {
            r#""_id", "createdAt", NULL::timestamptz AS "declaredAt", "impactStartedAt", "firstPagedAt", NULL::timestamptz AS "startsAt", NULL::timestamptz AS "endsAt""#
        }
        MeasurementDomain::ScheduledMaintenance => {
            r#""_id", "createdAt", NULL::timestamptz AS "declaredAt", NULL::timestamptz AS "impactStartedAt", NULL::timestamptz AS "firstPagedAt", "startsAt", "endsAt""#
        }
    };
    let sql = format!(
        r#"SELECT {cols}
           FROM "{table}"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND (
                 $2::timestamptz IS NULL
                 OR "createdAt" > $2
                 OR ("createdAt" = $2 AND "_id" > COALESCE($3::uuid, '00000000-0000-0000-0000-000000000000'::uuid))
             )
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $4"#,
        table = domain.entity_table()
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(after_created_at)
        .bind(after_id)
        .bind(BACKFILL_PAGE_SIZE)
        .fetch_all(pool)
        .await
        .map_err(failed)?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let Ok(created_at) = row.try_get::<DateTime<Utc>, _>("createdAt") else {
            continue;
        };
        out.push(EntityAnchors {
            id,
            created_at,
            declared_at: row.try_get("declaredAt").ok().flatten(),
            impact_started_at: row.try_get("impactStartedAt").ok().flatten(),
            first_paged_at: row.try_get("firstPagedAt").ok().flatten(),
            starts_at: row.try_get("startsAt").ok().flatten(),
            ends_at: row.try_get("endsAt").ok().flatten(),
        });
    }
    Ok(out)
}

async fn load_timelines_for_entities(
    pool: &PgPool,
    domain: MeasurementDomain,
    entity_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<TimelinePoint>>, HandlerError> {
    if entity_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let sql = format!(
        r#"SELECT "_id", "{entity_fk}" AS eid, "{state_fk}" AS sid,
                  COALESCE("startsAt", "createdAt") AS at_ts
           FROM "{table}"
           WHERE "{entity_fk}" = ANY($1::uuid[])
             AND "deletedAt" IS NULL
           ORDER BY COALESCE("startsAt", "createdAt") ASC, "_id" ASC"#,
        entity_fk = domain.entity_fk(),
        state_fk = domain.state_fk(),
        table = domain.timeline_table(),
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(entity_ids)
        .fetch_all(pool)
        .await
        .map_err(failed)?;

    let mut map: HashMap<Uuid, Vec<TimelinePoint>> = HashMap::new();
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let Ok(eid) = row.try_get::<Uuid, _>("eid") else {
            continue;
        };
        let Ok(sid) = row.try_get::<Uuid, _>("sid") else {
            continue;
        };
        let Ok(at) = row.try_get::<DateTime<Utc>, _>("at_ts") else {
            continue;
        };
        map.entry(eid).or_default().push(TimelinePoint {
            id,
            state_id: sid,
            at,
        });
    }
    Ok(map)
}

/// Executes one tick of `Measurement:Backfill` across all three measurement domains.
pub async fn run_measurement_backfill(
    deps: &ExecutorDeps,
    deadline: &ou_workers::execution::JobDeadline,
) -> Result<u64, HandlerError> {
    let mut total_values = 0u64;

    for domain in [
        MeasurementDomain::Incident,
        MeasurementDomain::Alert,
        MeasurementDomain::ScheduledMaintenance,
    ] {
        if deadline.has_passed() {
            break;
        }
        let pending = load_pending_measurements(&deps.pool, domain).await?;
        for def in pending {
            if deadline.has_passed() {
                break;
            }
            let states = load_project_states(&deps.pool, domain, def.project_id).await?;
            let mut cur_created = def.cursor_created_at;
            let mut cur_id = def.cursor_id;
            let mut completed = false;
            let mut pages_run = 0usize;

            while pages_run < MAX_PAGES_PER_RUN && !deadline.has_passed() {
                pages_run += 1;
                let entities =
                    load_entity_page(&deps.pool, domain, def.project_id, cur_created, cur_id)
                        .await?;
                if entities.is_empty() {
                    completed = true;
                    break;
                }
                let page_len = entities.len();
                let entity_ids: Vec<Uuid> = entities.iter().map(|e| e.id).collect();
                let timelines =
                    load_timelines_for_entities(&deps.pool, domain, &entity_ids).await?;
                let now = Utc::now();
                let version_ms = u64::try_from(now.timestamp_millis()).unwrap_or(1).max(1);

                let upsert_sql = format!(
                    r#"INSERT INTO "{val_table}" (
                           "_id", "createdAt", "updatedAt", "version", "projectId",
                           "{entity_fk}", "{def_fk}",
                           "startedAt", "endedAt", "valueInSeconds",
                           "status", "{start_tl_fk}", "{end_tl_fk}", "computedAt",
                           "createdByActorType"
                       ) VALUES (
                           $1, $11, $11, 1, $2,
                           $3, $4,
                           $5, $6, $7,
                           $8, $9, $10, $11,
                           'System'
                       )
                       ON CONFLICT ("{entity_fk}", "{def_fk}") DO UPDATE
                       SET "startedAt" = EXCLUDED."startedAt",
                           "endedAt" = EXCLUDED."endedAt",
                           "valueInSeconds" = EXCLUDED."valueInSeconds",
                           "status" = EXCLUDED."status",
                           "{start_tl_fk}" = EXCLUDED."{start_tl_fk}",
                           "{end_tl_fk}" = EXCLUDED."{end_tl_fk}",
                           "computedAt" = EXCLUDED."computedAt",
                           "updatedAt" = EXCLUDED."updatedAt""#,
                    val_table = domain.val_table(),
                    entity_fk = domain.entity_fk(),
                    def_fk = domain.def_fk(),
                    start_tl_fk = domain.start_timeline_fk(),
                    end_tl_fk = domain.end_timeline_fk(),
                );

                let mut ch_ndjson: Vec<u8> = Vec::new();
                for ent in &entities {
                    let tl = timelines.get(&ent.id).map_or(&[][..], Vec::as_slice);
                    let (start_ts, start_tl_id) = resolve_anchor_time(
                        &def.start_anchor_type,
                        def.start_state_id,
                        def.start_state_role.as_deref(),
                        def.start_occurrence.as_deref(),
                        ent,
                        tl,
                        &states,
                    );
                    let (end_ts, end_tl_id) = resolve_anchor_time(
                        &def.end_anchor_type,
                        def.end_state_id,
                        def.end_state_role.as_deref(),
                        def.end_occurrence.as_deref(),
                        ent,
                        tl,
                        &states,
                    );

                    let (status, value_secs): (&str, Option<i32>) = match (start_ts, end_ts) {
                        (Some(s), Some(e)) => {
                            let diff = (e - s).num_seconds().max(0);
                            ("Computed", Some(i32::try_from(diff).unwrap_or(i32::MAX)))
                        }
                        (Some(_), None) => ("Pending", None),
                        _ => ("NotApplicable", None),
                    };

                    let res = sqlx::query(sqlx::AssertSqlSafe(upsert_sql.as_str()))
                        .bind(Uuid::new_v4())
                        .bind(def.project_id)
                        .bind(ent.id)
                        .bind(def.id)
                        .bind(start_ts)
                        .bind(end_ts)
                        .bind(value_secs)
                        .bind(status)
                        .bind(start_tl_id)
                        .bind(end_tl_id)
                        .bind(now)
                        .execute(&deps.pool)
                        .await
                        .map_err(failed)?;
                    total_values = total_values.saturating_add(res.rows_affected());

                    // Emit MutableMetricItem point when ClickHouse is attached and value is computed.
                    if let (Some(secs), Some(metric_name), Some(end_time)) = (
                        value_secs,
                        def.metric_name.as_deref().filter(|s| !s.is_empty()),
                        end_ts,
                    ) {
                        if deps.clickhouse.is_some() {
                            let scaled = scale_metric_value(f64::from(secs), def.unit.as_deref());
                            let retention =
                                now + ChronoDuration::days(MUTABLE_METRIC_RETENTION_DAYS);
                            let mut attrs = sqlx::types::JsonValue::Object(Default::default());
                            if let JsonValue::Object(ref mut m) = attrs {
                                m.insert(
                                    "measurementId".to_string(),
                                    JsonValue::String(def.id.to_string()),
                                );
                                if let Some(ref k) = def.key {
                                    m.insert(
                                        "measurementKey".to_string(),
                                        JsonValue::String(k.clone()),
                                    );
                                }
                            }
                            let attr_keys: Vec<JsonValue> = match &attrs {
                                JsonValue::Object(m) => {
                                    let mut ks: Vec<String> = m.keys().cloned().collect();
                                    ks.sort();
                                    ks.into_iter().map(JsonValue::String).collect()
                                }
                                _ => Vec::new(),
                            };
                            let mut row = sqlx::types::JsonValue::Object(Default::default());
                            if let JsonValue::Object(ref mut m) = row {
                                m.insert(
                                    "_id".into(),
                                    JsonValue::String(Uuid::new_v4().to_string()),
                                );
                                m.insert("createdAt".into(), JsonValue::String(format_ch_dt(now)));
                                m.insert(
                                    "projectId".into(),
                                    JsonValue::String(def.project_id.to_string()),
                                );
                                m.insert(
                                    "primaryEntityId".into(),
                                    JsonValue::String(ent.id.to_string()),
                                );
                                m.insert(
                                    "primaryEntityType".into(),
                                    JsonValue::String(domain.primary_entity_type().to_string()),
                                );
                                m.insert("name".into(), JsonValue::String(metric_name.to_string()));
                                m.insert(
                                    "metricPointId".into(),
                                    JsonValue::String(format!("{}:{}", def.id, ent.id)),
                                );
                                m.insert("version".into(), JsonValue::Number(version_ms.into()));
                                m.insert("isDeleted".into(), JsonValue::Bool(false));
                                m.insert(
                                    "unit".into(),
                                    JsonValue::String(def.unit.clone().unwrap_or_default()),
                                );
                                m.insert(
                                    "metricPointType".into(),
                                    JsonValue::String("Gauge".to_string()),
                                );
                                m.insert("isMonotonic".into(), JsonValue::Bool(false));
                                m.insert(
                                    "time".into(),
                                    JsonValue::String(format_ch_dt64(end_time)),
                                );
                                m.insert(
                                    "startTime".into(),
                                    JsonValue::String(format_ch_dt64(start_ts.unwrap_or(end_time))),
                                );
                                m.insert(
                                    "timeUnixNano".into(),
                                    JsonValue::Number(
                                        end_time.timestamp_nanos_opt().unwrap_or(0).into(),
                                    ),
                                );
                                m.insert(
                                    "startTimeUnixNano".into(),
                                    JsonValue::Number(
                                        start_ts
                                            .unwrap_or(end_time)
                                            .timestamp_nanos_opt()
                                            .unwrap_or(0)
                                            .into(),
                                    ),
                                );
                                if let Some(num) = serde_json_number_f64(scaled) {
                                    m.insert("value".into(), num);
                                }
                                m.insert("attributes".into(), attrs);
                                m.insert("attributeKeys".into(), JsonValue::Array(attr_keys));
                                m.insert("entityKeys".into(), JsonValue::Array(Vec::new()));
                                m.insert(
                                    "retentionDate".into(),
                                    JsonValue::String(format_ch_dt(retention)),
                                );
                            }
                            let line = row.to_string();
                            ch_ndjson.extend_from_slice(line.as_bytes());
                            ch_ndjson.push(b'\n');
                        }
                    }
                }

                if !ch_ndjson.is_empty() {
                    if let Some(ref ch) = deps.clickhouse {
                        if let Err(err) = ch
                            .insert_json_each_row_bytes("MutableMetricItem", &ch_ndjson)
                            .await
                        {
                            tracing::warn!(
                                measurement_id = %def.id,
                                error = %err,
                                "Measurement:Backfill MutableMetricItem insert failed (PG values saved)"
                            );
                        }
                    }
                }

                if let Some(last) = entities.last() {
                    cur_created = Some(last.created_at);
                    cur_id = Some(last.id);
                }

                let finished_now = i64::try_from(page_len).unwrap_or(0) < BACKFILL_PAGE_SIZE;
                let progress_sql = format!(
                    r#"UPDATE "{table}"
                       SET "backfillCursorCreatedAt" = $3,
                           "backfillCursorId" = $4,
                           "backfillCompletedAt" = CASE WHEN $5 THEN $6 ELSE "backfillCompletedAt" END,
                           "updatedAt" = $6
                       WHERE "_id" = $1
                         AND "backfillRequestedAt" = $2
                         AND "deletedAt" IS NULL"#,
                    table = domain.def_table()
                );
                let cas = sqlx::query(sqlx::AssertSqlSafe(progress_sql.as_str()))
                    .bind(def.id)
                    .bind(def.backfill_requested_at)
                    .bind(cur_created)
                    .bind(cur_id)
                    .bind(finished_now)
                    .bind(Utc::now())
                    .execute(&deps.pool)
                    .await
                    .map_err(failed)?;
                if cas.rows_affected() == 0 {
                    // Measurement was edited or re-requested while we walked: stop immediately.
                    break;
                }
                if finished_now {
                    completed = true;
                    break;
                }
            }

            if completed && pages_run == 1 && cur_id.is_none() {
                // Project had 0 entities: stamp completion with CAS guard.
                let done_sql = format!(
                    r#"UPDATE "{table}"
                       SET "backfillCompletedAt" = $3,
                           "updatedAt" = $3
                       WHERE "_id" = $1
                         AND "backfillRequestedAt" = $2
                         AND "deletedAt" IS NULL"#,
                    table = domain.def_table()
                );
                let _ = sqlx::query(sqlx::AssertSqlSafe(done_sql.as_str()))
                    .bind(def.id)
                    .bind(def.backfill_requested_at)
                    .bind(Utc::now())
                    .execute(&deps.pool)
                    .await;
            }
        }
    }

    Ok(total_values)
}

fn serde_json_number_f64(v: f64) -> Option<sqlx::types::JsonValue> {
    if !v.is_finite() {
        return None;
    }
    let parsed: Result<JsonValue, _> = format!("{v:.6}").parse();
    parsed.ok()
}

// ============================================================================
// Post-Cutover Exception Backfill Helper (`#14436` Done-when #4)
// ============================================================================

/// Scans distinct `(projectId, primaryEntityId, primaryEntityType, fingerprint)` groups
/// from ClickHouse `ExceptionItemV3` and idempotently inserts any group missing in
/// PostgreSQL `"TelemetryException"` (`ON CONFLICT DO NOTHING`), turning post-cutover
/// raw exceptions into tracked issues once without duplicating existing ones.
pub async fn backfill_missing_telemetry_exceptions(
    deps: &ExecutorDeps,
    since: Option<DateTime<Utc>>,
) -> Result<u64, HandlerError> {
    let Some(ref ch) = deps.clickhouse else {
        return Ok(0);
    };

    let where_time = match since {
        Some(ts) => format!(" AND time >= '{}'", format_ch_dt(ts)),
        None => String::new(),
    };
    let sql = format!(
        "SELECT toString(projectId) AS projectId, \
                toString(primaryEntityId) AS primaryEntityId, \
                argMax(primaryEntityType, time) AS primaryEntityType, \
                fingerprint, \
                count() AS occuranceCount, \
                toUnixTimestamp64Milli(min(time)) AS firstSeenMs, \
                toUnixTimestamp64Milli(max(time)) AS lastSeenMs, \
                argMax(message, time) AS message, \
                argMax(exceptionType, time) AS exceptionType, \
                argMax(stackTrace, time) AS stackTrace, \
                argMin(release, time) AS firstSeenInRelease, \
                argMax(release, time) AS lastSeenInRelease, \
                argMax(environment, time) AS environment \
         FROM ExceptionItemV3 \
         WHERE fingerprint != ''{where_time} \
         GROUP BY projectId, primaryEntityId, fingerprint \
         LIMIT 50000"
    );

    let rows = ch
        .query_readonly_json_rows::<JsonValue>(&sql, 60)
        .await
        .map_err(|e| HandlerError::Failed(format!("ExceptionItemV3 backfill read failed: {e}")))?;

    let mut inserted = 0u64;
    let now = Utc::now();

    for r in rows {
        let project_id_str = r
            .get("projectId")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .trim();
        let entity_id_str = r
            .get("primaryEntityId")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .trim();
        let fingerprint = r
            .get("fingerprint")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .trim();
        let (Ok(project_id), Ok(primary_entity_id)) = (
            Uuid::parse_str(project_id_str),
            Uuid::parse_str(entity_id_str),
        ) else {
            continue;
        };
        if fingerprint.is_empty() {
            continue;
        }
        let primary_entity_type = r
            .get("primaryEntityType")
            .and_then(JsonValue::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("OpenTelemetry");
        let occ_count = r
            .get("occuranceCount")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
            })
            .unwrap_or(1)
            .clamp(1, i64::from(i32::MAX)) as i32;
        let first_seen = r
            .get("firstSeenMs")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
            })
            .and_then(DateTime::from_timestamp_millis)
            .unwrap_or(now);
        let last_seen = r
            .get("lastSeenMs")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
            })
            .and_then(DateTime::from_timestamp_millis)
            .unwrap_or(now);
        let opt_str = |k: &str| -> Option<String> {
            r.get(k)
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        };

        let res = sqlx::query(
            r#"INSERT INTO "TelemetryException" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "primaryEntityId", "primaryEntityType", "fingerprint",
                   "message", "exceptionType", "stackTrace",
                   "firstSeenAt", "lastSeenAt", "occuranceCount",
                   "firstSeenInRelease", "lastSeenInRelease", "environment",
                   "isResolved", "isArchived", "unhandled",
                   "createdByActorType"
               ) VALUES (
                   $1, $14, $14, 1, $2,
                   $3, $4, $5,
                   $6, $7, $8,
                   $9, $10, $11,
                   $12, $13, $15,
                   FALSE, FALSE, FALSE,
                   'System'
               )
               ON CONFLICT ("projectId", "primaryEntityId", "fingerprint") DO NOTHING"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(primary_entity_id)
        .bind(primary_entity_type)
        .bind(fingerprint)
        .bind(opt_str("message"))
        .bind(opt_str("exceptionType"))
        .bind(opt_str("stackTrace"))
        .bind(first_seen)
        .bind(last_seen)
        .bind(occ_count)
        .bind(opt_str("firstSeenInRelease"))
        .bind(opt_str("lastSeenInRelease"))
        .bind(now)
        .bind(opt_str("environment"))
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        inserted = inserted.saturating_add(res.rows_affected());
    }

    Ok(inserted)
}
