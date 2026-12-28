//! A clean-up of a state timeline by a Delete Many or a Delete One step over PostgreSQL: each
//! record's current row stays, the rows that stay take no place in the step's limit, and the run's
//! log says how many stayed and why (#17238, Node's `DeleteStepsReportRowsKept`).

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_testkit::TestPgDatabase;
use ou_workflow::{
    ExecuteWorkflowRequest, InMemoryWorkflowQueue, InMemoryWorkflowStore, PgBaseModelStore,
    WorkflowDefinition, WorkflowEdge, WorkflowEngine, WorkflowGraph, WorkflowNode, WorkflowRunAs,
    WorkflowStatus,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

const WORKFLOW: &str = "wf-clean-up";

/// A timeline a workflow has delete steps for.
struct Timeline {
    table: &'static str,
    /// What the IDs of its steps begin with.
    steps: &'static str,
    /// The table of the records it is a history of, and the column that names one.
    record: (&'static str, &'static str),
    /// The table of the states, and the column that names one.
    state: (&'static str, &'static str),
    /// What a row of it is called.
    row: &'static str,
    /// What the log says always stays, and why.
    stays: &'static str,
}

const TIMELINES: [Timeline; 6] = [
    Timeline {
        table: "MonitorStatusTimeline",
        steps: "monitor-status-timeline",
        record: ("Monitor", "monitorId"),
        state: ("MonitorStatus", "monitorStatusId"),
        row: "Monitor Status Event",
        stays: "each monitor's current status, and every status event that covers part of the last 90 days, so status pages never show a monitor gray",
    },
    Timeline {
        table: "IncidentStateTimeline",
        steps: "incident-state-timeline",
        record: ("Incident", "incidentId"),
        state: ("IncidentState", "incidentStateId"),
        row: "Incident State Timeline",
        stays: "each incident's current state, so status pages always show it",
    },
    Timeline {
        table: "AlertStateTimeline",
        steps: "alert-state-timeline",
        record: ("Alert", "alertId"),
        state: ("AlertState", "alertStateId"),
        row: "Alert State Timeline",
        stays: "each alert's current state",
    },
    Timeline {
        table: "ScheduledMaintenanceStateTimeline",
        steps: "scheduled-maintenance-state-timeline",
        record: ("ScheduledMaintenance", "scheduledMaintenanceId"),
        state: ("ScheduledMaintenanceState", "scheduledMaintenanceStateId"),
        row: "Scheduled Maintenance State Timeline",
        stays: "each maintenance event's current state, so status pages always show it",
    },
    Timeline {
        table: "IncidentEpisodeStateTimeline",
        steps: "incident-episode-state-timeline",
        record: ("IncidentEpisode", "incidentEpisodeId"),
        state: ("IncidentState", "incidentStateId"),
        row: "Incident Episode State Timeline",
        stays: "each incident episode's current state, so status pages always show it",
    },
    Timeline {
        table: "AlertEpisodeStateTimeline",
        steps: "alert-episode-state-timeline",
        record: ("AlertEpisode", "alertEpisodeId"),
        state: ("AlertState", "alertStateId"),
        row: "Alert Episode State Timeline",
        stays: "each alert episode's current state",
    },
];

/// What a run's delete step did: how many rows it says went, and the lines it wrote of them.
#[derive(Debug, PartialEq)]
struct Told {
    deleted: Value,
    lines: Vec<String>,
}

struct Project {
    _database: TestPgDatabase,
    pool: PgPool,
    engine: WorkflowEngine,
    workflows: Arc<InMemoryWorkflowStore>,
    /// Its rows, by table.
    ids: BTreeMap<&'static str, String>,
}

impl Project {
    async fn start() -> Fallible<Option<Self>> {
        let Some((database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let workflows = Arc::new(InMemoryWorkflowStore::default());
        let queue = Arc::new(InMemoryWorkflowQueue::default());
        let mut engine = WorkflowEngine::in_memory(Arc::clone(&workflows) as _, queue as _);
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let records = Arc::new(PgService::new(executor, PgServiceConfig::default()));
        engine.model_store = Arc::new(PgBaseModelStore::new(pool.clone(), records));
        let mut project = Self {
            _database: database,
            pool,
            engine,
            workflows,
            ids: BTreeMap::new(),
        };
        project
            .insert("Project", "name, slug", "'Acme', 'acme'")
            .await?;
        for (table, columns, values) in [
            ("MonitorStatus", "slug, priority", "'up', 1"),
            ("IncidentState", "slug, \"order\"", "'resolved', 3"),
            ("AlertState", "\"order\"", "3"),
            ("ScheduledMaintenanceState", "slug, \"order\"", "'done', 3"),
            ("IncidentSeverity", "slug, \"order\"", "'major', 1"),
            ("AlertSeverity", "slug, \"order\"", "'major', 1"),
        ] {
            let columns = format!("\"projectId\", name, color, {columns}");
            let values = format!("'{{Project}}', 'State', '#00ff00', {values}");
            project.insert(table, &columns, &values).await?;
        }
        Ok(Some(project))
    }

    /// Adds a row to `table`. A `{Table}` in `values` is the ID of that table's row, `{id}` its own.
    async fn insert(
        &mut self,
        table: &'static str,
        columns: &str,
        values: &str,
    ) -> Fallible<String> {
        let id = Uuid::new_v4().to_string();
        let mut insert = format!(
            "INSERT INTO \"{table}\" (_id, version, {columns}) VALUES ('{id}', 1, {values})"
        );
        insert = insert.replace("{id}", &id);
        for (table, id) in &self.ids {
            insert = insert.replace(&format!("{{{table}}}"), id);
        }
        sqlx::query(sqlx::AssertSqlSafe(insert))
            .execute(&self.pool)
            .await?;
        self.ids.insert(table, id.clone());
        Ok(id)
    }

    /// A new record `timeline` is a history of.
    async fn record(&mut self, timeline: &Timeline) -> Fallible<String> {
        let (columns, values) = match timeline.record.0 {
            "Monitor" => (
                "name, slug, \"monitorType\", \"currentMonitorStatusId\"",
                "'Site', '{id}', 'Website', '{MonitorStatus}'",
            ),
            "Incident" => (
                "title, slug, \"currentIncidentStateId\", \"incidentSeverityId\"",
                "'Down', '{id}', '{IncidentState}', '{IncidentSeverity}'",
            ),
            "Alert" => (
                "title, \"currentAlertStateId\", \"alertSeverityId\"",
                "'Disk full', '{AlertState}', '{AlertSeverity}'",
            ),
            "ScheduledMaintenance" => (
                "title, slug, \"currentScheduledMaintenanceStateId\", \"startsAt\", \"endsAt\"",
                "'Upgrade', '{id}', '{ScheduledMaintenanceState}', now(), now()",
            ),
            "IncidentEpisode" => (
                "title, \"currentIncidentStateId\"",
                "'Outage', '{IncidentState}'",
            ),
            _ => ("title, \"currentAlertStateId\"", "'Disks', '{AlertState}'"),
        };
        let columns = format!("\"projectId\", {columns}");
        let values = format!("'{{Project}}', {values}");
        self.insert(timeline.record.0, &columns, &values).await
    }

    /// Adds a row of `record` that began `from` hours ago and ended `to` hours ago, or is open.
    async fn row(
        &mut self,
        timeline: &Timeline,
        record: &str,
        (from, to): (i64, Option<i64>),
    ) -> Fallible<String> {
        let at = |hours: i64| -> DateTime<Utc> { Utc::now() - Duration::hours(hours) };
        let from = at(from).to_rfc3339();
        let to = to.map_or("NULL".to_string(), |to| {
            format!("'{}'", at(to).to_rfc3339())
        });
        let columns = format!(
            "\"projectId\", \"{}\", \"{}\", \"startsAt\", \"endsAt\", \"createdAt\"",
            timeline.record.1, timeline.state.1
        );
        let state = timeline.state.0;
        let values = format!("'{{Project}}', '{record}', '{{{state}}}', '{from}', {to}, '{from}'");
        self.insert(timeline.table, &columns, &values).await
    }

    /// The rows left of `record`, the oldest first.
    async fn left(&self, timeline: &Timeline, record: &str) -> Fallible<Vec<String>> {
        let select = format!(
            "SELECT _id::text FROM \"{}\" WHERE \"{}\" = '{record}' ORDER BY \"startsAt\"",
            timeline.table, timeline.record.1
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(select))
            .fetch_all(&self.pool)
            .await?)
    }

    /// Runs a workflow that is one delete step with `arguments`, as a schedule does.
    async fn clean_up(&self, step: &str, arguments: Value) -> Fallible<Told> {
        let node = |id: &str, component_id: &str, arguments: Value| WorkflowNode {
            id: id.to_string(),
            component_id: component_id.to_string(),
            is_trigger: id == "start",
            arguments: arguments.as_object().cloned().unwrap_or_default(),
            title: None,
        };
        self.workflows.upsert_workflow(WorkflowDefinition {
            id: WORKFLOW.to_string(),
            project_id: self.ids["Project"].clone(),
            name: "Clean up old history".to_string(),
            is_enabled: true,
            is_archived: false,
            trigger_id: Some("manual".to_string()),
            trigger_arguments: Map::new(),
            webhook_secret_key: None,
            webhook_signing_secret: None,
            incoming_email_secret_key: None,
            run_as: WorkflowRunAs::Default,
            graph: WorkflowGraph {
                nodes: vec![
                    node("start", "manual", json!({})),
                    node("delete", step, arguments),
                ],
                edges: vec![WorkflowEdge {
                    source_node_id: "start".to_string(),
                    source_port_id: "success".to_string(),
                    target_node_id: "delete".to_string(),
                }],
            },
        });
        let log = self
            .engine
            .execute(ExecuteWorkflowRequest {
                workflow_id: WORKFLOW.to_string(),
                workflow_log_id: None,
                data: json!({}).into(),
                is_test_run: false,
                is_dry_run: false,
                call_chain: Vec::new(),
                run_only_component_id: None,
                pinned_step_outputs: BTreeMap::new(),
                resume_state: None,
                started_by_user_id: None,
                caller_run_as: None,
                timeout_ms: None,
                fail_on_unresolved_references: false,
                record_trigger_chain: Vec::new(),
            })
            .await?;
        assert_eq!(log.workflow_status, WorkflowStatus::Success, "{}", log.logs);
        let ran = log.step_trace.iter().find(|ran| ran.node_id == "delete");
        let ran = ran.ok_or("the delete step ran")?;
        let told = |line: &str| {
            let said = ["Deleted ", "Kept "]
                .iter()
                .find_map(|word| line.find(word))?;
            Some(line[said..].to_string())
        };
        Ok(Told {
            deleted: ran.return_values["items-deleted"].clone().into(),
            lines: log.logs.lines().filter_map(told).collect(),
        })
    }
}

/// What a step says that deleted `deleted` rows of `timeline` and left `kept`.
fn told(timeline: &Timeline, deleted: u64, kept: u64) -> Told {
    let row = timeline.row;
    let mut lines = vec![format!("Deleted {deleted} {row}(s).")];
    if kept > 0 {
        let rows = if kept == 1 { "" } else { "s" };
        lines.push(format!(
            "Kept {kept} {row}{rows}, because some always stay: {}. To delete one particular {row}, query it by its ID.",
            timeline.stays
        ));
    }
    Told {
        deleted: json!(deleted),
        lines,
    }
}

/// Of a record that was created, acknowledged and resolved, a Delete Many leaves the row that says
/// it is resolved, and a Delete One takes the newest row it may take: the one before it.
#[tokio::test]
async fn a_clean_up_leaves_the_current_state_of_every_timeline_and_says_so() -> Fallible<()> {
    let Some(mut project) = Project::start().await? else {
        return Ok(());
    };
    for timeline in &TIMELINES {
        let mut records = Vec::new();
        for _ in 0..2 {
            let record = project.record(timeline).await?;
            let mut rows = Vec::new();
            for span in [(9600, Some(7200)), (7200, Some(4800)), (4800, None)] {
                rows.push(project.row(timeline, &record, span).await?);
            }
            records.push((record, rows));
        }
        let [(one, of_one), (other, of_other)] = records.as_slice() else {
            return Err("two records".into());
        };
        let of = |record: &str| json!({ "query": { timeline.record.1: record } });

        let step = format!("{}-delete-many", timeline.steps);
        let said = project.clean_up(&step, of(one)).await?;
        assert_eq!(said, told(timeline, 2, 1), "{step}");
        assert_eq!(project.left(timeline, one).await?, of_one[2..], "{step}");
        assert_eq!(project.left(timeline, other).await?, *of_other, "{step}");

        let step = format!("{}-delete-one", timeline.steps);
        for (deleted, left) in [
            (1, vec![of_other[0].clone(), of_other[2].clone()]),
            (1, vec![of_other[2].clone()]),
            (0, vec![of_other[2].clone()]),
        ] {
            let said = project.clean_up(&step, of(other)).await?;
            assert_eq!(said, told(timeline, deleted, 1), "{step}");
            assert_eq!(project.left(timeline, other).await?, left, "{step}");
        }

        // The row it names by its ID goes, and nothing is said to have stayed.
        let by_id = json!({ "query": { "_id": of_other[2] } });
        let said = project.clean_up(&step, by_id).await?;
        assert_eq!(said, told(timeline, 1, 0), "{step}");
    }
    Ok(())
}

/// A clean-up of 10 rows at a time reaches all the old rows of a monitor that changed 100 times
/// lately: those stay, and do not count for its limit.
#[tokio::test]
async fn a_clean_up_with_a_limit_gets_to_every_old_row() -> Fallible<()> {
    let Some(mut project) = Project::start().await? else {
        return Ok(());
    };
    let timeline = &TIMELINES[0];
    let monitor = project.record(timeline).await?;
    // 25 rows that ended more than 90 days ago, and 100 that began since.
    for day in 0..25 {
        let ended = (100 + day) * 24;
        project
            .row(timeline, &monitor, (ended + 24, Some(ended)))
            .await?;
    }
    let mut lately = Vec::new();
    for hour in (0..100).rev() {
        let to = (hour > 0).then_some(hour);
        lately.push(project.row(timeline, &monitor, (hour + 1, to)).await?);
    }
    for deleted in [10, 10, 5, 0] {
        let query = json!({ "query": { "monitorId": monitor }, "limit": 10 });
        let said = project
            .clean_up("monitor-status-timeline-delete-many", query)
            .await?;
        assert_eq!(said, told(timeline, deleted, 100));
    }
    assert_eq!(project.left(timeline, &monitor).await?, lately);
    Ok(())
}
