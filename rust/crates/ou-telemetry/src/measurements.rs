//! Measurements (`MeasurementEvaluator`, `<Record>MeasurementValueService`): how long an
//! incident, an alert or a scheduled maintenance event took between two moments its project
//! chose - from declared to acknowledged, from the first page to resolved.
//!
//! A value is worked out from the record and its state timeline alone, never from what was
//! kept before: a corrected time, a deleted row of the timeline or a state changed by the API
//! all come to the right value the next time it is worked out. One that cannot be says why:
//! its end is still to come, will never come, or came before its start.
//!
//! The values are rows the record's page shows; the recorded ones of the measurements that are
//! on are metrics too, one a record, replaced whole each time.

use crate::metric_catalog::{index_metric_name_service_name_map, MetricTypeEntry};
use chrono::{DateTime, Utc};
use ou_cache::ValkeyCacheBackend;
use ou_db_ch::mutable_metric::{replace_entity_mutable_metrics, MutableMetricPoint};
use ou_db_ch::{ClickHouseClient, ClickHouseError};
use ou_db_pg::PgService;
use ou_model_hooks::state_order::{
    reached_built_in, state_list_of_table, StateListDefinition, StateListRow,
};
use serde_json::Value;
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use uuid::Uuid;

/// How long a measurement's metrics are kept when the server's settings do not say
/// (`DEFAULT_METRIC_RETENTION_IN_DAYS`).
const DEFAULT_RETENTION_DAYS: i32 = 180;

/// A kind of record that is measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeasuredRecord {
    /// `Incident`
    Incident,
    /// `Alert`
    Alert,
    /// `ScheduledMaintenance`
    ScheduledMaintenance,
}

/// A moment a record holds: its name, which a measurement names it by and is shown by; the
/// column it is in; and whether one that is blank may still be filled in once the record has
/// ended - somebody records when the impact started, a page goes out in the morning.
type Moment = (&'static str, &'static str, bool);

impl MeasuredRecord {
    /// Every kind.
    pub const ALL: [Self; 3] = [Self::Incident, Self::Alert, Self::ScheduledMaintenance];

    /// The records' table, which the tables of their states, their measurements and the values
    /// are named after.
    pub fn table(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
            Self::ScheduledMaintenance => "ScheduledMaintenance",
        }
    }

    /// What a column naming one of them, or a state of theirs, starts with.
    fn column(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
            Self::ScheduledMaintenance => "scheduledMaintenance",
        }
    }

    fn moments(self) -> &'static [Moment] {
        match self {
            Self::Incident => &[
                (CREATED_AT, r#"r."createdAt""#, false),
                (
                    "Timeline Start",
                    r#"COALESCE(r."declaredAt", r."createdAt")"#,
                    false,
                ),
                ("Declared At", r#"r."declaredAt""#, false),
                ("Impact Started At", r#"r."impactStartedAt""#, true),
                ("First Paged At", r#"r."firstPagedAt""#, true),
                ("Postmortem Posted At", r#"r."postmortemPostedAt""#, true),
            ],
            Self::Alert => &[
                (CREATED_AT, r#"r."createdAt""#, false),
                ("Timeline Start", r#"r."createdAt""#, false),
                ("Impact Started At", r#"r."impactStartedAt""#, true),
                ("First Paged At", r#"r."firstPagedAt""#, true),
            ],
            Self::ScheduledMaintenance => &[
                (CREATED_AT, r#"r."createdAt""#, false),
                ("Timeline Start", r#"r."createdAt""#, false),
                ("Scheduled Starts At", r#"r."startsAt""#, false),
                ("Scheduled Ends At", r#"r."endsAt""#, false),
            ],
        }
    }

    /// What its metrics are told apart by beside the record: the attribute, and the column.
    fn dimensions(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Incident => &[
                ("incidentSeverityId", r#"s."_id"::text"#),
                ("incidentSeverityName", r#"s."name""#),
            ],
            Self::Alert => &[
                ("monitorId", r#"m."_id"::text"#),
                ("monitorName", r#"m."name""#),
                ("alertSeverityId", r#"s."_id"::text"#),
                ("alertSeverityName", r#"s."name""#),
            ],
            Self::ScheduledMaintenance => &[],
        }
    }

    /// The records those columns are read from.
    fn dimension_joins(self) -> &'static str {
        match self {
            Self::Incident => {
                r#"LEFT JOIN "IncidentSeverity" s ON s."_id" = r."incidentSeverityId" AND s."deletedAt" IS NULL"#
            }
            Self::Alert => {
                r#"LEFT JOIN "AlertSeverity" s ON s."_id" = r."alertSeverityId" AND s."deletedAt" IS NULL
                   LEFT JOIN "Monitor" m ON m."_id" = r."monitorId" AND m."deletedAt" IS NULL"#
            }
            Self::ScheduledMaintenance => "",
        }
    }
}

const CREATED_AT: &str = "Created At";
/// A measurement's end that is a state the record enters, or any state with a part in its life.
const STATE_ENTERED: &str = "State Entered";
const STATE_ROLE_ENTERED: &str = "State Role Entered";

/// What a measurement came to (`MeasurementStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Both ends are known.
    Recorded,
    /// One is still to come.
    Pending,
    /// One will never come.
    NotApplicable,
    /// The end came before the start: a time is wrong, and somebody needs to see it.
    Invalid,
}

impl Status {
    /// As it is kept.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recorded => "Recorded",
            Self::Pending => "Pending",
            Self::NotApplicable => "Not Applicable",
            Self::Invalid => "Invalid",
        }
    }
}

/// One end of a measurement, as its project chose it.
#[derive(Debug, Clone, Default)]
struct End {
    kind: String,
    /// The state, which deleting it takes away, with its name and its place in the list.
    state: Option<Uuid>,
    state_name: Option<String>,
    state_order: Option<i32>,
    role: String,
    /// The last time the state was entered, not the first.
    is_last: bool,
}

/// A measurement of a project's.
#[derive(Debug, Clone)]
struct Definition {
    id: Uuid,
    name: String,
    key: String,
    description: Option<String>,
    metric_name: String,
    unit: Option<String>,
    is_enabled: bool,
    start: End,
    end: End,
}

/// A record, as far as it is measured.
#[derive(Debug, Clone)]
struct Measured {
    id: Uuid,
    /// The moments it holds, in the order of [`MeasuredRecord::moments`].
    moments: Vec<Option<DateTime<Utc>>>,
    /// What its metrics carry beside the measurement.
    attributes: BTreeMap<String, String>,
    /// Its states, the first it was in first.
    timeline: Vec<Entry>,
}

/// One row of a record's state timeline.
#[derive(Debug, Clone)]
struct Entry {
    id: Uuid,
    state: Uuid,
    state_order: Option<i32>,
    /// The parts in a record's life it began with this row.
    roles: Vec<&'static str>,
    at: DateTime<Utc>,
}

/// What a measurement of a record came to.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Outcome {
    status: Status,
    message: Option<String>,
    started: Reached,
    ended: Reached,
    seconds: Option<i32>,
}

/// When an end was reached, and the row of the timeline it was reached by; blank when it was
/// not.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Reached {
    at: Option<DateTime<Utc>>,
    entry: Option<Uuid>,
}

/// Why an end is not known.
type Unknown = (Status, String);

impl End {
    /// What a sentence calls it.
    fn label(&self, record: MeasuredRecord) -> String {
        match self.kind.as_str() {
            STATE_ENTERED => self
                .state_name
                .clone()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "The chosen state".to_string()),
            STATE_ROLE_ENTERED => format!("The {} state", self.role.to_lowercase()),
            _ => self.moment(record).1 .0.to_string(),
        }
    }

    /// The moment of the record it is, with its place among them: when it was created, for a
    /// name it has none by.
    fn moment(&self, record: MeasuredRecord) -> (usize, Moment) {
        let moments = record.moments();
        let at = moments
            .iter()
            .position(|(name, ..)| *name == self.kind)
            .unwrap_or(0);
        (at, moments[at])
    }

    fn reached(&self, record: MeasuredRecord, of: &Measured) -> Result<Reached, Unknown> {
        let label = self.label(record);
        let is_of_state = self.kind == STATE_ENTERED;
        if !is_of_state && self.kind != STATE_ROLE_ENTERED {
            let (place, (_, _, may_come)) = self.moment(record);
            return match (of.moments.get(place).copied().flatten(), may_come) {
                (Some(at), _) => Ok(Reached {
                    at: Some(at),
                    entry: None,
                }),
                (None, true) => Err((
                    Status::Pending,
                    format!("{label} has not been recorded yet"),
                )),
                (None, false) => {
                    Err((Status::NotApplicable, format!("{label} was never recorded")))
                }
            };
        }
        if is_of_state && self.state.is_none() {
            let message =
                format!("The state this measurement's \"{label}\" pointed at has been deleted");
            return Err((Status::NotApplicable, message));
        }
        let mut matching = of.timeline.iter().filter(|entry| {
            if is_of_state {
                Some(entry.state) == self.state
            } else {
                entry.roles.contains(&self.role.as_str())
            }
        });
        let entry = if self.is_last {
            matching.next_back()
        } else {
            matching.next()
        };
        if let Some(entry) = entry {
            return Ok(Reached {
                at: Some(entry.at),
                entry: Some(entry.id),
            });
        }
        // A record only moves down its project's list of states, so one it has passed is not
        // entered any more. Any number of states may have a part, so a part is never ruled out.
        let current = of.timeline.last().and_then(|entry| entry.state_order);
        let is_passed = is_of_state
            && matches!((current, self.state_order), (Some(now), Some(this)) if now >= this);
        Err(if is_passed {
            (Status::NotApplicable, format!("{label} was skipped"))
        } else {
            (Status::Pending, format!("{label} has not been reached yet"))
        })
    }
}

impl Definition {
    /// What it comes to for a record (`MeasurementEvaluator.evaluateOne`).
    fn of(&self, record: MeasuredRecord, measured: &Measured) -> Outcome {
        let start = self.start.reached(record, measured);
        let end = self.end.reached(record, measured);
        let known = |end: &Result<Reached, Unknown>| end.clone().unwrap_or_default();
        let (started, ended) = (known(&start), known(&end));
        // An end that never comes outranks one that may: the whole can never be known.
        let unknown = [start.err(), end.err()];
        let unknown = unknown.iter().flatten();
        let never = |unknown: &&Unknown| unknown.0 == Status::NotApplicable;
        if let Some((status, message)) = unknown.clone().find(never).or(unknown.clone().next()) {
            return Outcome {
                status: *status,
                message: Some(message.clone()),
                started,
                ended,
                seconds: None,
            };
        }
        let took = match (started.at, ended.at) {
            (Some(started), Some(ended)) => (ended - started).num_milliseconds(),
            _ => 0,
        };
        if took < 0 {
            let message = format!(
                "{} precedes {} by {}",
                self.end.label(record),
                self.start.label(record),
                duration(rounded_seconds(-took)),
            );
            return Outcome {
                status: Status::Invalid,
                message: Some(message),
                started,
                ended,
                seconds: None,
            };
        }
        Outcome {
            status: Status::Recorded,
            message: None,
            started,
            ended,
            seconds: Some(i32::try_from(rounded_seconds(took)).unwrap_or(i32::MAX)),
        }
    }

    /// The metric of `outcome` for a record: the recorded ones of the measurements that are on.
    fn point(&self, outcome: &Outcome, of: &Measured) -> Option<MutableMetricPoint> {
        let seconds = outcome.seconds.filter(|_| self.is_enabled)?;
        let time = outcome.ended.at?;
        let mut attributes = of.attributes.clone();
        for (name, value) in [
            ("id", self.id.to_string()),
            ("key", self.key.clone()),
            ("name", self.name.clone()),
        ] {
            attributes.insert(format!("oneuptime.measurement.{name}"), value);
        }
        Some(MutableMetricPoint {
            name: self.metric_name.clone(),
            metric_point_id: format!("measurement:{}", self.id),
            metric_point_type: "Sum".to_string(),
            time,
            value: f64::from(seconds) / unit_of(self.unit.as_deref()).1,
            attributes,
        })
    }
}

fn rounded_seconds(milliseconds: i64) -> i64 {
    (milliseconds + 500).div_euclid(1_000)
}

/// "45s", "12m", "3h 5m", "2d 4h" (`formatDuration`).
fn duration(seconds: i64) -> String {
    let (minutes, hours, days) = (seconds / 60, seconds / 3_600, seconds / 86_400);
    let with_rest = |whole: String, rest: i64, unit: &str| {
        if rest == 0 {
            whole
        } else {
            format!("{whole} {rest}{unit}")
        }
    };
    match (minutes, hours, days) {
        (0, ..) => format!("{seconds}s"),
        (_, 0, _) => format!("{minutes}m"),
        (.., 0) => with_rest(format!("{hours}h"), minutes % 60, "m"),
        _ => with_rest(format!("{days}d"), hours % 24, "h"),
    }
}

/// The unit a measurement's metric is in, by any spelling of it, and its seconds
/// (`getMeasurementUnit`).
fn unit_of(unit: Option<&str>) -> (&'static str, f64) {
    match unit.unwrap_or_default().trim().to_lowercase().as_str() {
        "minutes" | "minute" | "mins" | "min" => ("minutes", 60.0),
        "hours" | "hour" | "hrs" | "hr" | "h" => ("hours", 3_600.0),
        "days" | "day" | "d" => ("days", 86_400.0),
        _ => ("seconds", 1.0),
    }
}

/// A project's states, and the parts each has in a record's life.
struct States {
    definition: &'static StateListDefinition,
    rows: Vec<StateListRow>,
}

impl States {
    /// The parts in a record's life that `state` is in: among them, the ones it is in by its own
    /// flags, or by its place in the list when it has none.
    fn roles_of(&self, record: MeasuredRecord, state: Uuid) -> Vec<&'static str> {
        let state = state.to_string();
        let Some(row) = self.rows.iter().find(|row| row.id == state) else {
            return Vec::new();
        };
        let has = |flag: &str| row.has(flag);
        let reached = reached_built_in(self.definition, &self.rows, row);
        let parts: [(&'static str, bool); 4] = if record == MeasuredRecord::ScheduledMaintenance {
            let (ongoing, ended, completed) = (
                has("isOngoingState"),
                has("isEndedState"),
                has("isResolvedState"),
            );
            let scheduled = has("isScheduledState");
            let is_of_its_own = row.flags.is_empty();
            let is_at = |flag: &str| is_of_its_own && reached == Some(flag);
            let is_in_progress = ongoing || is_at("isOngoingState");
            let has_started = ongoing
                || ended
                || completed
                || is_at("isOngoingState")
                || is_at("isEndedState")
                || is_at("isResolvedState");
            [
                ("Scheduled", scheduled && !(ongoing || ended || completed)),
                ("Ongoing", is_in_progress),
                ("Ended", has_started && !is_in_progress),
                ("Resolved", completed || is_at("isResolvedState")),
            ]
        } else {
            let resolved = has("isResolvedState") || reached == Some("isResolvedState");
            let acknowledged = has("isAcknowledgedState") || reached == Some("isAcknowledgedState");
            [
                ("Created", has("isCreatedState")),
                ("Acknowledged", acknowledged || resolved),
                ("Resolved", resolved),
                ("", false),
            ]
        };
        parts
            .into_iter()
            .filter(|(_, is_in)| *is_in)
            .map(|(role, _)| role)
            .collect()
    }

    /// The timeline of `rows` - a row's id, its state and its time - with the parts each row
    /// begins: one the row before was in already was begun then. The state a record is created
    /// in, or waits in, is a part of its own every time it is entered.
    fn timeline(
        &self,
        record: MeasuredRecord,
        mut rows: Vec<(Uuid, Uuid, DateTime<Utc>)>,
    ) -> Vec<Entry> {
        // The times alone do not order it: two rows corrected to one time are told by their ids.
        rows.sort_by_key(|(id, _, at)| (at.timestamp_millis(), *id));
        let mut before: Vec<&'static str> = Vec::new();
        rows.into_iter()
            .map(|(id, state, at)| {
                let now = self.roles_of(record, state);
                let roles = now
                    .iter()
                    .copied()
                    .filter(|role| {
                        matches!(*role, "Created" | "Scheduled") || !before.contains(role)
                    })
                    .collect();
                before = now;
                let state_id = state.to_string();
                let row = self.rows.iter().find(|row| row.id == state_id);
                Entry {
                    id,
                    state,
                    state_order: row.and_then(|row| row.order).map(|order| order as i32),
                    roles,
                    at,
                }
            })
            .collect()
    }
}

/// What [`recompute`] did.
#[derive(Debug, Default)]
pub struct Recomputed {
    /// How many values it kept.
    pub values: u64,
    /// Why ClickHouse did not take the metrics of some of them.
    pub unwritten: Option<ClickHouseError>,
}

/// Works out every measurement of the project for the records `ids` of it, keeps the values and
/// replaces their metrics (`recomputeFor<Record>`). Metrics that cannot be written cost the
/// charts, not the values: that is logged, and in what is returned. `valkey` is the server's
/// cache, in which the metrics' names are claimed once for every process.
pub async fn recompute(
    service: &PgService,
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    valkey: Option<&ValkeyCacheBackend>,
    record: MeasuredRecord,
    project: Uuid,
    ids: &[Uuid],
) -> Result<Recomputed, sqlx::Error> {
    let definitions = definitions(pool, record, project).await?;
    if definitions.is_empty() || ids.is_empty() {
        return Ok(Recomputed::default());
    }
    let records = records(pool, record, project, ids).await?;
    let outcomes: Vec<(&Measured, Vec<Outcome>)> = records
        .iter()
        .map(|measured| {
            let of = |definition: &Definition| definition.of(record, measured);
            (measured, definitions.iter().map(of).collect())
        })
        .collect();
    let mut recomputed = Recomputed {
        values: keep(pool, record, project, &definitions, &outcomes).await?,
        unwritten: None,
    };
    if let Some(clickhouse) = clickhouse {
        let names: BTreeSet<&str> = definitions
            .iter()
            .map(|definition| definition.metric_name.as_str())
            .filter(|name| !name.is_empty())
            .collect();
        let names: Vec<String> = names.into_iter().map(str::to_string).collect();
        if !names.is_empty() {
            let retention = retention_days(pool).await;
            let project_id = project.to_string();
            for (measured, outcomes) in &outcomes {
                let points: Vec<MutableMetricPoint> = definitions
                    .iter()
                    .zip(outcomes)
                    .filter(|(definition, _)| !definition.metric_name.is_empty())
                    .filter_map(|(definition, outcome)| definition.point(outcome, measured))
                    .collect();
                let written = replace_entity_mutable_metrics(
                    clickhouse,
                    &project_id,
                    record.table(),
                    &measured.id.to_string(),
                    &names,
                    &points,
                    i64::from(retention),
                )
                .await;
                if let Err(error) = written {
                    tracing::error!(
                        "the measurements of {} {} could not be written as metrics: {error}",
                        record.table(),
                        measured.id
                    );
                    recomputed.unwritten = Some(error);
                }
            }
            let recorded: Vec<MetricTypeEntry> = definitions
                .iter()
                .enumerate()
                .filter(|(at, definition)| {
                    definition.is_enabled
                        && outcomes
                            .iter()
                            .any(|(_, outcomes)| outcomes[*at].status == Status::Recorded)
                })
                .map(|(_, definition)| definition.metric_type())
                .collect();
            index_metric_name_service_name_map(pool, service, valkey, &project_id, &recorded).await;
        }
    }
    Ok(recomputed)
}

impl Definition {
    /// The metric as the project's catalog lists it, in the unit its values are in.
    fn metric_type(&self) -> MetricTypeEntry {
        let described = self.description.clone().filter(|text| !text.is_empty());
        MetricTypeEntry {
            name: self.metric_name.clone(),
            description: Some(described.unwrap_or_else(|| {
                format!("{}, a measurement defined for this project", self.name)
            })),
            unit: Some(unit_of(self.unit.as_deref()).0.to_string()),
            is_monotonic: None,
            aggregation_temporality: None,
            service_ids: Vec::new(),
        }
    }
}

async fn definitions(
    pool: &PgPool,
    record: MeasuredRecord,
    project: Uuid,
) -> Result<Vec<Definition>, sqlx::Error> {
    let table = record.table();
    let end = |which: &str, state: &str| {
        format!(
            r#"jsonb_build_object(
                 'kind', d."{which}AnchorType", 'state', d."{which}{table}StateId",
                 'stateName', {state}."name", 'stateOrder', {state}."order",
                 'role', d."{which}{table}StateRole",
                 'isLast', d."{which}StateOccurrence" = 'Last')"#
        )
    };
    let sql = format!(
        r#"SELECT d."_id", d."name", d."key", d."description", d."metricName", d."unit",
                  d."isEnabled", {}, {}
           FROM "{table}Measurement" d
           LEFT JOIN "{table}State" s ON s."_id" = d."start{table}StateId" AND s."deletedAt" IS NULL
           LEFT JOIN "{table}State" e ON e."_id" = d."end{table}StateId" AND e."deletedAt" IS NULL
           WHERE d."projectId" = $1 AND d."deletedAt" IS NULL
           ORDER BY d."createdAt", d."_id""#,
        end("start", "s"),
        end("end", "e"),
    );
    type Row = (
        Uuid,
        String,
        String,
        Option<String>,
        String,
        Option<String>,
        bool,
        Value,
        Value,
    );
    let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(project)
        .fetch_all(pool)
        .await?;
    Ok(rows
        .into_iter()
        .map(
            |(id, name, key, description, metric_name, unit, is_enabled, start, end)| Definition {
                id,
                name,
                key,
                description,
                metric_name,
                unit,
                is_enabled,
                start: End::read(&start),
                end: End::read(&end),
            },
        )
        .collect())
}

impl End {
    fn read(end: &Value) -> Self {
        let text = |name: &str| end[name].as_str().map(str::to_string);
        Self {
            kind: text("kind").unwrap_or_default(),
            state: text("state").and_then(|id| Uuid::parse_str(&id).ok()),
            state_name: text("stateName"),
            state_order: end["stateOrder"]
                .as_i64()
                .and_then(|order| i32::try_from(order).ok()),
            role: text("role").unwrap_or_default(),
            is_last: end["isLast"].as_bool().unwrap_or_default(),
        }
    }
}

async fn records(
    pool: &PgPool,
    record: MeasuredRecord,
    project: Uuid,
    ids: &[Uuid],
) -> Result<Vec<Measured>, sqlx::Error> {
    let (table, column) = (record.table(), record.column());
    let moments: Vec<&str> = record.moments().iter().map(|(_, sql, _)| *sql).collect();
    let dimensions: Vec<String> = record
        .dimensions()
        .iter()
        .map(|(name, sql)| format!("'{name}', {sql}"))
        .collect();
    let sql = format!(
        r#"SELECT r."_id", ARRAY[{}]::timestamptz[], jsonb_build_object({}),
                  ARRAY(SELECT l."name"::text FROM "{table}Label" rl
                        JOIN "Label" l ON l."_id" = rl."labelId" AND l."deletedAt" IS NULL
                        WHERE rl."{column}Id" = r."_id"),
                  r."customFields"
           FROM "{table}" r {}
           WHERE r."_id" = ANY($1) AND r."projectId" = $2 AND r."deletedAt" IS NULL
           ORDER BY r."createdAt", r."_id""#,
        moments.join(", "),
        dimensions.join(", "),
        record.dimension_joins(),
    );
    type Row = (
        Uuid,
        Vec<Option<DateTime<Utc>>>,
        Value,
        Vec<String>,
        Option<Value>,
    );
    let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(ids)
        .bind(project)
        .fetch_all(pool)
        .await?;

    let states = states(pool, record, project).await?;
    let sql = format!(
        r#"SELECT "{column}Id", "_id", "{column}StateId", "startsAt" FROM "{table}StateTimeline"
           WHERE "{column}Id" = ANY($1) AND "deletedAt" IS NULL AND "startsAt" IS NOT NULL"#
    );
    let entries: Vec<(Uuid, Uuid, Uuid, DateTime<Utc>)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(ids)
        .fetch_all(pool)
        .await?;
    let mut timelines: HashMap<Uuid, Vec<(Uuid, Uuid, DateTime<Utc>)>> = HashMap::new();
    for (of, id, state, at) in entries {
        timelines.entry(of).or_default().push((id, state, at));
    }
    Ok(rows
        .into_iter()
        .map(|(id, moments, dimensions, labels, custom_fields)| {
            let mut attributes = resource_attributes(&labels, custom_fields.as_ref());
            attributes.insert(format!("{column}Id"), id.to_string());
            attributes.insert("projectId".to_string(), project.to_string());
            for (name, value) in dimensions.as_object().into_iter().flatten() {
                if let Some(value) = value.as_str() {
                    attributes.insert(name.clone(), value.to_string());
                }
            }
            let rows = timelines.remove(&id).unwrap_or_default();
            Measured {
                id,
                moments,
                attributes,
                timeline: states.timeline(record, rows),
            }
        })
        .collect())
}

async fn states(
    pool: &PgPool,
    record: MeasuredRecord,
    project: Uuid,
) -> Result<States, sqlx::Error> {
    let table = format!("{}State", record.table());
    let definition = state_list_of_table(&table).ok_or_else(|| {
        sqlx::Error::Configuration(format!("{table} is no list of states").into())
    })?;
    let sql = format!(
        r#"SELECT to_jsonb(s) FROM "{table}" s WHERE s."projectId" = $1 AND s."deletedAt" IS NULL"#
    );
    let rows: Vec<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(project)
        .fetch_all(pool)
        .await?;
    Ok(States {
        definition,
        rows: rows
            .iter()
            .filter_map(Value::as_object)
            .map(|row| ou_model_hooks::state_order::to_state_list_row(definition, row))
            .collect(),
    })
}

/// Keeps what each measurement came to for each record in one statement. Every part is
/// written, the blank ones too: a value that was recorded and is not any more must not stay.
async fn keep(
    pool: &PgPool,
    record: MeasuredRecord,
    project: Uuid,
    definitions: &[Definition],
    outcomes: &[(&Measured, Vec<Outcome>)],
) -> Result<u64, sqlx::Error> {
    let (table, column) = (record.table(), record.column());
    let sql = format!(
        r#"INSERT INTO "{table}MeasurementValue" (
               "_id", "version", "projectId", "{column}Id", "{column}MeasurementId", "startedAt",
               "endedAt", "valueInSeconds", "status", "statusMessage",
               "start{table}StateTimelineId", "end{table}StateTimelineId", "computedAt",
               "createdByActorType")
           SELECT uuid_generate_v4(), 1, $1, v.*, now(), 'System'
           FROM UNNEST($2::uuid[], $3::uuid[], $4::timestamptz[], $5::timestamptz[], $6::int[],
                       $7::text[], $8::text[], $9::uuid[], $10::uuid[]) v
           ON CONFLICT ("{column}Id", "{column}MeasurementId") DO UPDATE SET
               "startedAt" = EXCLUDED."startedAt", "endedAt" = EXCLUDED."endedAt",
               "valueInSeconds" = EXCLUDED."valueInSeconds", "status" = EXCLUDED."status",
               "statusMessage" = EXCLUDED."statusMessage",
               "start{table}StateTimelineId" = EXCLUDED."start{table}StateTimelineId",
               "end{table}StateTimelineId" = EXCLUDED."end{table}StateTimelineId",
               "computedAt" = EXCLUDED."computedAt", "updatedAt" = now()"#
    );
    let rows = || {
        outcomes.iter().flat_map(|(measured, outcomes)| {
            let of = definitions.iter().zip(outcomes);
            of.map(move |(definition, outcome)| (measured.id, definition.id, outcome))
        })
    };
    let each = |read: fn(&Outcome) -> Reached| rows().map(move |(.., outcome)| read(outcome));
    let written = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project)
        .bind(rows().map(|(id, ..)| id).collect::<Vec<_>>())
        .bind(rows().map(|(_, id, _)| id).collect::<Vec<_>>())
        .bind(each(|o| o.started).map(|r| r.at).collect::<Vec<_>>())
        .bind(each(|o| o.ended).map(|r| r.at).collect::<Vec<_>>())
        .bind(rows().map(|(.., o)| o.seconds).collect::<Vec<_>>())
        .bind(
            rows()
                .map(|(.., o)| o.status.as_str())
                .collect::<Vec<&str>>(),
        )
        .bind(
            rows()
                .map(|(.., o)| o.message.clone())
                .collect::<Vec<Option<String>>>(),
        )
        .bind(each(|o| o.started).map(|r| r.entry).collect::<Vec<_>>())
        .bind(each(|o| o.ended).map(|r| r.entry).collect::<Vec<_>>())
        .execute(pool)
        .await?;
    Ok(written.rows_affected())
}

/// How long the server keeps monitors' metrics, which these are kept as long as.
pub async fn retention_days(pool: &PgPool) -> i32 {
    let days: Result<Option<Option<i32>>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT "monitorMetricRetentionInDays" FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(Uuid::nil())
    .fetch_optional(pool)
    .await;
    match days {
        Ok(days) => days.flatten().unwrap_or(DEFAULT_RETENTION_DAYS),
        Err(error) => {
            tracing::error!("how long the server keeps metrics could not be read: {error}");
            DEFAULT_RETENTION_DAYS
        }
    }
}

/// The longest value an attribute is given (`MAX_ATTRIBUTE_VALUE_LENGTH`).
const MAX_VALUE_LENGTH: usize = 512;

/// A record's labels and custom fields as its metrics' attributes
/// (`MetricResourceAttributeUtil.getResourceAttributes`): the label "product:Checkout" is
/// `oneuptime.label.product` with the value "Checkout", a bare one has the value "true", and
/// two of one key are listed together.
pub fn resource_attributes(
    labels: &[String],
    custom_fields: Option<&Value>,
) -> BTreeMap<String, String> {
    let mut by_key: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for label in labels {
        let (key, value) = label.trim().split_once(':').unwrap_or((label.trim(), ""));
        let Some(key) = key_segment(key) else {
            continue;
        };
        let values = by_key.entry(key).or_default();
        if !value.trim().is_empty() {
            values.insert(cut(value.trim()));
        }
    }
    let mut attributes: BTreeMap<String, String> = by_key
        .into_iter()
        .map(|(key, values)| {
            let value = if values.is_empty() {
                "true".to_string()
            } else {
                cut(&values.into_iter().collect::<Vec<_>>().join(", "))
            };
            (format!("oneuptime.label.{key}"), value)
        })
        .collect();
    let fields = custom_fields.and_then(Value::as_object);
    for (name, value) in fields.into_iter().flatten() {
        if let (Some(key), Some(value)) = (key_segment(name), attribute_value(value, 0)) {
            attributes
                .entry(format!("oneuptime.customField.{key}"))
                .or_insert(value);
        }
    }
    attributes
}

/// `name` as a part of an attribute's key: in lower case, each run of ASCII characters that are
/// neither letters nor digits one "_", none at its ends. `None` when nothing is left.
fn key_segment(name: &str) -> Option<String> {
    let mut key = String::new();
    for c in name.trim().to_lowercase().chars() {
        if !c.is_ascii() || c.is_ascii_alphanumeric() {
            key.push(c);
        } else if !key.ends_with('_') {
            key.push('_');
        }
    }
    let key = key.trim_matches('_');
    (!key.is_empty()).then(|| key.to_string())
}

/// A custom field's value as an attribute's: none for a blank one.
fn attribute_value(value: &Value, depth: u8) -> Option<String> {
    /// How deep a list in a list is still written out as its values.
    const MAX_DEPTH: u8 = 2;
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.trim()).filter(|text| !text.is_empty()).map(cut),
        Value::Bool(_) | Value::Number(_) => Some(value.to_string()),
        Value::Array(items) if depth < MAX_DEPTH => {
            let parts: Vec<String> = items
                .iter()
                .filter_map(|item| attribute_value(item, depth + 1))
                .collect();
            (!parts.is_empty()).then(|| cut(&parts.join(", ")))
        }
        Value::Array(items) if items.is_empty() => None,
        Value::Object(fields) if fields.is_empty() => None,
        Value::Array(_) | Value::Object(_) => Some(cut(&value.to_string())),
    }
}

fn cut(text: &str) -> String {
    text.chars().take(MAX_VALUE_LENGTH).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_model_hooks::state_order::to_state_list_row;
    use serde_json::json;

    #[test]
    fn a_duration_is_said_by_its_two_largest_parts() {
        let said: Vec<String> = [45, 725, 7_200, 11_100, 187_200, 172_800]
            .into_iter()
            .map(duration)
            .collect();
        assert_eq!(said, ["45s", "12m", "2h", "3h 5m", "2d 4h", "2d"]);
        assert_eq!(rounded_seconds(1_499), 1);
        assert_eq!(rounded_seconds(1_500), 2);
    }

    #[test]
    fn labels_and_custom_fields_are_attributes_by_one_spelling() {
        let labels = ["product: Search", "Product:Checkout", "critical!", ": x"];
        let labels = labels.map(str::to_string);
        let fields = json!({
            "Root Cause": " Deploy ", "Regions": ["eu", "us", null], "Notes": "", "Cost": 12.5,
            "Extra": {},
        });
        let said = resource_attributes(&labels, Some(&fields));
        let said: Vec<(&str, &str)> = said
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        assert_eq!(
            said,
            [
                ("oneuptime.customField.cost", "12.5"),
                ("oneuptime.customField.regions", "eu, us"),
                ("oneuptime.customField.root_cause", "Deploy"),
                ("oneuptime.label.critical", "true"),
                ("oneuptime.label.product", "Checkout, Search"),
            ]
        );
    }

    /// The parts each row of a timeline through `states` - a name and its flags, in order -
    /// begins.
    fn begun(
        record: MeasuredRecord,
        states: &[&[&str]],
        through: &[usize],
    ) -> Vec<Vec<&'static str>> {
        let table = format!("{}State", record.table());
        let Some(definition) = state_list_of_table(&table) else {
            return Vec::new();
        };
        let id = |at: usize| Uuid::from_u128(at as u128 + 1);
        let rows = states
            .iter()
            .enumerate()
            .filter_map(|(at, flags)| {
                let mut state = json!({ "_id": id(at), "order": at + 1 });
                for flag in *flags {
                    state[*flag] = json!(true);
                }
                state
                    .as_object()
                    .map(|state| to_state_list_row(definition, state))
            })
            .collect();
        let states = States { definition, rows };
        let entries = through
            .iter()
            .enumerate()
            .map(|(at, state)| {
                let time = DateTime::from_timestamp(at as i64 * 60, 0).unwrap_or_default();
                (Uuid::from_u128(100 + at as u128), id(*state), time)
            })
            .collect();
        let timeline = states.timeline(record, entries);
        timeline.into_iter().map(|entry| entry.roles).collect()
    }

    #[test]
    fn a_part_of_a_records_life_begins_where_it_was_not_in_it() {
        // Identified, Acknowledged, one of the project's own, Resolved, another of its own.
        let incident: [&[&str]; 5] = [
            &["isCreatedState"],
            &["isAcknowledgedState"],
            &[],
            &["isResolvedState"],
            &[],
        ];
        assert_eq!(
            begun(MeasuredRecord::Incident, &incident, &[0, 2, 3, 4, 1, 4]),
            [
                vec!["Created"],
                // Past Acknowledged counts as acknowledged, and past Resolved as resolved.
                vec!["Acknowledged"],
                vec!["Resolved"],
                vec![],
                vec![],
                vec!["Resolved"],
            ]
        );
        // Scheduled, Ongoing, one of its own, one that is Ended and Completed.
        let maintenance: [&[&str]; 4] = [
            &["isScheduledState"],
            &["isOngoingState"],
            &[],
            &["isEndedState", "isResolvedState"],
        ];
        assert_eq!(
            begun(
                MeasuredRecord::ScheduledMaintenance,
                &maintenance,
                &[0, 1, 2, 3]
            ),
            [
                vec!["Scheduled"],
                vec!["Ongoing"],
                vec![],
                vec!["Ended", "Resolved"],
            ]
        );
    }
}
