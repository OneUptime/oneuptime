//! The incidents and alerts a monitor's criteria open and resolve, read
//! from and written to PostgreSQL through PgService: pinned to what Node's
//! `MonitorIncident` and `MonitorAlert` write for the same monitor, records
//! and checks (`fixtures/node_monitor_records.json`), and run end to end
//! from a probe's check through the evaluator.
//!
//! Node's IncidentService and AlertService start a new record in its
//! project's created state, and their state timeline services move a record
//! to the state a timeline names, refusing the state it has. Those hooks
//! are the incidents agent's to port; until they are, these tests register
//! hooks that do that much, and keep what each create was handed.

use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Utc};
use ou_cache::{
    CacheBackend, CacheError, DistributedLock, LocalCacheBackend, LockLease, ValkeyCacheBackend,
};
use ou_config::EnvSource;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    CreateBy, DbError, HookContext, ModelHooks, OnCreate, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, SqlxPgExecutor,
};
use ou_delivery_ledger::{DeliveryLedger, HOUR_MS};
use ou_model_hooks::network_device_owners::DEVICE_WITH_OWNERS_UNREAD;
use ou_monitor::evaluator::{
    default_status_root_causes, evaluation_lock_key, no_criteria_root_causes, EvaluationError,
    MonitorStatusWriter, PgMonitorEvaluator, StatusChange, StatusWrite, EVALUATION_LOCK_TTL,
};
use ou_monitor::record_text::MonitorIdentity;
use ou_monitor::records::{
    criteria_of_steps, should_close, AutoResolveTemplates, DependencySuppression,
    MonitorRecordResources, MonitorRecords, NamedRecord, OpenRecord, Opening, ProjectStates,
    RecordKind, RecordsError, Resolving, StateRow,
};
use ou_runtime::app_metrics::notification::ON_CALL_POLICY_START_FAILURE_COUNT;
use ou_workers::monitor_resources::{
    resolve_many_series, series_resources, ResolvedResources, ResourceKind,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

const NODE_RECORDS: &str = include_str!("../fixtures/node_monitor_records.json");
/// Another project: what is in it, the monitor's project cannot use.
const ELSEWHERE: &str = "6a0f1c2e-3d4a-4b5c-8d6e-7f8091a2b3c9";

fn uuid(value: &Value) -> Result<Uuid, Box<dyn Error>> {
    let text = value
        .as_str()
        .ok_or_else(|| format!("an id, not {value}"))?;
    Ok(Uuid::parse_str(text)?)
}

/// Node's fixture: the monitor and its steps, the ids its criteria name,
/// and what Node wrote in each scenario.
pub(super) struct Node {
    fixture: Value,
}

impl Node {
    pub(super) fn load() -> Result<Self, Box<dyn Error>> {
        Ok(Self {
            fixture: serde_json::from_str(NODE_RECORDS)?,
        })
    }

    pub(super) fn id(&self, name: &str) -> Result<Uuid, Box<dyn Error>> {
        uuid(&self.fixture["ids"][name])
    }

    fn monitor_id(&self) -> Result<Uuid, Box<dyn Error>> {
        uuid(&self.fixture["monitor"]["_id"])
    }

    fn project_id(&self) -> Result<Uuid, Box<dyn Error>> {
        uuid(&self.fixture["monitor"]["projectId"])
    }

    /// The probe the scenarios' checks come from.
    fn probe_id(&self) -> Result<Uuid, Box<dyn Error>> {
        uuid(&self.scenario("offline-opens")?["check"]["probeId"]["value"])
    }

    fn steps(&self) -> &Value {
        &self.fixture["steps"]
    }

    fn scenarios(&self) -> Result<&Vec<Value>, Box<dyn Error>> {
        Ok(self.fixture["results"]
            .as_array()
            .ok_or("Node's scenarios")?)
    }

    pub(super) fn scenario(&self, name: &str) -> Result<&Value, Box<dyn Error>> {
        Ok(self
            .scenarios()?
            .iter()
            .find(|scenario| scenario["name"] == name)
            .ok_or_else(|| format!("the scenario {name}"))?)
    }

    fn criteria(&self, id: &str) -> Result<&Map<String, Value>, Box<dyn Error>> {
        Ok(criteria_of_steps(self.steps())
            .into_iter()
            .find(|criteria| criteria.get("id").and_then(Value::as_str) == Some(id))
            .ok_or_else(|| format!("the criteria {id}"))?)
    }

    fn criteria_named(&self, name: &str) -> Result<&Map<String, Value>, Box<dyn Error>> {
        let id = self.fixture["ids"][name]
            .as_str()
            .ok_or_else(|| format!("the id {name}"))?;
        self.criteria(id)
    }

    fn identity(&self) -> Result<MonitorIdentity, Box<dyn Error>> {
        Ok(MonitorIdentity {
            id: self.monitor_id()?.to_string(),
            name: self.fixture["monitor"]["name"].as_str().map(str::to_string),
            description: None,
            slug: None,
            monitor_type: "Website".to_string(),
        })
    }

    /// The monitor's steps, with `criteria` its only step's criteria and
    /// `default` its default status.
    pub(super) fn steps_with(
        &self,
        criteria: &[&Map<String, Value>],
        default: Option<Value>,
    ) -> Value {
        let mut steps = self.steps().clone();
        steps["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]["value"]
            ["monitorCriteriaInstanceArray"] = criteria
            .iter()
            .map(|criteria| json!({ "_type": "MonitorCriteriaInstance", "value": criteria }))
            .collect();
        match default {
            Some(default) => steps["value"]["defaultMonitorStatusId"] = default,
            None => {
                if let Some(value) = steps["value"].as_object_mut() {
                    value.remove("defaultMonitorStatusId");
                }
            }
        }
        steps
    }
}

/// The rows every scenario has: the two projects, the monitor's statuses,
/// the probe, the incident and alert states, the severities, an on-call
/// policy in each project and a label.
pub(super) async fn seed_project(pool: &PgPool, node: &Node, scenario: &Value) -> TestResult {
    let project = node.project_id()?;
    let elsewhere = Uuid::parse_str(ELSEWHERE)?;
    for (id, name) in [(project, "Shop"), (elsewhere, "Elsewhere")] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, $2, $2)"#,
        )
        .bind(id)
        .bind(name)
        .execute(pool)
        .await?;
    }
    for (name, operational) in [("online", true), ("offline", false)] {
        seed_status(pool, node.id(name)?, project, name, operational).await?;
    }
    let probe = node.probe_id()?;
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "key", "name", "slug", "probeVersion", "isGlobalProbe")
           VALUES ($1, 1, $2, $2, $2, '1.0.0', true)"#,
    )
    .bind(probe)
    .bind(format!("probe-{probe}"))
    .execute(pool)
    .await?;
    for table in ["IncidentState", "AlertState"] {
        // Only an incident state has a slug.
        let (slug, slug_value) = if table == "IncidentState" {
            (r#", "slug""#, ", $3")
        } else {
            ("", "")
        };
        for state in scenario["states"].as_array().ok_or("states")? {
            // PostgreSQL holds no state without an order: that one is Node's alone.
            let Some(order) = state["order"].as_i64() else {
                continue;
            };
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "color", "order",
                     "isCreatedState", "isAcknowledgedState", "isResolvedState"{slug})
                   VALUES ($1, 1, $2, $3, '#ff0000', $4, $5, $6, $7{slug_value})"#
            )))
            .bind(uuid(&state["_id"])?)
            .bind(project)
            .bind(state["name"].as_str())
            .bind(i16::try_from(order)?)
            .bind(state["isCreatedState"] == true)
            .bind(state["isAcknowledgedState"] == true)
            .bind(state["isResolvedState"] == true)
            .execute(pool)
            .await?;
        }
    }
    for (table, key) in [
        ("IncidentSeverity", "severities"),
        ("AlertSeverity", "alertSeverities"),
    ] {
        for severity in scenario[key].as_array().ok_or("severities")? {
            let id = uuid(&severity["_id"])?;
            let owner = if severity["foreign"] == true {
                elsewhere
            } else {
                project
            };
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug", "color", "order", "isArchived")
                   VALUES ($1, 1, $2, $3, $3, '#ff0000', $4, $5)"#
            )))
            .bind(id)
            .bind(owner)
            .bind(format!("severity-{id}"))
            .bind(i16::try_from(severity["order"].as_i64().ok_or("an order")?)?)
            .bind(severity["isArchived"] == true)
            .execute(pool)
            .await?;
        }
    }
    for (id, owner) in [
        (node.id("policy")?, project),
        (node.id("policyForeign")?, elsewhere),
    ] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, $3, $3)"#,
        )
        .bind(id)
        .bind(owner)
        .bind(format!("policy-{id}"))
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES ($1, 1, $2, 'Shop', 'shop', '#ff0000')"#,
    )
    .bind(node.id("label")?)
    .bind(project)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_status(
    pool: &PgPool,
    id: Uuid,
    project: Uuid,
    name: &str,
    operational: bool,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority",
             "isOperationalState", "isOfflineState")
           VALUES ($1, 1, $2, $3, $4, '#00ff00', 1, $5, $6)"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(format!("status-{id}"))
    .bind(operational)
    .bind(!operational)
    .execute(pool)
    .await?;
    Ok(())
}

/// A Website monitor of the project with `steps`, at `status`, checked by
/// the fixture's probe.
pub(super) async fn seed_monitor(
    pool: &PgPool,
    node: &Node,
    id: Uuid,
    name: &str,
    steps: &Value,
    status: Uuid,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
             "currentMonitorStatusId", "monitorSteps")
           VALUES ($1, 1, $2, $3, $4, 'Website', $5, $6)"#,
    )
    .bind(id)
    .bind(node.project_id()?)
    .bind(name)
    .bind(format!("monitor-{id}"))
    .bind(status)
    .bind(steps)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("version", "projectId", "probeId", "monitorId", "isEnabled")
           VALUES (1, $1, $2, $3, true)"#,
    )
    .bind(node.project_id()?)
    .bind(node.probe_id()?)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// The scenario's open records of the fixture's monitor, the newest first
/// as Node lists them, in the project's created state.
async fn seed_open_records(pool: &PgPool, node: &Node, scenario: &Value) -> TestResult {
    let (project, monitor) = (node.project_id()?, node.monitor_id()?);
    let created = scenario["states"]
        .as_array()
        .ok_or("states")?
        .iter()
        .find(|state| state["isCreatedState"] == true)
        .ok_or("a created state")?;
    let created = uuid(&created["_id"])?;
    for (index, incident) in scenario["openIncidents"]
        .as_array()
        .ok_or("incidents")?
        .iter()
        .enumerate()
    {
        let id = uuid(&incident["_id"])?;
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId",
                 "incidentSeverityId", "createdCriteriaId", "createdIncidentTemplateId", "seriesFingerprint", "createdAt")
               VALUES ($1, 1, $2, $3, $3, $4, $5, $6, $7, $8, now() - make_interval(secs => $9))"#,
        )
        .bind(id)
        .bind(project)
        .bind(incident["title"].as_str())
        .bind(created)
        .bind(uuid(&scenario["severities"][0]["_id"])?)
        .bind(incident["createdCriteriaId"].as_str())
        .bind(incident["createdIncidentTemplateId"].as_str())
        .bind(incident["seriesFingerprint"].as_str())
        .bind(index as f64)
        .execute(pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(id)
            .bind(monitor)
            .execute(pool)
            .await?;
    }
    for (index, alert) in scenario["openAlerts"]
        .as_array()
        .ok_or("alerts")?
        .iter()
        .enumerate()
    {
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "monitorId", "currentAlertStateId",
                 "alertSeverityId", "createdCriteriaId", "seriesFingerprint", "createdAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, now() - make_interval(secs => $9))"#,
        )
        .bind(uuid(&alert["_id"])?)
        .bind(project)
        .bind(alert["title"].as_str())
        .bind(monitor)
        .bind(created)
        .bind(uuid(&scenario["alertSeverities"][0]["_id"])?)
        .bind(alert["createdCriteriaId"].as_str())
        .bind(alert["seriesFingerprint"].as_str())
        .bind(index as f64)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// A create a hook was handed: what it creates, and what came beside it.
#[derive(Debug, Clone)]
pub(super) struct Handed {
    table: &'static str,
    pub(super) data: Map<String, Value>,
    misc: Map<String, Value>,
    defer_state_change_feed: bool,
}

/// How the state timeline stand-in answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Timelines {
    Written,
    /// As a concurrent evaluation's write would leave it.
    AlreadyInState,
    Down,
}

/// What Node's services do on these creates that the tests need.
#[derive(Debug)]
pub(super) struct StandIns {
    pool: PgPool,
    handed: Mutex<Vec<Handed>>,
    resumed_defers: Mutex<Vec<(&'static str, bool)>>,
    timelines: Mutex<Timelines>,
}

impl StandIns {
    pub(super) fn new(pool: &PgPool) -> Arc<Self> {
        Arc::new(Self {
            pool: pool.clone(),
            handed: Mutex::new(Vec::new()),
            resumed_defers: Mutex::new(Vec::new()),
            timelines: Mutex::new(Timelines::Written),
        })
    }

    pub(super) fn handed(&self, table: &str) -> Vec<Handed> {
        self.handed
            .lock()
            .iter()
            .filter(|handed| handed.table == table)
            .cloned()
            .collect()
    }
}

/// The kind of record `table` holds, and whether it is the kind's state timeline.
fn kind_of(table: &str) -> Option<(RecordKind, bool)> {
    [RecordKind::Incident, RecordKind::Alert]
        .into_iter()
        .find_map(|kind| {
            if kind.table() == table {
                Some((kind, false))
            } else if kind.timeline_table() == table {
                Some((kind, true))
            } else {
                None
            }
        })
}

fn id_in(row: &Map<String, Value>, key: &str) -> Option<Uuid> {
    row.get(key)
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
}

fn database(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

#[async_trait]
impl ModelHooks for StandIns {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let table = ctx.table.table_name;
        self.handed.lock().push(Handed {
            table,
            data: create_by.data.clone(),
            misc: create_by.misc_data_props.clone(),
            defer_state_change_feed: create_by.defer_state_change_feed,
        });
        let Some((kind, is_timeline)) = kind_of(table) else {
            return Ok(OnCreate::new(create_by));
        };
        if is_timeline {
            let answer = *self.timelines.lock();
            let record = id_in(&create_by.data, kind.timeline_record_column());
            let state = id_in(&create_by.data, kind.timeline_state_column());
            let current: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT "{}" FROM "{}" WHERE "_id" = $1"#,
                kind.current_state_column(),
                kind.table()
            )))
            .bind(record)
            .fetch_optional(&self.pool)
            .await
            .map_err(database)?;
            if answer == Timelines::AlreadyInState || (current.is_some() && current == state) {
                return Err(DbError::BadData(kind.same_state_message().to_string()));
            }
            if answer == Timelines::Down {
                return Err(DbError::Database("the database is down".to_string()));
            }
        } else {
            // A new record starts in its project's created state.
            let state_table = match kind {
                RecordKind::Incident => "IncidentState",
                RecordKind::Alert => "AlertState",
            };
            let created: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT "_id" FROM "{state_table}" WHERE "projectId" = $1 AND "isCreatedState" = true"#
            )))
            .bind(id_in(&create_by.data, "projectId"))
            .fetch_optional(&self.pool)
            .await
            .map_err(database)?;
            create_by
                .data
                .insert(kind.current_state_column().to_string(), json!(created));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if on_create.resumed.is_some() {
            self.resumed_defers.lock().push((
                ctx.table.table_name,
                on_create.create_by.defer_state_change_feed,
            ));
        }
        // A state timeline moves its record to its state.
        if let Some((kind, true)) = kind_of(ctx.table.table_name) {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{}" SET "{}" = $1 WHERE "_id" = $2"#,
                kind.table(),
                kind.current_state_column()
            )))
            .bind(id_in(&created, kind.timeline_state_column()))
            .bind(id_in(&created, kind.timeline_record_column()))
            .execute(&self.pool)
            .await
            .map_err(database)?;
        }
        Ok(created)
    }
}

/// The monitor's records on `pool`, written through a PgService running
/// `stand_ins` for Node's hooks.
pub(super) fn records_on(
    pool: &PgPool,
    stand_ins: &Arc<StandIns>,
    env: &EnvSource,
) -> Result<MonitorRecords, Box<dyn Error>> {
    let mut hooks = PgHookRegistry::new();
    for table in [
        "Incident",
        "Alert",
        "IncidentStateTimeline",
        "AlertStateTimeline",
    ] {
        hooks.register(table, stand_ins.clone())?;
    }
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    let service = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config);
    Ok(MonitorRecords::new(pool.clone(), Arc::new(service), env))
}

/// A record's create, written as Node's fixture writes what Node's services
/// were handed.
fn record_as_node_writes(kind: RecordKind, handed: &Handed) -> Value {
    let keys: &[&str] = match kind {
        RecordKind::Incident => &[
            "title",
            "description",
            "rootCause",
            "incidentSeverityId",
            "projectId",
            "monitors",
            "createdCriteriaId",
            "createdIncidentTemplateId",
            "isCreatedAutomatically",
            "createdByProbeId",
            "isVisibleOnStatusPage",
            "isPrivate",
            "remediationNotes",
            "onCallDutyPolicies",
            "labels",
            "seriesFingerprint",
        ],
        RecordKind::Alert => &[
            "title",
            "description",
            "rootCause",
            "alertSeverityId",
            "projectId",
            "monitorId",
            "createdCriteriaId",
            "isCreatedAutomatically",
            "createdByProbeId",
            "isPrivate",
            "remediationNotes",
            "onCallDutyPolicies",
            "labels",
            "currentAlertStateId",
        ],
    };
    // Wave 4 (#14433) evidence columns written by evaluator-driven opens in addition
    // to the base fixture columns compared against Node's legacy snapshot.
    const EVIDENCE_KEYS: &[&str] = &[
        "createdStateLog",
        "monitorSummary",
        "evaluationDetails",
        "telemetryQuery",
        "rolledUpSeriesFingerprints",
    ];
    // Nothing else is written that Node does not write, but for the record's id: that is known
    // before the record is written (#17754).
    for key in handed.data.keys() {
        let key = key.as_str();
        assert!(
            keys.contains(&key) || EVIDENCE_KEYS.contains(&key) || key == "_id",
            "{key}"
        );
    }
    let mut written: Map<String, Value> = keys
        .iter()
        .map(|key| {
            let value = handed.data.get(*key).cloned().unwrap_or(Value::Null);
            (key.to_string(), value)
        })
        .collect();
    written.insert(
        "miscDataProps".to_string(),
        Value::Object(handed.misc.clone()),
    );
    Value::Object(written)
}

/// A state timeline's create, as Node's fixture writes it.
fn timeline_as_node_writes(kind: RecordKind, handed: &Handed) -> Value {
    let get = |key: &str| handed.data.get(key).cloned().unwrap_or(Value::Null);
    let (label, record) = match kind {
        RecordKind::Incident => ("incident", "incidentId"),
        RecordKind::Alert => ("alert", "alertId"),
    };
    let mut written = Map::new();
    written.insert("kind".to_string(), json!(label));
    written.insert(record.to_string(), get(record));
    written.insert("stateId".to_string(), get(kind.timeline_state_column()));
    written.insert("projectId".to_string(), get("projectId"));
    written.insert("rootCause".to_string(), get("rootCause"));
    Value::Object(written)
}

fn state_rows(states: &Value) -> Result<Vec<StateRow>, Box<dyn Error>> {
    Ok(states
        .as_array()
        .ok_or("states")?
        .iter()
        .map(|state| StateRow {
            id: state["_id"].as_str().unwrap_or_default().to_string(),
            order: state["order"].as_f64(),
            is_created: state["isCreatedState"] == true,
            is_acknowledged: state["isAcknowledgedState"] == true,
            is_resolved: state["isResolvedState"] == true,
        })
        .collect())
}

/// Node's resolved state, or none where Node failed to find one.
fn node_resolved_state(scenario: &Value) -> Option<&str> {
    scenario["resolvedIncidentStateId"]
        .as_str()
        .filter(|id| !id.starts_with("error: "))
}

#[test]
fn tells_resolved_states_apart_as_node_does() -> TestResult {
    let node = Node::load()?;
    for scenario in node.scenarios()? {
        let states = ProjectStates::of(&state_rows(&scenario["states"])?);
        assert_eq!(
            json!(states.unresolved),
            scenario["unresolvedIncidentStateIds"]
        );
        assert_eq!(
            json!(states.unresolved),
            scenario["unresolvedAlertStateIds"]
        );
        assert_eq!(states.resolved.as_deref(), node_resolved_state(scenario));
    }
    // By number, a state without one after those with one, and of two at one number
    // the one the list has first. The first state flagged resolved is the resolved
    // state, and every state after it is resolved too.
    let row = |id: &str, order: Option<f64>, is_resolved: bool| StateRow {
        id: id.to_string(),
        order,
        is_created: false,
        is_acknowledged: false,
        is_resolved,
    };
    let states = ProjectStates::of(&[
        row("b", Some(2.0), true),
        row("a", Some(2.0), true),
        row("c", None, false),
        row("d", Some(1.0), false),
        row("e", Some(3.0), false),
        row("", Some(0.0), false),
    ]);
    assert_eq!(states.resolved.as_deref(), Some("b"));
    assert_eq!(states.unresolved, ["c", "d"]);
    // A resolved state without an order makes no other state resolved.
    let states = ProjectStates::of(&[row("r", None, true), row("s", Some(9.0), false)]);
    assert_eq!(states.resolved.as_deref(), Some("r"));
    assert_eq!(states.unresolved, ["s"]);
    let states = ProjectStates::of(&[row("a", Some(1.0), false), row("b", None, false)]);
    assert_eq!(
        states,
        ProjectStates {
            resolved: None,
            acknowledged: None,
            unresolved: vec!["a".to_string(), "b".to_string()]
        }
    );
    // The acknowledged state is the topmost one flagged so, and none that is resolved.
    let acknowledged = |id: &str, order: f64| StateRow {
        is_acknowledged: true,
        ..row(id, Some(order), false)
    };
    let states = ProjectStates::of(&[
        acknowledged("late", 5.0),
        row("r", Some(4.0), true),
        acknowledged("m", 3.0),
        acknowledged("a", 2.0),
        row("c", Some(1.0), false),
    ]);
    assert_eq!(states.acknowledged.as_deref(), Some("a"));
    let states = ProjectStates::of(&[acknowledged("late", 5.0), row("r", Some(4.0), true)]);
    assert_eq!(states.acknowledged, None);
    Ok(())
}

#[test]
fn a_series_resolves_only_when_its_check_says_so_as_node_resolves_it() -> TestResult {
    let node = Node::load()?;
    let templates = AutoResolveTemplates::of_steps(node.steps());
    let (offline, online) = (node.id("cOff")?.to_string(), node.id("cOn")?.to_string());
    let record = OpenRecord {
        named: NamedRecord::default(),
        created_criteria_id: Some(offline),
        created_template_id: Some(node.id("t1")?.to_string()),
        series_fingerprint: Some("abc".to_string()),
        series_labels: None,
        rolled_up_fingerprints: Vec::new(),
    };
    for kind in [RecordKind::Incident, RecordKind::Alert] {
        assert!(should_close(
            kind,
            &record,
            &templates,
            Some(&online),
            false
        ));
        assert!(!should_close(
            kind,
            &record,
            &templates,
            Some(&online),
            true
        ));
    }
    // A criteria without an id resolves nothing on its own.
    let mut nameless = node.criteria_named("cOff")?.clone();
    nameless.remove("id");
    let steps = node.steps_with(&[&nameless], None);
    assert_eq!(
        AutoResolveTemplates::of_steps(&steps),
        AutoResolveTemplates::default()
    );
    Ok(())
}

#[tokio::test]
async fn opens_and_resolves_records_as_node_does() -> TestResult {
    ou_testkit::trace_everything();
    let node = Node::load()?;
    let identity = node.identity()?;
    let (monitor_id, project_id) = (node.monitor_id()?, node.project_id()?);
    let templates = AutoResolveTemplates::of_steps(node.steps());
    for scenario in node.scenarios()? {
        let Some((_db, pool)) = fresh_pool().await? else {
            return Ok(());
        };
        let name = scenario["name"].as_str().unwrap_or_default();
        assert_eq!(
            json!(templates.incidents),
            scenario["autoResolve"]["incidents"],
            "{name}"
        );
        assert_eq!(
            json!(templates.alerts),
            scenario["autoResolve"]["alerts"],
            "{name}"
        );
        seed_project(&pool, &node, scenario).await?;
        seed_monitor(
            &pool,
            &node,
            monitor_id,
            "Shop",
            node.steps(),
            node.id("online")?,
        )
        .await?;
        seed_open_records(&pool, &node, scenario).await?;
        let stand_ins = StandIns::new(&pool);
        let records = records_on(&pool, &stand_ins, &EnvSource::new())?;

        // The project's states, read as Node reads them.
        for kind in [RecordKind::Incident, RecordKind::Alert] {
            let states = records.project_states(kind, project_id).await?;
            let mut stored = scenario["states"].clone();
            if let Some(stored) = stored.as_array_mut() {
                stored.retain(|state| state["order"].is_number());
            }
            let mut expected = ProjectStates::of(&state_rows(&stored)?).unresolved;
            let mut unresolved = states.unresolved.clone();
            expected.sort();
            unresolved.sort();
            assert_eq!(unresolved, expected, "{name}");
            assert_eq!(
                states.resolved.as_deref(),
                node_resolved_state(scenario),
                "{name}"
            );
        }

        // Node's resolve, then Node's open, for the criteria met.
        let met = scenario["met"].as_str();
        let root_cause = scenario["rootCause"].as_str().ok_or("a root cause")?;
        let mut errors = Vec::new();
        let mut open = Vec::new();
        let mut resolved = Vec::new();
        for (kind, label) in [
            (RecordKind::Incident, "incidents"),
            (RecordKind::Alert, "alerts"),
        ] {
            let resolving = Resolving {
                monitor_id,
                project_id,
                templates: &templates,
                criteria_id: met,
                root_cause,
                series_resolved_explicitly: false,
                status_is_decided: false,
            };
            let resolution = records.resolve_open(kind, resolving).await;
            match resolution {
                Ok(resolution) => {
                    let ids = resolution.resolved.iter().map(|record| record.named.id);
                    resolved.extend(ids);
                    open.push(resolution.open);
                }
                Err(error) => {
                    errors.push(format!("{label}: {error}"));
                    open.push(Vec::new());
                }
            }
        }
        assert_eq!(json!(errors), scenario["errors"], "{name}");
        let mut opened = Vec::new();
        if let Some(met) = met {
            let resources = MonitorRecordResources::for_evaluation(None);
            let opening = Opening {
                monitor: &identity,
                monitor_id,
                project_id,
                criteria: node.criteria(met)?,
                root_cause,
                check: &scenario["check"],
                resources: &resources,
            };
            for (kind, open) in [RecordKind::Incident, RecordKind::Alert]
                .into_iter()
                .zip(&open)
            {
                let none = DependencySuppression::default();
                opened.extend(records.open_for_criteria(kind, opening, open, &none).await);
            }
        }

        // Written as Node writes them.
        let mut timelines = Vec::new();
        for kind in [RecordKind::Incident, RecordKind::Alert] {
            for handed in stand_ins.handed(kind.timeline_table()) {
                timelines.push(timeline_as_node_writes(kind, &handed));
            }
        }
        assert_eq!(
            Value::Array(timelines.clone()),
            scenario["timelines"],
            "{name}"
        );
        let resolved_in_node: Vec<Value> = timelines
            .iter()
            .map(|timeline| {
                let record = &timeline[if timeline["kind"] == "incident" {
                    "incidentId"
                } else {
                    "alertId"
                }];
                record.clone()
            })
            .collect();
        assert_eq!(json!(resolved), Value::Array(resolved_in_node), "{name}");
        for (kind, key) in [
            (RecordKind::Incident, "createdIncidents"),
            (RecordKind::Alert, "createdAlerts"),
        ] {
            let created: Vec<Value> = stand_ins
                .handed(kind.table())
                .iter()
                .map(|handed| record_as_node_writes(kind, handed))
                .collect();
            assert_eq!(Value::Array(created), scenario[key], "{name}");
        }

        // In PostgreSQL, linked to the monitor, its on-call policies and labels.
        let created = scenario["createdIncidents"]
            .as_array()
            .ok_or("incidents")?
            .len()
            + scenario["createdAlerts"].as_array().ok_or("alerts")?.len();
        assert_eq!(opened.len(), created, "{name}");
        for id in &opened {
            let linked: i64 = sqlx::query_scalar(
                r#"SELECT (SELECT count(*) FROM "IncidentMonitor" WHERE "incidentId" = $1 AND "monitorId" = $2)
                        + (SELECT count(*) FROM "Alert" WHERE "_id" = $1 AND "monitorId" = $2)"#,
            )
            .bind(id)
            .bind(monitor_id)
            .fetch_one(&pool)
            .await?;
            assert_eq!(linked, 1, "{name}");
        }
        let links: i64 = sqlx::query_scalar(
            r#"SELECT (SELECT count(*) FROM "IncidentOnCallDutyPolicy" WHERE "incidentId" = ANY($1))
                    + (SELECT count(*) FROM "IncidentLabel" WHERE "incidentId" = ANY($1))
                    + (SELECT count(*) FROM "AlertOnCallDutyPolicy" WHERE "alertId" = ANY($1))
                    + (SELECT count(*) FROM "AlertLabel" WHERE "alertId" = ANY($1))"#,
        )
        .bind(opened.as_slice())
        .fetch_one(&pool)
        .await?;
        let node_links: usize = ["createdIncidents", "createdAlerts"]
            .iter()
            .flat_map(|key| scenario[*key].as_array().into_iter().flatten())
            .map(|record| {
                record["onCallDutyPolicies"].as_array().map_or(0, Vec::len)
                    + record["labels"].as_array().map_or(0, Vec::len)
            })
            .sum();
        assert_eq!(usize::try_from(links)?, node_links, "{name}");
    }
    Ok(())
}

/// A check of the fixture's monitor `monitor_id`, as the fixture's probe made it.
pub(super) fn check_of(
    node: &Node,
    monitor_id: Uuid,
    online: bool,
    response_time: f64,
) -> Result<Value, Box<dyn Error>> {
    let mut check = node.scenario("offline-opens")?["check"].clone();
    check["monitorId"] = json!(monitor_id.to_string());
    check["isOnline"] = json!(online);
    check["responseCode"] = json!(if online { 200 } else { 503 });
    check["responseTimeInMs"] = json!(response_time);
    Ok(check)
}

/// A monitor's status, as the status store keeps it.
#[derive(Debug, Default)]
pub(super) struct Statuses {
    current: Mutex<Option<String>>,
    last: Mutex<Option<String>>,
    changes: Mutex<Vec<StatusChange>>,
}

impl Statuses {
    pub(super) fn at(status: Uuid) -> Arc<Self> {
        let statuses = Arc::new(Self::default());
        statuses.set(status, status);
        statuses
    }

    /// The monitor's current status, and the status of its latest timeline row.
    fn set(&self, current: Uuid, last: Uuid) {
        *self.current.lock() = Some(current.to_string());
        *self.last.lock() = Some(last.to_string());
    }

    pub(super) fn changes(&self) -> Vec<StatusChange> {
        self.changes.lock().clone()
    }
}

#[async_trait]
impl MonitorStatusWriter for Statuses {
    async fn current_status(&self, _monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        Ok(self.current.lock().clone())
    }

    async fn last_status(&self, _monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        Ok(self.last.lock().clone())
    }

    async fn change_status(&self, change: StatusChange) -> Result<StatusWrite, EvaluationError> {
        *self.current.lock() = Some(change.monitor_status_id.clone());
        *self.last.lock() = Some(change.monitor_status_id.clone());
        self.changes.lock().push(change);
        Ok(StatusWrite::Written)
    }
}

pub(super) fn now() -> Result<DateTime<Utc>, Box<dyn Error>> {
    Ok(Utc
        .with_ymd_and_hms(2026, 12, 13, 14, 0, 0)
        .single()
        .ok_or("a time")?)
}

#[tokio::test]
async fn a_monitor_that_goes_down_opens_its_incidents_and_resolves_them_when_it_is_back(
) -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let node = Node::load()?;
    let base = node.scenario("offline-opens")?;
    seed_project(&pool, &node, base).await?;
    let monitor_id = node.monitor_id()?;
    let (online, offline) = (node.id("online")?, node.id("offline")?);
    seed_monitor(&pool, &node, monitor_id, "Shop", node.steps(), online).await?;
    let stand_ins = StandIns::new(&pool);
    let records = records_on(&pool, &stand_ins, &EnvSource::new())?;
    let statuses = Statuses::at(online);
    let evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        statuses.clone(),
        records,
        Arc::new(LocalCacheBackend::new(100)),
    );
    let now = now()?;
    let down_check = base["check"].clone();

    // Down: the monitor goes offline, and its criteria's incidents and alert open.
    let down = evaluator.evaluate_probe_response(&down_check, now).await?;
    assert_eq!(down.criteria_met_id.as_deref(), base["met"].as_str());
    assert_eq!(down.status_changed_to, Some(offline.to_string()));
    assert_eq!(
        (down.incidents_opened.len(), down.alerts_opened.len()),
        (2, 1)
    );
    let root_cause = down.root_cause.clone().unwrap_or_default();
    assert!(!root_cause.is_empty());
    let changes = statuses.changes();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].root_cause, root_cause);
    assert!(!changes[0].is_owner_notified);
    assert_eq!(changes[0].starts_at, now);
    // As Node writes them, with the root cause the check gives.
    for (kind, key) in [
        (RecordKind::Incident, "createdIncidents"),
        (RecordKind::Alert, "createdAlerts"),
    ] {
        let created: Vec<Value> = stand_ins
            .handed(kind.table())
            .iter()
            .map(|handed| record_as_node_writes(kind, handed))
            .collect();
        let mut node_created = base[key].clone();
        for record in node_created.as_array_mut().into_iter().flatten() {
            record["rootCause"] = json!(root_cause);
        }
        assert_eq!(Value::Array(created), node_created);
        // #14433: Evaluator-opened records must also carry captured evidence columns.
        for handed in stand_ins.handed(kind.table()) {
            assert!(
                handed
                    .data
                    .get("createdStateLog")
                    .is_some_and(Value::is_object),
                "{} missing createdStateLog",
                kind.table()
            );
            assert_eq!(
                handed
                    .data
                    .get("monitorSummary")
                    .and_then(|v| v.get("version")),
                Some(&json!(1)),
                "{} missing monitorSummary v1",
                kind.table()
            );
            assert_eq!(
                handed
                    .data
                    .get("evaluationDetails")
                    .and_then(|v| v.get("version")),
                Some(&json!(1)),
                "{} missing evaluationDetails v1",
                kind.table()
            );
        }
    }
    let titles: Vec<String> = sqlx::query_scalar(
        r#"SELECT i."title" FROM "Incident" i JOIN "IncidentMonitor" m ON m."incidentId" = i."_id"
           WHERE m."monitorId" = $1 ORDER BY i."title""#,
    )
    .bind(monitor_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        titles,
        [
            "Shop answered 503 after 12.5 ms, {{missing.value}}",
            "Shop is offline"
        ]
    );

    // Still down: nothing more opens, and the status stays.
    let again = evaluator.evaluate_probe_response(&down_check, now).await?;
    assert_eq!(again.status_changed_to, None);
    assert!(again.incidents_opened.is_empty() && again.alerts_opened.is_empty());

    // Back: the monitor is online, and what resolves on its own resolves:
    // the first template's incident and the alert, not the second's incident.
    let back = evaluator
        .evaluate_probe_response(&check_of(&node, monitor_id, true, 12.5)?, now)
        .await?;
    assert_eq!(back.criteria_met_id, Some(node.id("cOn")?.to_string()));
    assert_eq!(back.status_changed_to, Some(online.to_string()));
    assert_eq!(back.incidents_resolved, down.incidents_opened[..1]);
    assert_eq!(back.alerts_resolved, down.alerts_opened);
    let timeline = stand_ins.handed("IncidentStateTimeline");
    assert_eq!(timeline.len(), 1);
    assert_eq!(
        timeline[0].misc.get("deferStateChangeFeed"),
        Some(&json!(true)),
        "monitor auto-resolution must defer workspace chat posting to the follow-up queue"
    );
    assert!(
        timeline[0]
            .data
            .get("stateChangeLog")
            .is_some_and(Value::is_object),
        "auto-resolved timeline must persist stateChangeLog (#14433)"
    );
    assert_eq!(
        timeline[0].data["rootCause"],
        json!(format!(
            "Incident autoresolved because autoresolve is set to true in monitor criteria. {}",
            back.root_cause.unwrap_or_default()
        ))
    );

    // Down again: what resolved opens again, what is open does not.
    let down_again = evaluator.evaluate_probe_response(&down_check, now).await?;
    assert_eq!(
        (
            down_again.incidents_opened.len(),
            down_again.alerts_opened.len()
        ),
        (1, 1)
    );
    Ok(())
}

/// The fixture's slow criteria, its incident and alert resolving on their own.
fn slow_criteria(node: &Node) -> Result<Map<String, Value>, Box<dyn Error>> {
    let mut slow = Value::Object(node.criteria_named("cDeg")?.clone());
    slow["incidents"][0]["autoResolveIncident"] = json!(true);
    slow["alerts"][0]["autoResolveAlert"] = json!(true);
    Ok(slow.as_object().cloned().ok_or("a criteria")?)
}

#[tokio::test]
async fn a_monitor_goes_back_to_its_default_status_as_node_moves_it() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let node = Node::load()?;
    seed_project(&pool, &node, node.scenario("offline-opens")?).await?;
    let (online, offline) = (node.id("online")?, node.id("offline")?);
    let slow_criteria = slow_criteria(&node)?;
    let steps = node.steps_with(&[&slow_criteria], Some(json!(online.to_string())));
    let monitor_id = Uuid::new_v4();
    seed_monitor(&pool, &node, monitor_id, "Slow shop", &steps, online).await?;
    let stand_ins = StandIns::new(&pool);
    let statuses = Statuses::at(online);
    let evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        statuses.clone(),
        records_on(&pool, &stand_ins, &EnvSource::new())?,
        Arc::new(LocalCacheBackend::new(100)),
    );
    let now = now()?;
    let slow = check_of(&node, monitor_id, true, 6000.0)?;
    let fast = check_of(&node, monitor_id, true, 12.5)?;

    // Slow, at the default status: no criteria met changes the status, and
    // the monitor keeps the one it has.
    let first = evaluator.evaluate_probe_response(&slow, now).await?;
    assert_eq!(first.criteria_met_id, Some(node.id("cDeg")?.to_string()));
    assert_eq!(first.status_changed_to, None);
    assert_eq!(
        (first.incidents_opened.len(), first.alerts_opened.len()),
        (1, 1)
    );
    assert!(statuses.changes().is_empty());

    // Slow, at another status: back to the default one. Node wrote it as told
    // to the owners already; they hear of it as they heard of the other status.
    statuses.set(offline, offline);
    let second = evaluator.evaluate_probe_response(&slow, now).await?;
    assert_eq!(second.status_changed_to, Some(online.to_string()));
    assert!(second.incidents_opened.is_empty());
    let change = statuses.changes().pop().ok_or("a change")?;
    assert_eq!(
        change.root_cause,
        default_status_root_causes::NO_STATUS_CRITERIA_MET
    );
    assert!(!change.is_owner_notified);
    assert!(change.is_operational);

    // Fast, no criteria met, at another status whose latest timeline row is
    // the default one: what the criteria opened resolves, and no status is written.
    statuses.set(offline, online);
    let third = evaluator.evaluate_probe_response(&fast, now).await?;
    assert_eq!(third.criteria_met_id, None);
    assert_eq!(third.status_changed_to, None);
    assert_eq!(third.incidents_resolved, first.incidents_opened);
    assert_eq!(third.alerts_resolved, first.alerts_opened);
    assert_eq!(statuses.changes().len(), 1);
    let timeline = stand_ins.handed("AlertStateTimeline");
    assert_eq!(
        timeline[0].misc.get("deferStateChangeFeed"),
        Some(&json!(true)),
        "monitor alert auto-resolution must defer workspace chat posting to the follow-up queue"
    );
    assert_eq!(
        timeline[0].data["rootCause"],
        json!(format!(
            "Alert autoresolved because autoresolve is set to true in monitor criteria. {}",
            no_criteria_root_causes::BACK_TO_DEFAULT
        ))
    );

    // Fast, at another status: back to the default one.
    statuses.set(offline, offline);
    let fourth = evaluator.evaluate_probe_response(&fast, now).await?;
    assert_eq!(fourth.status_changed_to, Some(online.to_string()));
    let change = statuses.changes().pop().ok_or("a change")?;
    assert_eq!(
        change.root_cause,
        default_status_root_causes::NO_CRITERIA_MET
    );
    assert!(!change.is_owner_notified);

    // Fast, at the default status: nothing is written, and what is open
    // resolves for Node's other reason.
    let reopened = evaluator.evaluate_probe_response(&slow, now).await?;
    assert_eq!(reopened.incidents_opened.len(), 1);
    let fifth = evaluator.evaluate_probe_response(&fast, now).await?;
    assert_eq!(fifth.status_changed_to, None);
    assert_eq!(fifth.incidents_resolved, reopened.incidents_opened);
    let timeline = stand_ins.handed("IncidentStateTimeline");
    assert_eq!(
        timeline
            .last()
            .map(|handed| handed.data["rootCause"].clone()),
        Some(json!(format!(
            "Incident autoresolved because autoresolve is set to true in monitor criteria. {}",
            no_criteria_root_causes::AT_DEFAULT
        )))
    );
    assert_eq!(statuses.changes().len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_status_the_project_does_not_have_is_skipped_as_node_skips_it() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let node = Node::load()?;
    seed_project(&pool, &node, node.scenario("offline-opens")?).await?;
    let (online, offline) = (node.id("online")?, node.id("offline")?);
    let foreign_status = Uuid::new_v4();
    seed_status(
        &pool,
        foreign_status,
        Uuid::parse_str(ELSEWHERE)?,
        "Elsewhere",
        true,
    )
    .await?;
    let stand_ins = StandIns::new(&pool);
    let slow_criteria = slow_criteria(&node)?;
    let mut foreign_criteria = node.criteria_named("cOff")?.clone();
    foreign_criteria.insert(
        "monitorStatusId".to_string(),
        json!(foreign_status.to_string()),
    );
    foreign_criteria.insert("createIncidents".to_string(), json!(false));
    foreign_criteria.insert("createAlerts".to_string(), json!(false));
    let mut unknown_criteria = foreign_criteria.clone();
    unknown_criteria.insert("monitorStatusId".to_string(), json!("not-a-status"));
    let now = now()?;

    for (steps, online_check, at) in [
        // A default status of another project, or that is no status at all.
        (
            node.steps_with(&[&slow_criteria], Some(json!(foreign_status.to_string()))),
            true,
            offline,
        ),
        (
            node.steps_with(&[&slow_criteria], Some(json!("not-a-status"))),
            true,
            offline,
        ),
        // No default status: a check that meets no criteria changes nothing.
        (node.steps_with(&[&slow_criteria], None), true, offline),
        // A criteria's status of another project, or that is no status at all.
        (
            node.steps_with(&[&foreign_criteria], Some(json!(online.to_string()))),
            false,
            online,
        ),
        (
            node.steps_with(&[&unknown_criteria], Some(json!(online.to_string()))),
            false,
            online,
        ),
    ] {
        let monitor_id = Uuid::new_v4();
        seed_monitor(&pool, &node, monitor_id, "Shop", &steps, at).await?;
        let statuses = Statuses::at(at);
        let evaluator = PgMonitorEvaluator::new(
            pool.clone(),
            statuses.clone(),
            records_on(&pool, &stand_ins, &EnvSource::new())?,
            Arc::new(LocalCacheBackend::new(100)),
        );
        let check = check_of(&node, monitor_id, online_check, 12.5)?;
        let evaluation = evaluator.evaluate_probe_response(&check, now).await?;
        assert_eq!(evaluation.status_changed_to, None);
        assert!(statuses.changes().is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn the_switches_turn_automatic_records_off_as_node_reads_them() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let node = Node::load()?;
    let base = node.scenario("offline-opens")?;
    seed_project(&pool, &node, base).await?;
    let monitor_id = node.monitor_id()?;
    seed_monitor(
        &pool,
        &node,
        monitor_id,
        "Shop",
        node.steps(),
        node.id("online")?,
    )
    .await?;
    let stand_ins = StandIns::new(&pool);
    let identity = node.identity()?;
    let resources = MonitorRecordResources::for_evaluation(None);
    let opening = Opening {
        monitor: &identity,
        monitor_id,
        project_id: node.project_id()?,
        criteria: node.criteria_named("cOff")?,
        root_cause: "Root cause",
        check: &base["check"],
        resources: &resources,
    };
    let none = DependencySuppression::default();
    for (switch, value, incidents, alerts) in [
        ("DISABLE_AUTOMATIC_INCIDENT_CREATION", "true", 0, 1),
        ("DISABLE_AUTOMATIC_ALERT_CREATION", " TRUE ", 2, 0),
        // Node warns of a value it cannot read, and goes on as if unset.
        ("DISABLE_AUTOMATIC_INCIDENT_CREATION", "maybe", 2, 1),
    ] {
        let records = records_on(&pool, &stand_ins, &EnvSource::from_pairs([(switch, value)]))?;
        assert!(format!("{records:?}").contains("incidents_disabled"));
        let opened_incidents = records
            .open_for_criteria(RecordKind::Incident, opening, &[], &none)
            .await;
        let opened_alerts = records
            .open_for_criteria(RecordKind::Alert, opening, &[], &none)
            .await;
        assert_eq!(
            (opened_incidents.len(), opened_alerts.len()),
            (incidents, alerts),
            "{switch}={value}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_parent_monitor_keeps_its_dependents_from_opening_records_as_node_does() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let node = Node::load()?;
    let base = node.scenario("offline-opens")?;
    seed_project(&pool, &node, base).await?;
    let monitor_id = node.monitor_id()?;
    let (online, offline) = (node.id("online")?, node.id("offline")?);
    seed_monitor(&pool, &node, monitor_id, "Shop", node.steps(), online).await?;
    let stand_ins = StandIns::new(&pool);
    let records = records_on(&pool, &stand_ins, &EnvSource::new())?;
    let depends_on = |parent: Uuid, child: Uuid| {
        sqlx::query(r#"INSERT INTO "MonitorDependency" ("monitorId", "dependsOnMonitorId") VALUES ($1, $2)"#)
            .bind(child)
            .bind(parent)
            .execute(&pool)
    };

    // No parent: nothing keeps it.
    assert!(!records
        .dependency_suppression(monitor_id)
        .await?
        .is_suppressed());

    // An offline parent does.
    let database = Uuid::new_v4();
    seed_monitor(&pool, &node, database, "Database", node.steps(), offline).await?;
    sqlx::query(r#"UPDATE "Monitor" SET "createdAt" = now() - interval '1 hour' WHERE "_id" = $1"#)
        .bind(database)
        .execute(&pool)
        .await?;
    depends_on(database, monitor_id).await?;
    let suppression = records.dependency_suppression(monitor_id).await?;
    assert_eq!(
        suppression.reason(),
        "parent monitor \"Database\" is offline"
    );

    // A parent that depends on the monitor is left out, so its alerts still fire.
    let cache = Uuid::new_v4();
    seed_monitor(&pool, &node, cache, "Cache", node.steps(), offline).await?;
    depends_on(cache, monitor_id).await?;
    depends_on(monitor_id, cache).await?;
    assert_eq!(
        records.dependency_suppression(monitor_id).await?,
        suppression
    );

    // A parent without a name, at an offline status without one; the newest first.
    let silent = Uuid::new_v4();
    seed_status(&pool, silent, node.project_id()?, "", false).await?;
    let unnamed = Uuid::new_v4();
    seed_monitor(&pool, &node, unnamed, "", node.steps(), silent).await?;
    depends_on(unnamed, monitor_id).await?;
    assert_eq!(
        records.dependency_suppression(monitor_id).await?.reason(),
        "parent monitors \"Unnamed monitor\" is Offline, \"Database\" is offline"
    );

    // The monitor's check opens nothing while they are down, but sets its status.
    let statuses = Statuses::at(online);
    let evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        statuses.clone(),
        records.clone(),
        Arc::new(LocalCacheBackend::new(100)),
    );
    let down = evaluator
        .evaluate_probe_response(&base["check"], now()?)
        .await?;
    assert_eq!(down.status_changed_to, Some(offline.to_string()));
    assert!(down.incidents_opened.is_empty() && down.alerts_opened.is_empty());

    // With statuses chosen, a parent at one of them keeps it, whether or not
    // that status is an offline one.
    sqlx::query(
        r#"INSERT INTO "MonitorDependencySuppressionStatus" ("monitorId", "monitorStatusId") VALUES ($1, $2)"#,
    )
    .bind(monitor_id)
    .bind(online)
    .execute(&pool)
    .await?;
    assert!(!records
        .dependency_suppression(monitor_id)
        .await?
        .is_suppressed());
    sqlx::query(r#"UPDATE "Monitor" SET "currentMonitorStatusId" = $1 WHERE "_id" = $2"#)
        .bind(online)
        .bind(database)
        .execute(&pool)
        .await?;
    assert_eq!(
        records.dependency_suppression(monitor_id).await?.reason(),
        "parent monitor \"Database\" is online"
    );
    Ok(())
}

/// In a circle each monitor would wait for the next one, and nobody would be paged while all of
/// them are down (#17731).
#[tokio::test]
async fn monitors_in_a_circle_do_not_wait_for_each_other() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let node = Node::load()?;
    seed_project(&pool, &node, node.scenario("offline-opens")?).await?;
    let offline = node.id("offline")?;
    let [shop, database, disk, report] = [(); 4].map(|()| Uuid::new_v4());
    let names = [
        (shop, "Shop"),
        (database, "Database"),
        (disk, "Disk"),
        (report, "Report"),
    ];
    for (monitor, name) in names {
        seed_monitor(&pool, &node, monitor, name, node.steps(), offline).await?;
    }
    for (monitor, parent) in [
        (shop, database),
        (database, disk),
        (disk, shop),
        (report, shop),
    ] {
        sqlx::query(r#"INSERT INTO "MonitorDependency" ("monitorId", "dependsOnMonitorId") VALUES ($1, $2)"#)
            .bind(monitor)
            .bind(parent)
            .execute(&pool)
            .await?;
    }
    let stand_ins = StandIns::new(&pool);
    let records = records_on(&pool, &stand_ins, &EnvSource::new())?;
    for (monitor, waits) in [
        (shop, false),
        (database, false),
        (disk, false),
        (report, true),
    ] {
        let suppression = records.dependency_suppression(monitor).await?;
        assert_eq!(suppression.is_suppressed(), waits, "{suppression:?}");
    }

    // Without the database it is a line: the disk waits for the shop, and the shop for nothing.
    sqlx::query(r#"UPDATE "Monitor" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(database)
        .execute(&pool)
        .await?;
    for (monitor, waits) in [(shop, false), (disk, true), (report, true)] {
        let suppression = records.dependency_suppression(monitor).await?;
        assert_eq!(suppression.is_suppressed(), waits, "{suppression:?}");
    }
    Ok(())
}

#[tokio::test]
async fn what_node_cannot_open_is_skipped_and_said_as_node_says_it() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let node = Node::load()?;
    let base = node.scenario("offline-opens")?;
    seed_project(&pool, &node, base).await?;
    let monitor_id = node.monitor_id()?;
    seed_monitor(
        &pool,
        &node,
        monitor_id,
        "Shop",
        node.steps(),
        node.id("online")?,
    )
    .await?;
    let stand_ins = StandIns::new(&pool);
    let records = records_on(&pool, &stand_ins, &EnvSource::new())?;
    let (policy, user, role) = (node.id("policy")?, node.id("user")?, node.id("role")?);
    let unnamed = json!({
        "id": "22222222-0000-4000-8000-0000000000aa",
        "createIncidents": true,
        "incidents": [
            null,
            { "id": "t-blank", "title": "   ", "incidentSeverityId": node.id("sevHigh")?.to_string() },
            { "id": "t-loop", "title": "{{#each list}}{{this}}{{/each}}" },
            { "id": "t-bad-severity", "title": "Bad", "incidentSeverityId": "not-a-uuid" },
            {
                "id": "t-ids",
                "title": "Ids",
                "incidentSeverityId": { "_type": "ObjectID", "value": node.id("sevLow")?.to_string() },
                "onCallPolicyIds": ["", policy.to_string(), policy.to_string().to_uppercase(), "nope"],
                "ownerUserIds": [user.to_string(), user.to_string(), null],
                "incidentMemberRoles": [
                    { "userId": "nope", "roleId": role.to_string() },
                    { "userId": user.to_string(), "roleId": "nope" },
                    { "userId": user.to_string(), "roleId": role.to_string() },
                ],
            },
        ],
    });
    let numbered = json!({
        "name": 5,
        "createAlerts": true,
        "alerts": [{ "title": "" }, { "title": "Numbered" }],
    });
    let identity = MonitorIdentity {
        name: Some(String::new()),
        ..node.identity()?
    };
    let resources = MonitorRecordResources::for_evaluation(None);
    let unnamed = Opening {
        monitor: &identity,
        monitor_id,
        project_id: node.project_id()?,
        criteria: unnamed.as_object().ok_or("a criteria")?,
        root_cause: "Root cause",
        check: &base["check"],
        resources: &resources,
    };
    let numbered = Opening {
        criteria: numbered.as_object().ok_or("a criteria")?,
        ..unnamed
    };
    let none = DependencySuppression::default();

    // Not a template, a blank title and an empty {{#each}} loop over a missing list are skipped;
    // the ids Node keeps are kept. A severity that is no ID opens its incident all the same, with
    // the project's first severity, as one that the project does not have.
    let opened = records
        .open_for_criteria(RecordKind::Incident, unnamed, &[], &none)
        .await;
    assert_eq!(opened.len(), 2);
    let handed = stand_ins.handed("Incident");
    for (incident, title, severity) in [
        (&handed[0], "Bad", "sevHigh"),
        (&handed[1], "Ids", "sevLow"),
    ] {
        assert_eq!(incident.data["title"], title);
        assert_eq!(
            incident.data["incidentSeverityId"],
            json!(node.id(severity)?)
        );
    }
    assert_eq!(handed[1].data["onCallDutyPolicies"], json!([policy]));
    assert_eq!(
        Value::Object(handed[1].misc.clone()),
        json!({
            "ownerUsers": [{ "_type": "ObjectID", "value": user.to_string() }],
            "ownerTeams": [],
            "notifyOwners": true,
            "monitorCreateAdditions": {
                "memberRoles": [{ "userId": user.to_string(), "roleId": role.to_string() }],
            },
        })
    );

    // A blank alert title is skipped; a criteria without an id opens its
    // alert as opened by none.
    let opened = records
        .open_for_criteria(RecordKind::Alert, numbered, &[], &none)
        .await;
    assert_eq!(opened.len(), 1);
    let handed = stand_ins.handed("Alert");
    assert_eq!(handed[0].data["title"], "Numbered");
    assert!(!handed[0].data.contains_key("createdCriteriaId"));

    // Without Node's hooks, PostgreSQL refuses the incident: it is said, and skipped.
    let bare = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let bare = MonitorRecords::new(pool.clone(), Arc::new(bare), &EnvSource::new());
    let criteria = node.criteria_named("cOff")?;
    let opening = Opening {
        criteria,
        ..unnamed
    };
    assert!(bare
        .open_for_criteria(RecordKind::Incident, opening, &[], &none)
        .await
        .is_empty());
    Ok(())
}

/// What is held for the texts of a record while it is written (`text_memory`) is what they take
/// then: eleven times their length.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_incident_with_long_texts_is_written_within_the_memory_held_for_them() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let node = Node::load()?;
    seed_project(&pool, &node, node.scenario("offline-opens")?).await?;
    let (monitor_id, online) = (node.monitor_id()?, node.id("online")?);
    seed_monitor(&pool, &node, monitor_id, "Shop", node.steps(), online).await?;
    let records = records_on(&pool, &StandIns::new(&pool), &EnvSource::new())?;
    let text = "{{responseBody}}".repeat(32);
    let criteria = json!({
        "id": "long",
        "createIncidents": true,
        "incidents": [{ "title": "Long", "description": text, "remediationNotes": text }],
    });
    let opening = Opening {
        monitor: &node.identity()?,
        monitor_id,
        project_id: node.project_id()?,
        criteria: criteria.as_object().ok_or("a criteria")?,
        root_cause: "",
        check: &json!({ "responseBody": "x".repeat(500_000) }),
        resources: &MonitorRecordResources::for_evaluation(None),
    };
    let none = DependencySuppression::default();
    let before = ou_testkit::most_memory_kb()?;
    let opened = records.open_for_criteria(RecordKind::Incident, opening, &[], &none);
    assert_eq!(opened.await.len(), 1);
    let grown = ou_testkit::most_memory_kb()? - before;
    let written: i32 = sqlx::query_scalar(
        r#"SELECT length("description") + length("remediationNotes") FROM "Incident""#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(written, 2 * 32 * 500_000);
    let times = grown * 1024 / u64::try_from(written)?;
    assert!(times < 11, "{times} times: {grown} kB");
    Ok(())
}

#[tokio::test]
async fn a_resolve_another_evaluation_won_is_left_as_node_leaves_it() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let node = Node::load()?;
    let scenario = node.scenario("online-empty-root-cause")?;
    seed_project(&pool, &node, scenario).await?;
    let (monitor_id, project_id) = (node.monitor_id()?, node.project_id()?);
    seed_monitor(
        &pool,
        &node,
        monitor_id,
        "Shop",
        node.steps(),
        node.id("online")?,
    )
    .await?;
    seed_open_records(&pool, &node, scenario).await?;
    let stand_ins = StandIns::new(&pool);
    let records = records_on(&pool, &stand_ins, &EnvSource::new())?;
    let templates = AutoResolveTemplates::of_steps(node.steps());
    let online = node.id("cOn")?.to_string();
    let resolving = Resolving {
        monitor_id,
        project_id,
        templates: &templates,
        criteria_id: Some(online.as_str()),
        root_cause: "Back",
        series_resolved_explicitly: false,
        status_is_decided: false,
    };
    let resolve = |kind: RecordKind| records.resolve_open(kind, resolving);

    // The database is down: tried again.
    *stand_ins.timelines.lock() = Timelines::Down;
    let Err(error) = resolve(RecordKind::Incident).await else {
        return Err("a failed resolve".into());
    };
    assert!(matches!(error, RecordsError::Write(_)));
    assert!(
        error.to_string().contains("the database is down"),
        "{error}"
    );

    // Another evaluation resolved it first: nothing to do.
    *stand_ins.timelines.lock() = Timelines::AlreadyInState;
    for kind in [RecordKind::Incident, RecordKind::Alert] {
        let resolution = resolve(kind).await?;
        assert_eq!(resolution.resolved.len(), 1);
        assert!(resolution.open.is_empty());
    }
    Ok(())
}

/// A lock on a cache that cannot be reached; it hands a lease out when `acquires`.
#[derive(Debug)]
struct Unreachable {
    acquires: bool,
}

#[async_trait]
impl DistributedLock for Unreachable {
    async fn acquire(&self, key: &str, _ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        if self.acquires {
            return Ok(Some(LockLease {
                key: key.to_string(),
                token: "lease".to_string(),
            }));
        }
        Err(CacheError::Backend("the cache is unreachable".to_string()))
    }

    async fn release(&self, _lease: &LockLease) -> Result<bool, CacheError> {
        Err(CacheError::Backend("the cache is unreachable".to_string()))
    }
}

#[tokio::test]
async fn one_evaluation_of_a_monitor_runs_at_a_time_as_node_runs_it() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let node = Node::load()?;
    let base = node.scenario("offline-opens")?;
    seed_project(&pool, &node, base).await?;
    let monitor_id = node.monitor_id()?;
    seed_monitor(
        &pool,
        &node,
        monitor_id,
        "Shop",
        node.steps(),
        node.id("online")?,
    )
    .await?;
    let stand_ins = StandIns::new(&pool);
    let statuses = Statuses::at(node.id("online")?);
    let evaluator_on =
        |lock: Arc<dyn DistributedLock>| -> Result<PgMonitorEvaluator, Box<dyn Error>> {
            Ok(PgMonitorEvaluator::new(
                pool.clone(),
                statuses.clone(),
                records_on(&pool, &stand_ins, &EnvSource::new())?,
                lock,
            ))
        };
    let lock = Arc::new(LocalCacheBackend::new(100));
    let evaluator = evaluator_on(lock.clone())?;
    let key = evaluation_lock_key(monitor_id);
    // Node's Redis mutex for the monitor (redis-semaphore's `mutex:` prefix).
    assert_eq!(
        key,
        format!("mutex:MonitorResourceUtil.monitorResource-{monitor_id}")
    );
    let now = now()?;

    // Another evaluation holds it: this one waits Node's two seconds, then is
    // tried again later, having changed nothing.
    let held = lock
        .acquire(&key, EVALUATION_LOCK_TTL)
        .await?
        .ok_or("the lock")?;
    let started = Instant::now();
    let waited = evaluator.evaluate_probe_response(&base["check"], now).await;
    assert!(
        matches!(waited, Err(EvaluationError::Locked(_))),
        "{waited:?}"
    );
    assert!(started.elapsed() >= Duration::from_millis(1900));
    assert!(statuses.changes().is_empty());
    assert!(lock.release(&held).await?);

    // Free: the evaluation runs, and lets it go after.
    let evaluation = evaluator
        .evaluate_probe_response(&base["check"], now)
        .await?;
    assert_eq!(
        evaluation.status_changed_to,
        Some(node.id("offline")?.to_string())
    );
    let free = lock
        .acquire(&key, EVALUATION_LOCK_TTL)
        .await?
        .ok_or("the lock, let go")?;
    assert!(lock.release(&free).await?);

    // A cache that cannot be reached: tried again later.
    let unreachable = evaluator_on(Arc::new(Unreachable { acquires: false }))?;
    let Err(EvaluationError::Locked(message)) = unreachable
        .evaluate_probe_response(&base["check"], now)
        .await
    else {
        return Err("a lock error".into());
    };
    assert!(message.contains("the cache is unreachable"), "{message}");

    // A lease that cannot be let go of runs out on its own; the evaluation stands.
    let sticky = evaluator_on(Arc::new(Unreachable { acquires: true }))?;
    sticky.evaluate_probe_response(&base["check"], now).await?;
    Ok(())
}

/// A run a monitor wrote: its policy, its status, what it is about, the record a test of it
/// stands in for, whether observers are paged and whether it is to page now, and the place of
/// the level it is on.
type ScheduledRun = (
    Uuid,
    String,
    String,
    Option<String>,
    bool,
    bool,
    Option<i32>,
);

/// `#14413`: When a monitor evaluation opens an `Incident` or `Alert` with on-call duty
/// policies, `MonitorRecords` ensures `onCallPoliciesStartedAt` is stamped and a real
/// (`is_test_page = false`, `status = 'Scheduled'`, `pagingStartsAt IS NOT NULL`)
/// `OnCallDutyPolicyExecutionLog` row is created for each attached policy without duplicates.
#[tokio::test]
async fn monitor_opened_incidents_and_alerts_schedule_real_on_call_policy_executions() -> TestResult
{
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let node = Node::load()?;
    let scenario = node.scenario("offline-opens")?;
    seed_project(&pool, &node, scenario).await?;
    let monitor_id = node.monitor_id()?;
    let project_id = node.project_id()?;
    let policy_id = node.id("policy")?;
    seed_monitor(
        &pool,
        &node,
        monitor_id,
        "Shop",
        node.steps(),
        node.id("online")?,
    )
    .await?;

    let stand_ins = StandIns::new(&pool);
    let records = records_on(&pool, &stand_ins, &EnvSource::new())?;
    let criteria = node.criteria_named("cOff")?;
    let identity = node.identity()?;
    let resources = MonitorRecordResources::for_evaluation(None);
    let opening = Opening {
        monitor: &identity,
        monitor_id,
        project_id,
        criteria,
        root_cause: "Monitor offline",
        check: &scenario["check"],
        resources: &resources,
    };

    let incidents = records
        .open_for_criteria(
            RecordKind::Incident,
            opening,
            &[],
            &DependencySuppression::default(),
        )
        .await;
    let alerts = records
        .open_for_criteria(
            RecordKind::Alert,
            opening,
            &[],
            &DependencySuppression::default(),
        )
        .await;
    assert!(
        !incidents.is_empty(),
        "expected monitor to open an incident"
    );
    assert!(!alerts.is_empty(), "expected monitor to open an alert");

    // Verify incident(s) with policy_id attached have onCallPoliciesStartedAt + real execution log.
    let mut verified_incident_run = false;
    for inc_id in &incidents {
        let has_policy: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "IncidentOnCallDutyPolicy"
                   WHERE "incidentId" = $1 AND "onCallDutyPolicyId" = $2
               )"#,
        )
        .bind(inc_id)
        .bind(policy_id)
        .fetch_one(&pool)
        .await?;
        if !has_policy {
            continue;
        }
        verified_incident_run = true;
        let started: bool = sqlx::query_scalar(
            r#"SELECT "onCallPoliciesStartedAt" IS NOT NULL FROM "Incident" WHERE "_id" = $1"#,
        )
        .bind(inc_id)
        .fetch_one(&pool)
        .await?;
        assert!(started, "Incident.onCallPoliciesStartedAt must be stamped");

        let runs: Vec<ScheduledRun> = sqlx::query_as(
            r#"SELECT "onCallDutyPolicyId", "status", "userNotificationEventType",
                      "testPageRecordKind", "isObserverPage", "pagingStartsAt" IS NOT NULL,
                      "lastExecutedEscalationRuleOrder"
               FROM "OnCallDutyPolicyExecutionLog"
               WHERE "triggeredByIncidentId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(inc_id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            runs,
            vec![(
                policy_id,
                "Scheduled".to_string(),
                "Incident Created".to_string(),
                None,
                false,
                true,
                None,
            )]
        );
        let run_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "OnCallDutyPolicyExecutionLog"
               WHERE "triggeredByIncidentId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(inc_id)
        .fetch_all(&pool)
        .await?;
        assert!(run_ids.iter().all(|id| id.get_version_num() == 7));
    }
    assert!(
        verified_incident_run,
        "fixture cOff should open at least one incident with policy attached"
    );

    // Verify alert(s) with policy_id attached have onCallPoliciesStartedAt + real execution log.
    let mut verified_alert_run = false;
    for alert_id in &alerts {
        let has_policy: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "AlertOnCallDutyPolicy"
                   WHERE "alertId" = $1 AND "onCallDutyPolicyId" = $2
               )"#,
        )
        .bind(alert_id)
        .bind(policy_id)
        .fetch_one(&pool)
        .await?;
        if !has_policy {
            continue;
        }
        verified_alert_run = true;
        let started: bool = sqlx::query_scalar(
            r#"SELECT "onCallPoliciesStartedAt" IS NOT NULL FROM "Alert" WHERE "_id" = $1"#,
        )
        .bind(alert_id)
        .fetch_one(&pool)
        .await?;
        assert!(started, "Alert.onCallPoliciesStartedAt must be stamped");

        let runs: Vec<ScheduledRun> = sqlx::query_as(
            r#"SELECT "onCallDutyPolicyId", "status", "userNotificationEventType",
                      "testPageRecordKind", "isObserverPage", "pagingStartsAt" IS NOT NULL,
                      "lastExecutedEscalationRuleOrder"
               FROM "OnCallDutyPolicyExecutionLog"
               WHERE "triggeredByAlertId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(alert_id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            runs,
            vec![(
                policy_id,
                "Scheduled".to_string(),
                "Alert Created".to_string(),
                None,
                false,
                true,
                None,
            )]
        );
    }
    assert!(
        verified_alert_run,
        "fixture cOff should open at least one alert with policy attached"
    );
    Ok(())
}

/// An on-call policy run the fallback scheduler could not start pages nobody: it is counted
/// for OneUptime Health > Delivery and Admin Health as a run not started (#14868, Node's
/// `OnCallPolicyStartFailures.report`), as `record_on_call` counts one. The test PostgreSQL
/// refuses every run here; keys of this test's own in the Valkey every test shares, taken out
/// after.
#[tokio::test]
async fn an_on_call_policy_run_that_could_not_start_is_counted() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let prefix = format!("ou-monitor-test:{}:", Uuid::new_v4());
    let ledger = DeliveryLedger::new(Arc::clone(&valkey)).with_prefix(&prefix);
    ou_delivery_ledger::install(ledger.clone());
    let node = Node::load()?;
    let scenario = node.scenario("offline-opens")?;
    seed_project(&pool, &node, scenario).await?;
    let monitor_id = node.monitor_id()?;
    seed_monitor(
        &pool,
        &node,
        monitor_id,
        "Shop",
        node.steps(),
        node.id("online")?,
    )
    .await?;
    sqlx::raw_sql(
        r#"CREATE FUNCTION refuse_the_run() RETURNS trigger AS $$
           BEGIN RAISE EXCEPTION 'the run is refused'; END $$ LANGUAGE plpgsql;
           CREATE TRIGGER refuse_the_run BEFORE INSERT ON "OnCallDutyPolicyExecutionLog"
           FOR EACH ROW EXECUTE FUNCTION refuse_the_run();"#,
    )
    .execute(&pool)
    .await?;

    let stand_ins = StandIns::new(&pool);
    let records = records_on(&pool, &stand_ins, &EnvSource::new())?;
    let identity = node.identity()?;
    let resources = MonitorRecordResources::for_evaluation(None);
    let opening = Opening {
        monitor: &identity,
        monitor_id,
        project_id: node.project_id()?,
        criteria: node.criteria_named("cOff")?,
        root_cause: "Monitor offline",
        check: &scenario["check"],
        resources: &resources,
    };
    let incidents = records
        .open_for_criteria(
            RecordKind::Incident,
            opening,
            &[],
            &DependencySuppression::default(),
        )
        .await;
    let paged: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(DISTINCT "incidentId") FROM "IncidentOnCallDutyPolicy"
           WHERE "incidentId" = ANY($1)"#,
    )
    .bind(&incidents)
    .fetch_one(&pool)
    .await?;
    assert!(
        paged > 0,
        "fixture cOff should open an incident with a policy"
    );
    let runs: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(runs, 0);

    // Counted without being waited for.
    let field = "on_call_policy|server|1|not_started|";
    let mut counted = 0;
    for _ in 0..50 {
        let read = ledger.read(Utc::now()).await?;
        counted = read
            .hours
            .iter()
            .filter(|count| count.key.to_field() == field)
            .map(|count| count.count)
            .sum::<u64>();
        if counted >= 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let hour = Utc::now().timestamp_millis().div_euclid(HOUR_MS) * HOUR_MS;
    for hour in [hour - HOUR_MS, hour] {
        valkey.delete(&ledger.minutes_key(hour)).await?;
        valkey.delete(&ledger.hours_key(hour)).await?;
    }
    assert_eq!(i64::try_from(counted)?, paged);
    // And for whoever runs OneUptime, by the policy's role and the kind of record: a policy a
    // record holds pages as responders. The counts are this process's, and nextest runs each
    // test in a process of its own.
    assert_eq!(
        ON_CALL_POLICY_START_FAILURE_COUNT.sum_of(&[
            ("on_call.page.role", "responder"),
            ("notification.trigger.type", "incident"),
        ]),
        paged as f64
    );
    Ok(())
}

/// One `OpenStackResource` row of the monitor's project, in `RegionOne`.
async fn seed_open_stack_row(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    kind: &str,
    external_id: &str,
    hypervisor: Option<&str>,
    project: Option<&str>,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "OpenStackResource"
           ("_id", "version", "projectId", "openStackCloudId", "kind", "externalId", "name",
            "regionName", "hypervisorName", "openStackProjectId", "facts", "lastSeenAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, 'RegionOne', $7, $8, '{}'::jsonb, NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(cloud_id)
    .bind(kind)
    .bind(external_id)
    .bind(match kind {
        "Project" => "web",
        _ => hypervisor.unwrap_or(external_id),
    })
    .bind(hypervisor)
    .bind(project)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn an_incident_on_an_openstack_hypervisor_hands_over_who_its_notices_tell() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let node = Node::load()?;
    let scenario = node.scenario("offline-opens")?;
    seed_project(&pool, &node, scenario).await?;
    let monitor_id = node.monitor_id()?;
    let project_id = node.project_id()?;
    seed_monitor(
        &pool,
        &node,
        monitor_id,
        "Hypervisors",
        node.steps(),
        node.id("online")?,
    )
    .await?;
    // An OpenStack cloud of the project, a host of it where web runs an instance, and web's
    // address turned on, its preview seen.
    let cloud_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OpenStackCloud" ("_id", "projectId", "name", "slug", "otelCollectorStatus", "version")
           VALUES ($1, $2, 'east', $3, 'connected', 1)"#,
    )
    .bind(cloud_id)
    .bind(project_id)
    .bind(format!("c-{}", cloud_id.simple()))
    .execute(&pool)
    .await?;
    seed_open_stack_row(
        &pool,
        project_id,
        cloud_id,
        "Hypervisor",
        "RegionOne/compute-1",
        Some("compute-1"),
        None,
    )
    .await?;
    seed_open_stack_row(
        &pool,
        project_id,
        cloud_id,
        "Instance",
        "vm-1",
        Some("compute-1"),
        Some("p1"),
    )
    .await?;
    seed_open_stack_row(&pool, project_id, cloud_id, "Project", "p1", None, None).await?;
    let notice_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OpenStackProjectNotice"
           ("_id", "version", "projectId", "openStackCloudId", "openStackProjectId", "email",
            "isEnabled", "previewedRecipient", "previewSeenAt")
           VALUES ($1, 1, $2, $3, 'p1', 'ops@example.com', TRUE, 'email:ops@example.com', NOW())"#,
    )
    .bind(notice_id)
    .bind(project_id)
    .bind(cloud_id)
    .execute(&pool)
    .await?;

    let stand_ins = StandIns::new(&pool);
    let records = records_on(&pool, &stand_ins, &EnvSource::new())?;
    let criteria = node.criteria_named("cOff")?;
    let identity = node.identity()?;
    let resources = MonitorRecordResources::for_evaluation(None);
    let opening = Opening {
        monitor: &identity,
        monitor_id,
        project_id,
        criteria,
        root_cause: "compute-1 stopped reporting",
        check: &scenario["check"],
        resources: &resources,
    };
    let labels: Map<String, Value> = json!({
        "resource.openstack.cloud.name": "east",
        "openstack.region.name": "RegionOne",
        "hostname": "compute-1",
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let none = DependencySuppression::default();
    for kind in [RecordKind::Incident, RecordKind::Alert] {
        let opened = records
            .open_for_criteria_with_series(
                kind,
                opening,
                &[],
                &none,
                Some("compute-1"),
                Some(&labels),
                None,
            )
            .await;
        assert!(!opened.is_empty(), "the monitor opens its {kind:?}");
    }

    // The incident's create carries who is to be told, for its first steps to write down.
    let incident = stand_ins.handed("Incident");
    let handed = incident.last().ok_or("the incident's create")?;
    let notices = &handed.misc["monitorCreateAdditions"]["openStackNotices"];
    assert_eq!(notices["openStackCloudId"], json!(cloud_id.to_string()));
    assert_eq!(notices["partKey"], json!("host:RegionOne/compute-1"));
    assert_eq!(
        notices["told"][0]["openStackProjectNoticeId"],
        json!(notice_id.to_string())
    );
    assert_eq!(notices["told"][0]["openStackProjectId"], json!("p1"));
    assert_eq!(
        notices["told"][0]["facts"]["partWords"],
        json!("A compute host")
    );
    assert_eq!(
        notices["told"][0]["facts"]["holdings"],
        json!({ "instanceCount": 1 })
    );
    assert_eq!(
        notices["line"],
        json!("**OpenStack project notices:**\n\n- Will tell web: 1 recipient.")
    );
    assert_eq!(
        handed.misc["monitorCreateAdditions"]["monitorName"],
        json!(identity.name)
    );
    // An alert tells no project: only an incident does.
    let alert = stand_ins.handed("Alert");
    let handed = alert.last().ok_or("the alert's create")?;
    assert_eq!(handed.misc.get("monitorCreateAdditions"), None);
    Ok(())
}

/// A monitor that cannot read who owns the network device it watches opens its records all the
/// same, and hands them the device: their creates read whose they are.
#[tokio::test]
async fn a_device_whose_owners_cannot_be_read_is_handed_to_the_create_of_its_records() -> TestResult
{
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let node = Node::load()?;
    let scenario = node.scenario("offline-opens")?;
    seed_project(&pool, &node, scenario).await?;
    let (monitor_id, project_id) = (node.monitor_id()?, node.project_id()?);
    let steps = node.steps();
    let online = node.id("online")?;
    seed_monitor(&pool, &node, monitor_id, "Core switch", steps, online).await?;
    let [device, owner] = [Uuid::new_v4(), Uuid::new_v4()];
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug")
           VALUES ($1, 1, 'ada@example.com', 'ada')"#,
    )
    .bind(owner)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "probeId", "name", "slug", "hostname")
           VALUES ($1, 1, $2, $3, 'Core switch', 'core-switch', 'localhost')"#,
    )
    .bind(device)
    .bind(project_id)
    .bind(node.probe_id()?)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceOwnerUser" ("version", "projectId", "networkDeviceId", "userId")
           VALUES (1, $1, $2, $3)"#,
    )
    .bind(project_id)
    .bind(device)
    .bind(owner)
    .execute(&pool)
    .await?;
    // Connections that find an empty table of that name first, without a column.
    sqlx::raw_sql(r#"CREATE SCHEMA away; CREATE TABLE away."NetworkDeviceOwnerUser" ()"#)
        .execute(&pool)
        .await?;
    let options = pool.connect_options().as_ref().clone();
    let away = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options.options([("search_path", "away,public")]))
        .await?;

    let watches = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{
            "_type": "MonitorStep",
            "value": { "id": "step", "networkDeviceMonitor": { "networkDeviceId": device } },
        }] },
    });
    let identity = node.identity()?;
    let owned = json!({ "_type": "ObjectID", "value": owner });
    for (pool, is_read) in [(&pool, true), (&away, false)] {
        let stand_ins = StandIns::new(pool);
        let records = records_on(pool, &stand_ins, &EnvSource::new())?;
        let resources = MonitorRecordResources::for_evaluation(Some(&watches));
        let opening = Opening {
            monitor: &identity,
            monitor_id,
            project_id,
            criteria: node.criteria_named("cOff")?,
            root_cause: "The switch does not answer.",
            check: &scenario["check"],
            resources: &resources,
        };
        for (kind, table) in [
            (RecordKind::Incident, "Incident"),
            (RecordKind::Alert, "Alert"),
        ] {
            let suppression = DependencySuppression::default();
            let opened = records
                .open_for_criteria(kind, opening, &[], &suppression)
                .await;
            assert!(!opened.is_empty(), "{table}, read: {is_read}");
            for create in stand_ins.handed(table) {
                let owners = create.misc["ownerUsers"].as_array().ok_or("owners")?;
                assert_eq!(owners.contains(&owned), is_read, "{table}: {owners:?}");
                let handed_over = create.misc.get(DEVICE_WITH_OWNERS_UNREAD);
                let unread = json!(device);
                assert_eq!(handed_over, (!is_read).then_some(&unread), "{table}");
                assert_eq!(create.misc["notifyOwners"], json!(true), "{table}");
            }
        }
    }
    Ok(())
}

/// Reads exact `"Host"` table scan counts from `pg_stat_user_tables` on a single-connection
/// pool after forcing PostgreSQL 15+ to flush the backend's pending statistics immediately
/// (`pg_stat_force_next_flush` bypasses the 500ms `PGSTAT_MIN_INTERVAL` throttle).
async fn host_table_scans(pool: &PgPool) -> Result<i64, Box<dyn Error>> {
    sqlx::query("SELECT pg_stat_force_next_flush()")
        .execute(pool)
        .await?;
    sqlx::query("SELECT pg_stat_clear_snapshot()")
        .execute(pool)
        .await?;
    let scans: i64 = sqlx::query_scalar(
        r#"SELECT COALESCE(seq_scan, 0) + COALESCE(idx_scan, 0)
           FROM pg_stat_user_tables
           WHERE relname = 'Host'"#,
    )
    .fetch_one(pool)
    .await?;
    Ok(scans)
}

#[tokio::test]
async fn grouped_monitor_resolves_many_series_together_and_reads_each_table_once() -> TestResult {
    let (pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let node = Node::load()?;
    let scenario = node.scenario("offline-opens")?;
    seed_project(&pool, &node, scenario).await?;
    let monitor_id = node.monitor_id()?;
    let project_id = node.project_id()?;
    seed_monitor(
        &pool,
        &node,
        monitor_id,
        "Fleet CPU",
        node.steps(),
        node.id("online")?,
    )
    .await?;
    let other_project = Uuid::parse_str(ELSEWHERE)?;

    // Seed 12 hosts in the monitor's project + 1 host in another project (must never link) +
    // 1 Kubernetes cluster + 1 service.
    let mut host_ids: Vec<(String, Uuid)> = Vec::new();
    let base_time = Utc
        .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
        .single()
        .ok_or("valid timestamp")?;
    for i in 1..=12usize {
        let id = Uuid::new_v4();
        let ident = format!("fleet-host-{i:02}");
        let ts = base_time + chrono::Duration::seconds(i as i64);
        sqlx::query(
            r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $3, $3, $4, $4)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(&ident)
        .bind(ts)
        .execute(&pool)
        .await?;
        host_ids.push((ident, id));
    }
    let foreign_host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'foreign-host', 'foreign-host', 'foreign-host', NOW(), NOW())"#,
    )
    .bind(foreign_host_id)
    .bind(other_project)
    .execute(&pool)
    .await?;

    let cluster_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier")
           VALUES ($1, 1, $2, 'prod-k8s', 'prod-k8s', 'prod-k8s')"#,
    )
    .bind(cluster_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let service_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'checkout-api', 'checkout-api')"#,
    )
    .bind(service_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // 1. Read together, each series names the same resources, in the same order, as read alone.
    //    An id that is none and a name with a NUL byte are of no row, and keep nothing from the
    //    other series.
    let (h1_name, h1_id) = &host_ids[0];
    let (_h2_name, h2_id) = &host_ids[1];
    let s_by_braced_id: Map<String, Value> = json!({
        "oneuptime.host.id": format!("{{{}}}", h1_id.to_string().to_uppercase()),
        "resource.k8s.cluster.name": "prod-k8s",
        "service.name": "checkout-api"
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let s_by_id_and_name: Map<String, Value> = json!({
        "oneuptime.host.id": h2_id.to_string(),
        "host.name": h1_name
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let s_foreign: Map<String, Value> = json!({
        "oneuptime.host.id": foreign_host_id.to_string(),
        "host.name": "foreign-host"
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let s_bad_uuid: Map<String, Value> = json!({
        "oneuptime.host.id": "not-a-uuid"
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let s_nul_name: Map<String, Value> = json!({
        "host.name": "bad\0host"
    })
    .as_object()
    .cloned()
    .unwrap_or_default();

    // Use a single-connection pool for all Host reads measured via `pg_stat_user_tables` so
    // `pg_stat_force_next_flush()` flushes every prior Host scan on that exact backend before
    // `scans_before` and never races another pooled connection's 500ms flush timer.
    let single_conn_pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(pg.url())
        .await?;

    let series = [
        &s_by_braced_id,
        &s_by_id_and_name,
        &s_foreign,
        &s_bad_uuid,
        &s_nul_name,
    ];
    let batch = resolve_many_series(&single_conn_pool, project_id, &series, "Metrics").await?;
    assert_eq!(batch.len(), series.len());
    for (together, labels) in batch.iter().zip(series) {
        let alone = series_resources(&single_conn_pool, project_id, labels, "Metrics").await?;
        assert_eq!(together, &alone, "{labels:?}");
    }
    let resolved_multi = &batch[0];
    assert_eq!(resolved_multi.ids(ResourceKind::Host), &[h1_id.to_string()]);
    assert_eq!(
        resolved_multi.ids(ResourceKind::KubernetesCluster),
        &[cluster_id.to_string()]
    );
    assert_eq!(
        resolved_multi.ids(ResourceKind::Service),
        &[service_id.to_string()]
    );
    // id rows come before name rows (h2 by id, then h1 by name).
    assert_eq!(
        batch[1].ids(ResourceKind::Host),
        &[h2_id.to_string(), h1_id.to_string()]
    );
    // A host of another project, an id that is none and a name that no row can have name nothing.
    assert!(batch[2..].iter().all(ResolvedResources::is_empty));

    // 2. A grouped evaluation: 12 breaching host series and one whose id is none open both an
    //    incident and an alert. Every record gets its own host, and PostgreSQL looks through
    //    `"Host"` once for all of them, not once for each record.
    let stand_ins = StandIns::new(&pool);
    let records = records_on(&pool, &stand_ins, &EnvSource::new())?;
    let criteria = node.criteria_named("cOff")?;
    let identity = node.identity()?;
    let resources = MonitorRecordResources::for_evaluation(None);
    let opening = Opening {
        monitor: &identity,
        monitor_id,
        project_id,
        criteria,
        root_cause: "High CPU on host",
        check: &scenario["check"],
        resources: &resources,
    };

    let fleet_labels: Vec<Map<String, Value>> = host_ids
        .iter()
        .map(|(ident, _)| {
            json!({ "oneuptime.host.name": ident })
                .as_object()
                .cloned()
                .unwrap_or_default()
        })
        .collect();
    let mut batch_refs: Vec<&Map<String, Value>> = fleet_labels.iter().collect();
    batch_refs.push(&s_bad_uuid);

    // Measure `"Host"` table scans strictly for the 12-series batch resolve on `single_conn_pool`
    // so `pg_stat_force_next_flush()` flushes that exact backend's stats immediately (without
    // racing PG's 500ms `PGSTAT_MIN_INTERVAL` or confounding with the per-record
    // `project_references` + `IncidentHost`/`AlertHost` FK checks on `create`).
    let scans_before = host_table_scans(&single_conn_pool).await?;
    resources
        .resolve_series(
            &single_conn_pool,
            project_id,
            &identity.monitor_type,
            &batch_refs,
        )
        .await;
    let scans_after_batch = host_table_scans(&single_conn_pool).await?;
    let batch_host_scans = scans_after_batch - scans_before;
    assert_eq!(
        batch_host_scans, 1,
        "12 host series must batch into exactly 1 Host table scan, got {batch_host_scans}"
    );

    // Rename every host's `hostIdentifier` after batch resolution (preserving `_id` and
    // `projectId` so `project_references` and `IncidentHost`/`AlertHost` FKs still validate).
    // If any of the 24 record creations bypassed `MonitorRecordResources` and ran a per-series
    // `series_resources` lookup by `hostIdentifier`, it would find no Host and fail below!
    sqlx::query(
        r#"UPDATE "Host"
           SET "hostIdentifier" = "hostIdentifier" || '-renamed-after-batch'
           WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert!(
        series_resources(&pool, project_id, &fleet_labels[0], &identity.monitor_type)
            .await?
            .ids(ResourceKind::Host)
            .is_empty(),
        "uncached per-series lookup must see renamed hostIdentifier and return no host"
    );

    let none = DependencySuppression::default();
    for ((ident, expected_host_id), labels) in host_ids.iter().zip(fleet_labels.iter()) {
        for kind in [RecordKind::Incident, RecordKind::Alert] {
            let opened = records
                .open_for_criteria_with_series(
                    kind,
                    opening,
                    &[],
                    &none,
                    Some(ident),
                    Some(labels),
                    None,
                )
                .await;
            assert!(!opened.is_empty(), "expected {kind:?} opened for {ident}");
        }
        let inc_handed = stand_ins.handed("Incident");
        let last_inc = inc_handed.last().ok_or("incident handed")?;
        assert_eq!(
            last_inc.data.get("hosts"),
            Some(&json!([expected_host_id.to_string()])),
            "incident for {ident} must link its host from the batch cache"
        );
        let alert_handed = stand_ins.handed("Alert");
        let last_alert = alert_handed.last().ok_or("alert handed")?;
        assert_eq!(
            last_alert.data.get("hosts"),
            Some(&json!([expected_host_id.to_string()])),
            "alert for {ident} must link its host from the batch cache"
        );
    }

    // The series whose id is none opens the criteria's two incidents too, which link no host.
    let of_no_host = records
        .open_for_criteria_with_series(
            RecordKind::Incident,
            opening,
            &[],
            &none,
            Some("bad-uuid-series"),
            Some(&s_bad_uuid),
            None,
        )
        .await;
    assert_eq!(of_no_host.len(), 2);
    let handed = stand_ins.handed("Incident");
    let newest = handed.iter().rev().take(of_no_host.len());
    let hosts: Vec<Option<&Value>> = newest.map(|one| one.data.get("hosts")).collect();
    assert_eq!(hosts, [None, None]);

    // Nothing more is opened for a series that has one open.
    let existing_alert = OpenRecord {
        named: NamedRecord {
            id: Uuid::new_v4(),
            ..NamedRecord::default()
        },
        created_criteria_id: criteria
            .get("id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        created_template_id: None,
        series_fingerprint: Some("fleet-host-01".to_owned()),
        series_labels: None,
        rolled_up_fingerprints: Vec::new(),
    };
    let opened = records
        .open_for_criteria_with_series(
            RecordKind::Alert,
            opening,
            &[existing_alert],
            &none,
            Some("fleet-host-01"),
            Some(&fleet_labels[0]),
            None,
        )
        .await;
    assert!(opened.is_empty(), "{opened:?}");

    Ok(())
}

#[tokio::test]
async fn monitor_evaluation_defers_state_change_feeds_on_resolve_and_timeline_recovery(
) -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let node = Node::load()?;
    let base = node.scenario("offline-opens")?;
    seed_project(&pool, &node, base).await?;
    let monitor_id = node.monitor_id()?;
    let (online, _) = (node.id("online")?, node.id("offline")?);
    seed_monitor(&pool, &node, monitor_id, "Shop", node.steps(), online).await?;
    let stand_ins = StandIns::new(&pool);
    let records = records_on(&pool, &stand_ins, &EnvSource::new())?;
    let statuses = Statuses::at(online);
    let evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        statuses,
        records,
        Arc::new(LocalCacheBackend::new(100)),
    );
    let at = now()?;

    // 1. Go down (opens incidents + alert), then recover (resolves them).
    let down = evaluator
        .evaluate_probe_response(&base["check"], at)
        .await?;
    assert!(!down.incidents_opened.is_empty());
    assert!(!down.alerts_opened.is_empty());

    let up_check = check_of(&node, monitor_id, true, 12.5)?;
    let up = evaluator
        .evaluate_probe_response(&up_check, at + chrono::Duration::seconds(10))
        .await?;
    assert!(!up.incidents_resolved.is_empty());
    assert!(!up.alerts_resolved.is_empty());

    for table in ["IncidentStateTimeline", "AlertStateTimeline"] {
        let handed = stand_ins.handed(table);
        assert!(!handed.is_empty(), "expected {table} creates on resolve");
        assert!(
            handed.iter().all(|item| item.defer_state_change_feed),
            "every {table} written during evaluation must defer state-change feeds: {handed:?}"
        );
    }

    // 2. Interrupted timeline recovery (`follow_its_timeline` -> `go_on_with_create`) must also
    //    set `defer_state_change_feed = true`.
    let down_again = evaluator
        .evaluate_probe_response(&base["check"], at + chrono::Duration::seconds(20))
        .await?;
    let inc_id = *down_again
        .incidents_opened
        .first()
        .ok_or("expected reopened incident")?;
    let resolved_state: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "IncidentState"
           WHERE "projectId" = $1 AND "isResolvedState" = TRUE LIMIT 1"#,
    )
    .bind(node.project_id()?)
    .fetch_one(&pool)
    .await?;
    // Seed a timeline row in resolved state while Incident.currentIncidentStateId is still open,
    // and force the stand-in to reject a duplicate timeline so `follow_its_timeline` runs.
    sqlx::query(
        r#"INSERT INTO "IncidentStateTimeline"
             ("_id", "version", "projectId", "incidentId", "incidentStateId", "startsAt")
           VALUES ($1, 1, $2, $3, $4, now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(node.project_id()?)
    .bind(inc_id)
    .bind(resolved_state)
    .execute(&pool)
    .await?;
    *stand_ins.timelines.lock() = Timelines::AlreadyInState;
    let recovered = evaluator
        .evaluate_probe_response(&up_check, at + chrono::Duration::seconds(30))
        .await?;
    assert!(recovered.incidents_resolved.contains(&inc_id));
    let resumed = stand_ins.resumed_defers.lock().clone();
    assert!(
        resumed
            .iter()
            .any(|&(table, defers)| table == "IncidentStateTimeline" && defers),
        "expected follow_its_timeline to resume with defer_state_change_feed = true, got {resumed:?}"
    );

    Ok(())
}
