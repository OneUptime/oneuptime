//! The circuit breaker: should a pipeline run, given the tables it reads? (Node's
//! `DataCircuitBreaker.ts`, its rule and its words, at `9d77202ce4e`).
//!
//! A pipeline step asks before it runs, with a project API key, and is told go, or stop with why.
//! It decides from what is known - the tables its caller may read, their checks as their alerts
//! stand and, when asked to, how fresh they are - so it is a read; a request that names a
//! pipeline keeps its answer on the pipeline, as the pipeline's own report. While Data
//! Observability is switched off it answers go and keeps nothing: switching a product off never
//! stops what runs elsewhere.
//!
//! A go is said of every table the pipeline reads and of every check of them, however many there
//! are: the tables are judged page after page, and the database names the checks that may be
//! failing, so those that pass never stand in front of one that fails.

use crate::data_observability::attention::{
    check_health, columns, find, late_by_seconds, CHECK_HEALTH_COLUMNS,
};
use crate::data_observability::js::js_trim;
use crate::data_observability::metric_rows::{write_metric_rows, MetricRowsWriter};
use crate::data_observability::pipeline_schedule_check::{
    pipeline_metric_row, DataPipelineRow, PipelineScheduleValue, CIRCUIT_BREAKER_STOPPED_METRIC,
    DATA_PIPELINE_METRICS,
};
use crate::data_observability::read_scope::{any_of, db, iso, query, row, table, ReadScope};
use crate::data_observability::stores::compare_names;
use crate::security_event_alerting::{unresolved_state_ids, SecurityRecordKind};
use chrono::{DateTime, Utc};
use ou_database_agent::js::{is_js_uuid, js_number, utf16_len};
use ou_db_pg::data_check_health::{DataCheckHealth, DBT_TEST_CHECK_TYPE, DBT_TEST_FAILED_STATUS};
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_db_pg::{relation_id, DbError, PgRow, PgService, COUNT_BY_GROUP_MAX_GROUPS};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

/// The most tables one request names.
const MAX_TABLES: usize = 50;
/// The most reasons one answer gives, and a pipeline keeps.
const MAX_REASONS: usize = 20;
/// The longest name of a table or pipeline a request may give.
const MAX_REFERENCE_LENGTH: usize = 500;
/// How many tables, or checks that may be failing, are read at once: as many as one grouped count
/// tells apart. Page follows page until all are read, so this limits no answer.
const PAGE: usize = COUNT_BY_GROUP_MAX_GROUPS;
/// The most pipelines of one name an answer tells apart.
const MAX_BY_NAME: usize = 5;
/// The most pipelines a name is looked for among.
const MAX_SAME_NAME: i64 = 1_000;
/// The no-break space between a number and its unit.
const NO_BREAK_SPACE: char = '\u{00A0}';

/// Why a circuit breaker said stop: one failing check, or one late table
/// (`DataCircuitBreakerReason`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopReason {
    /// The failing check, by name and id; none for a late table.
    pub check: Option<(String, Option<Uuid>)>,
    /// The table.
    pub data_asset_id: Uuid,
    /// Its `schema.table` key.
    pub table: String,
    /// The database it is in, by name.
    pub database: Option<String>,
    /// How long a late table has been late.
    pub late_by_seconds: i64,
}

impl StopReason {
    fn to_json(&self) -> Value {
        let kind = if self.check.is_some() {
            "Check Failing"
        } else {
            "Table Late"
        };
        json!({
            "kind": kind,
            "dataAssetId": self.data_asset_id.to_string(),
            "table": self.table,
            "database": self.database,
            "check": self.check.as_ref().map(|(name, _)| name),
            "dataCheckId": self.check.as_ref().and_then(|(_, id)| *id).map(|id| id.to_string()),
            "lateBySeconds": self.late_by_seconds,
        })
    }

    /// The reason as a sentence (`describeDataCircuitBreakerReason`).
    fn describe(&self) -> String {
        let table = match self.database.as_deref().filter(|name| !name.is_empty()) {
            Some(database) => format!("{} ({database})", self.table),
            None => self.table.clone(),
        };
        match &self.check {
            Some((name, _)) => {
                let name = if name.is_empty() { "of it" } else { name };
                format!("The check {name} is failing on {table}.")
            }
            None => format!(
                "{table} is late by {}.",
                describe_lateness(self.late_by_seconds)
            ),
        }
    }
}

/// The reasons a pipeline keeps, read back whatever the column holds
/// (`readDataCircuitBreakerReasons`).
pub fn read_stop_reasons(value: Option<&Value>) -> Vec<StopReason> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|reason| {
            let text = |name: &str| reason.get(name).and_then(Value::as_str);
            let id = |name: &str| {
                text(name)
                    .filter(|id| is_js_uuid(id))
                    .and_then(|id| Uuid::parse_str(id).ok())
            };
            let check = match text("kind")? {
                "Check Failing" => Some((
                    text("check").unwrap_or_default().to_string(),
                    id("dataCheckId"),
                )),
                "Table Late" => None,
                _ => return None,
            };
            let late = js_number(reason.get("lateBySeconds"));
            Some(StopReason {
                check,
                data_asset_id: id("dataAssetId")?,
                table: text("table")?.to_string(),
                database: text("database").map(str::to_string),
                late_by_seconds: if late.is_finite() && late > 0.0 {
                    late.floor() as i64
                } else {
                    0
                },
            })
        })
        .take(MAX_REASONS)
        .collect()
}

/// How long a table has been late, in the largest unit that says it (`describeLateness`).
fn describe_lateness(seconds: i64) -> String {
    let rounded = |value: i64, per: i64| ((value as f64) / (per as f64)).round() as i64;
    let said = |count: i64, unit: &str| {
        let plural = if count == 1 { "" } else { "s" };
        format!("{count}{NO_BREAK_SPACE}{unit}{plural}")
    };
    let minutes = rounded(seconds, 60).max(1);
    if minutes < 60 {
        return said(minutes, "minute");
    }
    let hours = rounded(minutes, 60);
    if hours < 48 {
        return said(hours, "hour");
    }
    format!("{}{NO_BREAK_SPACE}days", rounded(hours, 24))
}

/// A stop's first reason, and how many more there are (`describeStop`).
pub fn describe_stop(reasons: &[StopReason]) -> Option<String> {
    let first = reasons.first()?.describe();
    Some(match reasons.len() {
        1 => first,
        2 => format!("{first} 1 more reason."),
        count => format!("{first} {} more reasons.", count - 1),
    })
}

/// What a request asks (`DataCircuitBreakerRequest`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CircuitBreakerRequest {
    /// The pipeline by its ID, its `namespace/name`, or its name alone.
    pub pipeline: Option<String>,
    /// Tables by their `schema.table` key, their name alone, or their ID.
    pub tables: Vec<String>,
    /// Whether a late table stops the run; none leaves it to the pipeline's setting.
    pub stops_on_late_tables: Option<bool>,
    /// Whether the answer is not kept on the pipeline.
    pub is_dry_run: bool,
    /// Whether a stop is answered with HTTP 412, for a step that reads only the status code.
    pub fail_with_status_code: bool,
}

fn refuse<T>(why: impl Into<String>) -> Result<T, DbError> {
    Err(DbError::BadData(why.into()))
}

fn read_reference(value: &Value, what: &str) -> Result<String, DbError> {
    let Some(text) = value.as_str() else {
        return refuse(format!("Name each {what} as text: its ID, or its name."));
    };
    let reference = js_trim(text);
    if utf16_len(reference) > MAX_REFERENCE_LENGTH {
        return refuse(format!(
            "A {what} name is at most {MAX_REFERENCE_LENGTH} characters."
        ));
    }
    Ok(reference.to_string())
}

impl CircuitBreakerRequest {
    /// The request `body` makes (`readDataCircuitBreakerRequest`): a malformed one is refused,
    /// never read as one that asks for less.
    pub fn read(body: &Value) -> Result<Self, DbError> {
        let given = |name: &str| body.get(name).filter(|value| !value.is_null());
        let pipeline = given("pipeline")
            .map(|pipeline| read_reference(pipeline, "pipeline"))
            .transpose()?
            .filter(|reference| !reference.is_empty());
        let mut tables: Vec<String> = Vec::new();
        match given("tables") {
            None => {}
            Some(Value::Array(names)) => {
                for name in names {
                    let reference = read_reference(name, "table")?;
                    if !reference.is_empty() && !tables.contains(&reference) {
                        tables.push(reference);
                    }
                }
            }
            Some(_) => {
                return refuse(
                    "Name the tables as a list: each its schema.table key, its name, or its ID.",
                )
            }
        }
        if tables.len() > MAX_TABLES {
            return refuse(format!("Name at most {MAX_TABLES} tables in one request."));
        }
        if pipeline.is_none() && tables.is_empty() {
            return refuse("Name the pipeline that is about to run, or the tables it reads.");
        }
        let stops_on_late_tables = match given("stopsOnLateTables") {
            None => None,
            Some(Value::Bool(stops)) => Some(*stops),
            Some(_) => return refuse("Send stopsOnLateTables as true or false, or leave it out to use the pipeline's setting."),
        };
        Ok(Self {
            pipeline,
            tables,
            stops_on_late_tables,
            is_dry_run: body.get("dryRun") == Some(&Value::Bool(true)),
            fail_with_status_code: body.get("failWithStatusCode") == Some(&Value::Bool(true)),
        })
    }
}

/// A table as the rule reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Input {
    data_asset_id: Uuid,
    table: String,
    database: Option<String>,
    freshness: &'static str,
    late_by_seconds: i64,
    check_count: u64,
    failing_checks: Vec<(String, Uuid)>,
}

/// Why the run should not go ahead: failing checks, then late tables, the latest first; none when
/// it may (`decideDataCircuitBreaker`).
fn reasons_to_stop(inputs: &[Input], stops_on_late_tables: bool) -> Vec<StopReason> {
    let mut failing: Vec<StopReason> = Vec::new();
    let mut late: Vec<StopReason> = Vec::new();
    for input in inputs {
        let of_table = |check, late_by_seconds| StopReason {
            check,
            data_asset_id: input.data_asset_id,
            table: input.table.clone(),
            database: input.database.clone(),
            late_by_seconds,
        };
        for (name, id) in &input.failing_checks {
            failing.push(of_table(Some((name.clone(), Some(*id))), 0));
        }
        if stops_on_late_tables && input.freshness == "Late" {
            late.push(of_table(None, input.late_by_seconds.max(0)));
        }
    }
    let check_name = |reason: &StopReason| {
        reason
            .check
            .as_ref()
            .map(|(name, _)| name.clone())
            .unwrap_or_default()
    };
    failing.sort_by(|a, b| {
        compare_names(&a.table, &b.table)
            .then_with(|| compare_names(&check_name(a), &check_name(b)))
    });
    late.sort_by(|a, b| {
        b.late_by_seconds
            .cmp(&a.late_by_seconds)
            .then_with(|| compare_names(&a.table, &b.table))
    });
    failing.extend(late);
    failing.truncate(MAX_REASONS);
    failing
}

/// A pipeline a request names.
#[derive(Debug, Clone)]
struct Pipeline {
    id: Uuid,
    name: String,
    namespace: String,
    key: String,
    stops_on_late_tables: bool,
    stopped_at: Option<DateTime<Utc>>,
}

/// What the breaker answers, before it is written as the pages and steps read it.
struct Answer<'a> {
    reasons: Vec<StopReason>,
    inputs: Vec<Input>,
    not_found: Vec<String>,
    stops_on_late_tables: bool,
    pipeline: Option<&'a Pipeline>,
    is_recorded: bool,
    is_switched_off: bool,
    checked_at: DateTime<Utc>,
}

impl Answer<'_> {
    /// The answer in a few plain sentences, for the step's log
    /// (`formatDataCircuitBreakerAnswer`).
    fn in_words(&self) -> String {
        if self.is_switched_off {
            return "Go: Data Observability is switched off on this server, so nothing was checked."
                .to_string();
        }
        let name = self
            .pipeline
            .map_or("the pipeline", |pipeline| &pipeline.name);
        let mut lines: Vec<String> = Vec::new();
        if !self.reasons.is_empty() {
            lines.push(format!("Stop: {name} should not run."));
            lines.extend(self.reasons.iter().map(StopReason::describe));
        } else {
            lines.push(match self.inputs.as_slice() {
                [] => format!("Go: {name} may run, but OneUptime knows none of the tables it reads yet, so nothing was checked."),
                [one] if self.stops_on_late_tables => format!(
                    "Go: {name} may run. The table it reads, {}, has no failing check and is not late.",
                    one.table
                ),
                [one] => format!(
                    "Go: {name} may run. The table it reads, {}, has no failing check.",
                    one.table
                ),
                many if self.stops_on_late_tables => format!(
                    "Go: {name} may run. None of the {} tables it reads has a failing check or is late.",
                    many.len()
                ),
                many => format!(
                    "Go: {name} may run. None of the {} tables it reads has a failing check.",
                    many.len()
                ),
            });
        }
        if !self.not_found.is_empty() {
            lines.push(format!(
                "Not found, so not checked: {}. Check each name, and that the API key may read the table.",
                self.not_found.join(", ")
            ));
        }
        lines.join(" ")
    }

    fn to_json(&self) -> Value {
        let mut tables: Vec<&Input> = self.inputs.iter().collect();
        tables.sort_by(|a, b| compare_names(&a.table, &b.table));
        json!({
            "verdict": if self.reasons.is_empty() { "go" } else { "stop" },
            "reasons": self.reasons.iter().map(StopReason::to_json).collect::<Vec<_>>(),
            "tables": tables
                .into_iter()
                .map(|input| json!({
                    "dataAssetId": input.data_asset_id.to_string(),
                    "table": input.table,
                    "database": input.database,
                    "freshness": input.freshness,
                    "lateBySeconds": input.late_by_seconds,
                    "checkCount": input.check_count,
                    "failingCheckCount": input.failing_checks.len(),
                }))
                .collect::<Vec<_>>(),
            "notFound": self.not_found,
            "stopsOnLateTables": self.stops_on_late_tables,
            "pipeline": self.pipeline.map(|pipeline| json!({
                "dataPipelineId": pipeline.id.to_string(),
                "name": pipeline.name,
                "namespace": pipeline.namespace,
            })),
            "isRecorded": self.is_recorded,
            "isSwitchedOff": self.is_switched_off,
            "checkedAt": iso(self.checked_at),
            "answer": self.in_words(),
        })
    }
}

/// Go, having checked nothing: Data Observability is switched off on the server
/// (`getSwitchedOffAnswer`).
pub fn switched_off_answer(request: &CircuitBreakerRequest, now: DateTime<Utc>) -> Value {
    Answer {
        reasons: Vec::new(),
        inputs: Vec::new(),
        not_found: Vec::new(),
        stops_on_late_tables: request.stops_on_late_tables == Some(true),
        pipeline: None,
        is_recorded: false,
        is_switched_off: true,
        checked_at: now,
    }
    .to_json()
}

/// The breaker, asked by a caller of what they may read.
#[derive(Debug)]
pub struct CircuitBreaker<'a> {
    /// The records' service, hooks and all.
    pub service: &'a PgService,
    /// The database.
    pub pool: &'a PgPool,
    /// What the caller may read.
    pub scope: &'a ReadScope<'a>,
    /// Where the answer's metric goes; none where no telemetry database is connected.
    pub writer: Option<&'a dyn MetricRowsWriter>,
    /// Now.
    pub now: DateTime<Utc>,
}

impl CircuitBreaker<'_> {
    /// Should the run go ahead (`DataCircuitBreaker.check`)?
    pub async fn ask(&self, request: &CircuitBreakerRequest) -> Result<Value, DbError> {
        let pipeline = match &request.pipeline {
            Some(reference) => Some(self.find_pipeline(reference).await?),
            None => None,
        };
        let mut ids: BTreeSet<Uuid> = BTreeSet::new();
        if let Some(pipeline) = &pipeline {
            ids.extend(self.inputs_of(pipeline.id).await?);
        }
        let mut not_found = Vec::new();
        for reference in &request.tables {
            let found = self.find_tables(reference).await?;
            if found.is_empty() {
                not_found.push(reference.clone());
            }
            ids.extend(found);
        }
        let stops_on_late_tables = request.stops_on_late_tables.unwrap_or_else(|| {
            pipeline
                .as_ref()
                .is_some_and(|pipeline| pipeline.stops_on_late_tables)
        });
        let ids: Vec<Uuid> = ids.into_iter().collect();
        let inputs = self.read_inputs(&ids).await?;
        let reasons = reasons_to_stop(&inputs, stops_on_late_tables);
        let is_recorded = pipeline.is_some() && !request.is_dry_run;
        if let (Some(pipeline), true) = (&pipeline, is_recorded) {
            self.record(pipeline, &reasons).await?;
        }
        Ok(Answer {
            reasons,
            inputs,
            not_found,
            stops_on_late_tables,
            pipeline: pipeline.as_ref(),
            is_recorded,
            is_switched_off: false,
            checked_at: self.now,
        }
        .to_json())
    }

    /// The pipelines of a name that the caller may read, the last run first.
    async fn pipelines_named(&self, column: &str, value: &str) -> Result<Vec<Uuid>, DbError> {
        let condition = if column == "_id" {
            r#""_id"::text = lower($2)"#.to_string()
        } else {
            format!(r#"lower("{column}") = lower($2)"#)
        };
        let sql = format!(
            r#"SELECT "_id" FROM "DataPipeline"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND {condition}
               ORDER BY "lastRunStartedAt" DESC NULLS LAST, "_id" ASC LIMIT $3"#
        );
        let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(self.scope.project_id)
            .bind(value)
            .bind(MAX_SAME_NAME)
            .fetch_all(self.pool)
            .await
            .map_err(db)?;
        let readable = self.scope.readable_pipelines(self.service, &ids).await?;
        Ok(ids
            .into_iter()
            .filter(|id| readable.contains(id))
            .take(MAX_BY_NAME)
            .collect())
    }

    /// The pipeline a reference names, of those the caller may read (`findPipeline`): by its ID,
    /// its `namespace/name` key, or its name alone. A name two namespaces share names both, so the
    /// step can say which it is.
    async fn find_pipeline(&self, reference: &str) -> Result<Pipeline, DbError> {
        let mut ids = if is_js_uuid(reference) {
            self.pipelines_named("_id", reference).await?
        } else {
            self.pipelines_named("pipelineKey", reference).await?
        };
        if ids.is_empty() && !is_js_uuid(reference) {
            ids = self.pipelines_named("jobName", reference).await?;
        }
        let rows = sqlx::query(
            r#"SELECT "_id", "jobName", "jobNamespace", "pipelineKey",
                      "circuitBreakerStopsOnLateTables", "circuitBreakerStoppedAt"
               FROM "DataPipeline" WHERE "_id" = ANY($1)
               ORDER BY "lastRunStartedAt" DESC NULLS LAST, "_id" ASC"#,
        )
        .bind(&ids)
        .fetch_all(self.pool)
        .await
        .map_err(db)?;
        let mut found = rows
            .iter()
            .map(|row| {
                let text = |column: &str| {
                    row.try_get::<Option<String>, _>(column)
                        .map(Option::unwrap_or_default)
                };
                let (job, namespace) = (text("jobName")?, text("jobNamespace")?);
                Ok(Pipeline {
                    id: row.try_get("_id")?,
                    name: if job.is_empty() {
                        namespace.clone()
                    } else {
                        job.clone()
                    },
                    namespace,
                    key: Some(text("pipelineKey")?)
                        .filter(|key| !key.is_empty())
                        .unwrap_or(job),
                    stops_on_late_tables: row.try_get("circuitBreakerStopsOnLateTables")?,
                    stopped_at: row.try_get("circuitBreakerStoppedAt")?,
                })
            })
            .collect::<Result<Vec<Pipeline>, sqlx::Error>>()
            .map_err(db)?;
        if found.len() > 1 {
            let keys: Vec<&str> = found.iter().map(|pipeline| pipeline.key.as_str()).collect();
            return refuse(format!(
                "More than one pipeline is named {reference}: {}. Name it with its namespace, as namespace/name, or by its ID.",
                keys.join(", ")
            ));
        }
        match found.pop() {
            Some(pipeline) => Ok(pipeline),
            None => refuse(format!("No pipeline named {reference} was found. Name it as Data Observability > Pipelines lists it, or by its ID, and check that the API key may read it.")),
        }
    }

    /// Every table a pipeline reads, from its lineage: what it reads and does not write, so a
    /// table it reads and writes is judged as its output, never as an input
    /// (`readPipelineInputs`).
    async fn inputs_of(&self, pipeline_id: Uuid) -> Result<Vec<Uuid>, DbError> {
        sqlx::query_scalar(
            r#"SELECT "upstreamDataAssetId" FROM "DataAssetLineage"
               WHERE "projectId" = $1 AND "dataPipelineId" = $2 AND "deletedAt" IS NULL
                 AND "upstreamDataAssetId" IS NOT NULL
               EXCEPT
               SELECT "downstreamDataAssetId" FROM "DataAssetLineage"
               WHERE "projectId" = $1 AND "dataPipelineId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(self.scope.project_id)
        .bind(pipeline_id)
        .fetch_all(self.pool)
        .await
        .map_err(db)
    }

    /// The tables a name names, of those the caller may read and that are still in their
    /// databases (`findTables`): by ID, by `schema.table` key, or by name alone. A key or a name
    /// several databases share judges every table of it.
    async fn find_tables(&self, reference: &str) -> Result<Vec<Uuid>, DbError> {
        let columns: &[&str] = if is_js_uuid(reference) {
            &[r#""_id"::text"#]
        } else {
            &[r#"lower("assetKey")"#, r#"lower("name")"#]
        };
        for column in columns {
            let sql = format!(
                r#"SELECT "_id" FROM "DataAsset"
                   WHERE "projectId" = $1 AND "isDropped" = false AND "deletedAt" IS NULL
                     AND {column} = lower($2)"#
            );
            let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind(self.scope.project_id)
                .bind(reference)
                .fetch_all(self.pool)
                .await
                .map_err(db)?;
            let mut found = Vec::new();
            for page in ids.chunks(PAGE) {
                found.extend(self.scope.readable_tables(self.service, page).await?);
            }
            if !found.is_empty() {
                return Ok(found);
            }
        }
        Ok(Vec::new())
    }

    /// Each of these tables as the rule reads it (`readInputs`), page after page. One the caller
    /// may not read, or that is no longer in its database, is left out.
    async fn read_inputs(&self, ids: &[Uuid]) -> Result<Vec<Input>, DbError> {
        let mut inputs = Vec::new();
        for page in ids.chunks(PAGE) {
            inputs.extend(self.read_page(page).await?);
        }
        Ok(inputs)
    }

    /// A page of [`Self::read_inputs`]: each table's freshness, how many checks it has, and which
    /// of them are failing.
    async fn read_page(&self, ids: &[Uuid]) -> Result<Vec<Input>, DbError> {
        let assets = find(
            self.service,
            "DataAsset",
            query([
                ("projectId", json!(self.scope.project_id.to_string())),
                ("_id", any_of(ids.iter().copied())),
                ("isDropped", json!(false)),
            ]),
            &columns(&[
                "_id",
                "assetKey",
                "dataStoreName",
                "assetKind",
                "lastChangedAt",
                "updateIntervalInSeconds",
            ]),
            None,
            u32::try_from(ids.len()).unwrap_or(u32::MAX),
            self.scope.table_props(),
        )
        .await?;
        let tables: Vec<Uuid> = assets
            .iter()
            .filter_map(|asset| row::id(asset, "_id"))
            .collect();
        let (check_counts, mut failing_checks) =
            tokio::try_join!(self.check_counts(&tables), self.failing_checks(&tables))?;
        Ok(assets
            .iter()
            .filter_map(|asset| {
                let id = row::id(asset, "_id")?;
                let kind = row::text(asset, "assetKind");
                let changed_at = row::time(asset, "lastChangedAt");
                let interval = row::int(asset, "updateIntervalInSeconds");
                let late = late_by_seconds(kind, changed_at, interval, self.now);
                let freshness = match late {
                    _ if kind == Some("View") => "Not Applicable",
                    Some(_) => "Late",
                    None if changed_at.is_some() && interval.is_some_and(|every| every > 0) => {
                        "Fresh"
                    }
                    None => "Unknown",
                };
                Some(Input {
                    data_asset_id: id,
                    table: row::text(asset, "assetKey").unwrap_or_default().to_string(),
                    database: row::text(asset, "dataStoreName").map(str::to_string),
                    freshness,
                    late_by_seconds: late.unwrap_or(0),
                    check_count: check_counts.get(&id).copied().unwrap_or(0),
                    failing_checks: failing_checks.remove(&id).unwrap_or_default(),
                })
            })
            .collect())
    }

    /// How many checks each of these tables, a page of them at most, has that the caller may read.
    /// A reconciliation's two checks are told of as the reconciliation.
    async fn check_counts(&self, tables: &[Uuid]) -> Result<HashMap<Uuid, u64>, DbError> {
        let counted = self
            .service
            .count_by_group(
                table("DataCheck")?,
                query([
                    ("projectId", json!(self.scope.project_id.to_string())),
                    ("dataAssetId", any_of(tables.iter().copied())),
                    ("dataReconciliationId", json!({ "_type": "IsNull" })),
                ]),
                &["dataAssetId".to_string()],
                self.scope.check_props(),
                false,
            )
            .await?;
        Ok(counted
            .groups
            .iter()
            .filter_map(|group| {
                let id = group
                    .values
                    .get("dataAssetId")
                    .and_then(relation_id::read)?;
                Some((Uuid::parse_str(&id).ok()?, group.count))
            })
            .collect())
    }

    /// The failing checks of these tables, by table, that the caller may read. The database names
    /// those that may be failing - a dbt test that failed last, or a check with an alert open - so
    /// no number of others hides one. Each of them is then judged as the caller sees it, who may
    /// not see every alert.
    async fn failing_checks(
        &self,
        tables: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<(String, Uuid)>>, DbError> {
        let project_id = self.scope.project_id;
        let open_states: Vec<Uuid> =
            unresolved_state_ids(self.service, SecurityRecordKind::Alert, project_id)
                .await
                .map_err(DbError::Database)?
                .iter()
                .filter_map(|id| Uuid::parse_str(id).ok())
                .collect();
        let may_be_failing: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT data_check."_id" FROM "DataCheck" data_check
               WHERE data_check."projectId" = $1 AND data_check."dataAssetId" = ANY($2)
                 AND data_check."deletedAt" IS NULL AND data_check."isEnabled"
                 AND data_check."dataReconciliationId" IS NULL
                 AND ((data_check."checkType" = $3 AND data_check."lastRunStatus" = $4)
                      OR EXISTS (SELECT 1 FROM "Alert" alert_row
                                 WHERE alert_row."monitorId" = data_check."monitorId"
                                   AND alert_row."projectId" = $1 AND alert_row."deletedAt" IS NULL
                                   AND alert_row."currentAlertStateId" = ANY($5)))"#,
        )
        .bind(project_id)
        .bind(tables)
        .bind(DBT_TEST_CHECK_TYPE)
        .bind(DBT_TEST_FAILED_STATUS)
        .bind(&open_states)
        .fetch_all(self.pool)
        .await
        .map_err(db)?;
        let mut select = columns(&CHECK_HEALTH_COLUMNS);
        select.extend(columns(&["name", "dataAssetId"]));
        let mut failing: HashMap<Uuid, Vec<(String, Uuid)>> = HashMap::new();
        for page in may_be_failing.chunks(PAGE) {
            let checks = find(
                self.service,
                "DataCheck",
                query([
                    ("projectId", json!(project_id.to_string())),
                    ("_id", any_of(page.iter().copied())),
                ]),
                &select,
                None,
                u32::try_from(page.len()).unwrap_or(u32::MAX),
                self.scope.check_props(),
            )
            .await?;
            for check in self.failing_of(checks).await? {
                if let (Some(id), Some(asset)) =
                    (row::id(&check, "_id"), row::id(&check, "dataAssetId"))
                {
                    let name = row::text(&check, "name").unwrap_or_default().to_string();
                    failing.entry(asset).or_default().push((name, id));
                }
            }
        }
        Ok(failing)
    }

    /// Of these checks, the ones failing as the caller sees them. One read of open alerts takes a
    /// limited number of them, so the checks it found none for are asked about again for as long as
    /// it finds any for others.
    async fn failing_of(&self, mut checks: Vec<PgRow>) -> Result<Vec<PgRow>, DbError> {
        let mut failing = Vec::new();
        while !checks.is_empty() {
            // Never "go" because the alerts could not be read.
            let health = check_health(
                self.service,
                self.scope.project_id,
                &checks,
                self.scope.reader(),
            )
            .await?;
            let (found, rest): (Vec<PgRow>, Vec<PgRow>) = checks.into_iter().partition(|check| {
                row::id(check, "_id")
                    .and_then(|id| health.get(&id))
                    .is_some_and(|answer| answer.health == DataCheckHealth::Failing)
            });
            if found.is_empty() {
                break;
            }
            failing.extend(found);
            checks = rest;
        }
        Ok(failing)
    }

    /// The answer kept on the pipeline (`record`): when it was asked, and while it says stop, since
    /// when - the first stop of a row, so Needs Attention says how long it has been held - and the
    /// latest reasons. A go clears the stop.
    async fn record(&self, pipeline: &Pipeline, reasons: &[StopReason]) -> Result<(), DbError> {
        let is_stop = !reasons.is_empty();
        let kept = is_stop.then(|| Value::Array(reasons.iter().map(StopReason::to_json).collect()));
        sqlx::query(
            r#"UPDATE "DataPipeline"
               SET "circuitBreakerCheckedAt" = $2, "circuitBreakerStoppedAt" = $3,
                   "circuitBreakerReasons" = $4, "updatedAt" = now()
               WHERE "_id" = $1"#,
        )
        .bind(pipeline.id)
        .bind(self.now)
        .bind(is_stop.then(|| pipeline.stopped_at.unwrap_or(self.now)))
        .bind(kept)
        .execute(self.pool)
        .await
        .map_err(db)?;
        self.write_metric(pipeline, is_stop).await;
        Ok(())
    }

    /// 1 as the circuit breaker stops the pipeline, 0 as it says go, for the recommended monitor
    /// whose alert goes to the pipeline's owners (`writeStoppedMetric`). Never fails the answer:
    /// whether the run goes ahead is the answer's, whatever becomes of its metric. The schedule
    /// check writes the kept answer again every few minutes.
    async fn write_metric(&self, pipeline: &Pipeline, is_stopped: bool) {
        let Some(writer) = self.writer else {
            return;
        };
        let retention_days = MonitorMetricRetention::shared()
            .retention_days(self.pool, Utc::now())
            .await;
        let row = pipeline_metric_row(
            &DataPipelineRow {
                id: pipeline.id,
                project_id: self.scope.project_id,
                job_name: pipeline.name.clone(),
                job_namespace: pipeline.namespace.clone(),
                last_run_state: None,
                last_run_started_at: None,
                typical_run_duration_in_seconds: None,
                expected_run_interval_in_seconds: None,
                circuit_breaker_checked_at: Some(self.now),
                circuit_breaker_stopped_at: None,
            },
            &PipelineScheduleValue {
                metric_name: CIRCUIT_BREAKER_STOPPED_METRIC,
                value: if is_stopped { 1.0 } else { 0.0 },
            },
            self.now,
            retention_days,
        );
        let written = write_metric_rows(
            writer,
            self.scope.project_id,
            &[row],
            &DATA_PIPELINE_METRICS,
            1,
        )
        .await;
        if let Err(error) = written {
            tracing::error!(
                project_id = %self.scope.project_id,
                "Data Observability: could not write the circuit breaker's answer for pipeline {} as a metric: {error}",
                pipeline.id
            );
        }
    }

    /// How a pipeline's circuit breaker stands, for its page (`readState`): its setting, when it
    /// was last asked, and since when it has stopped the pipeline and why - the reasons about
    /// tables its reader may read, the rest left out. None for a pipeline its reader may not read.
    pub async fn state(&self, id: Uuid) -> Result<Option<Value>, DbError> {
        let readable = self.scope.readable_pipelines(self.service, &[id]).await?;
        if !readable.contains(&id) {
            return Ok(None);
        }
        let found = sqlx::query(
            r#"SELECT "circuitBreakerStopsOnLateTables", "circuitBreakerCheckedAt",
                      "circuitBreakerStoppedAt", "circuitBreakerReasons"
               FROM "DataPipeline" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(self.scope.project_id)
        .fetch_optional(self.pool)
        .await
        .map_err(db)?;
        let Some(found) = found else {
            return Ok(None);
        };
        let time = |column: &str| {
            found
                .try_get::<Option<DateTime<Utc>>, _>(column)
                .map_err(db)
        };
        let stopped_at = time("circuitBreakerStoppedAt")?;
        let kept: Option<Value> = found.try_get("circuitBreakerReasons").map_err(db)?;
        let mut reasons = match stopped_at {
            Some(_) => read_stop_reasons(kept.as_ref()),
            None => Vec::new(),
        };
        if !self.scope.is_whole_project() && !reasons.is_empty() {
            let named: BTreeSet<Uuid> = reasons.iter().map(|reason| reason.data_asset_id).collect();
            let named: Vec<Uuid> = named.into_iter().collect();
            let readable = self.scope.readable_tables(self.service, &named).await?;
            reasons.retain(|reason| readable.contains(&reason.data_asset_id));
        }
        Ok(Some(json!({
            "dataPipelineId": id.to_string(),
            "stopsOnLateTables": found
                .try_get::<bool, _>("circuitBreakerStopsOnLateTables")
                .map_err(db)?,
            "checkedAt": time("circuitBreakerCheckedAt")?.map(iso),
            "stoppedAt": stopped_at.map(iso),
            "reasons": reasons.iter().map(StopReason::to_json).collect::<Vec<_>>(),
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(table: &str, freshness: &'static str, late: i64, failing: &[&str]) -> Input {
        Input {
            data_asset_id: Uuid::nil(),
            table: table.to_string(),
            database: Some("Shop".to_string()),
            freshness,
            late_by_seconds: late,
            check_count: 3,
            failing_checks: failing
                .iter()
                .map(|name| ((*name).to_string(), Uuid::nil()))
                .collect(),
        }
    }

    #[test]
    fn lateness_is_said_in_the_largest_unit() {
        for (seconds, said) in [
            (10, "1\u{a0}minute"),
            (150, "3\u{a0}minutes"),
            (3_600, "1\u{a0}hour"),
            (7_200, "2\u{a0}hours"),
            (3 * 86_400, "3\u{a0}days"),
        ] {
            assert_eq!(describe_lateness(seconds), said);
        }
    }

    #[test]
    fn a_run_stops_on_failing_checks_and_when_asked_on_late_tables() {
        let inputs = [
            input("public.refunds", "Late", 7_200, &[]),
            input("public.orders", "Late", 600, &["not_null", "accepted"]),
        ];
        let said = |reasons: &[StopReason]| -> Vec<String> {
            reasons.iter().map(StopReason::describe).collect()
        };
        assert_eq!(
            said(&reasons_to_stop(&inputs, false)),
            vec![
                "The check accepted is failing on public.orders (Shop).",
                "The check not_null is failing on public.orders (Shop).",
            ]
        );
        assert_eq!(
            said(&reasons_to_stop(&inputs, true))[2..],
            [
                "public.refunds (Shop) is late by 2\u{a0}hours.".to_string(),
                "public.orders (Shop) is late by 10\u{a0}minutes.".to_string(),
            ]
        );
        assert!(reasons_to_stop(&[input("public.orders", "Fresh", 0, &[])], true).is_empty());
    }

    #[test]
    fn the_answer_is_said_in_plain_sentences() {
        let say = |inputs: Vec<Input>, stops_on_late_tables, not_found: &[&str]| {
            Answer {
                reasons: reasons_to_stop(&inputs, stops_on_late_tables),
                inputs,
                not_found: not_found.iter().map(|name| (*name).to_string()).collect(),
                stops_on_late_tables,
                pipeline: None,
                is_recorded: false,
                is_switched_off: false,
                checked_at: DateTime::default(),
            }
            .in_words()
        };
        assert_eq!(
            say(vec![input("public.orders", "Fresh", 0, &["not_null"])], false, &[]),
            "Stop: the pipeline should not run. The check not_null is failing on public.orders (Shop)."
        );
        assert_eq!(
            say(vec![input("public.orders", "Fresh", 0, &[])], true, &["public.gone"]),
            "Go: the pipeline may run. The table it reads, public.orders, has no failing check and is not late. Not found, so not checked: public.gone. Check each name, and that the API key may read the table."
        );
        assert_eq!(
            say(Vec::new(), false, &[]),
            "Go: the pipeline may run, but OneUptime knows none of the tables it reads yet, so nothing was checked."
        );
    }

    #[test]
    fn a_request_names_a_pipeline_or_tables() {
        let read = |body: Value| CircuitBreakerRequest::read(&body);
        let asked = read(json!({
            "pipeline": " airflow/load_orders ", "tables": ["public.orders", " public.orders ", ""],
            "stopsOnLateTables": true, "dryRun": true, "failWithStatusCode": true,
        }));
        assert_eq!(
            asked.ok(),
            Some(CircuitBreakerRequest {
                pipeline: Some("airflow/load_orders".to_string()),
                tables: vec!["public.orders".to_string()],
                stops_on_late_tables: Some(true),
                is_dry_run: true,
                fail_with_status_code: true,
            })
        );
        for (body, why) in [
            (json!({}), "Name the pipeline that is about to run"),
            (
                json!({ "tables": "public.orders" }),
                "Name the tables as a list",
            ),
            (json!({ "pipeline": 5 }), "Name each pipeline as text"),
            (
                json!({ "pipeline": "x", "stopsOnLateTables": "yes" }),
                "Send stopsOnLateTables as true or false",
            ),
            (
                json!({ "tables": (0..51).map(|n| format!("t{n}")).collect::<Vec<_>>() }),
                "Name at most 50 tables in one request.",
            ),
        ] {
            let said = read(body)
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default();
            assert!(said.contains(why), "{said}");
        }
    }
}
