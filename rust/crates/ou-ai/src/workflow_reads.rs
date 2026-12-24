//! `query_workflows` (Node's `QueryWorkflowsTool`): the project's workflows with how their last
//! runs ended; and one workflow in detail, with the end of a failed run's log and, where asked,
//! its steps and connections as `update_workflow` takes them.
//!
//! The steps are shown whole or not at all: a draft cut short and written back would remove the
//! rest. What of them was shown is given besides, so that a chat can hold a change the model
//! writes from them to it before anyone approves it.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::agentic::ReadDetails;
use crate::read_widgets::shown::{cells_with, figure, named, yes_or_no};
use crate::read_widgets::{Column, ReadCard, ReadWidget};
use crate::setup_actions::reads::{row_flag, row_id};
use crate::setup_actions::words::{term, text as said, PluralTemplate, Sentence};
use crate::setup_actions::workflow::graph_revision_of;
use crate::tool_frame::fit_to_frame;
use crate::tool_serialize::{
    arg_boolean, arg_number, arg_string, iso, serialize_rows, Row, HIDE_ALL,
};
use crate::workflow_draft::shown::steps_as_shown;

/// The read of the project's workflows.
pub(crate) const QUERY_WORKFLOWS: &str = "query_workflows";

/// How the runs end that count as failures (`RUN_FAILURE_STATUSES`).
const FAILED_RUNS: [&str; 4] = [
    "Error",
    "Timeout",
    "Workflow Count Exceeded",
    "Not Scheduled",
];
/// A run's status, and how the Dashboard names it (`WORKFLOW_STATUS_LABELS`).
const RUN_STATUSES: [(&str, &str); 8] = [
    ("Scheduled", "Scheduled"),
    ("Running", "Running"),
    ("Waiting", "Waiting"),
    ("Success", "Executed"),
    ("Error", "Error"),
    ("Timeout", "Timeout"),
    ("Workflow Count Exceeded", "Execution Exceeded Current Plan"),
    ("Not Scheduled", "Not Scheduled"),
];
/// A workflow that was read with its last runs (`AI_READ_CITATION_PLURALS.workflow`).
const WITH_ITS_RUNS: PluralTemplate = PluralTemplate {
    one: "Workflow \"{{name}}\" ({{count}} recent run)",
    other: "Workflow \"{{name}}\" ({{count}} recent runs)",
};
/// How many of the listed workflows' last runs the list counts (`RECENT_RUNS_LOOKBACK`).
const RECENT_RUNS_LOOKBACK: u32 = 50;
/// How much of a failed run's log is shown, from its end, where the failure is
/// (`LOG_TAIL_CHARS`).
const LOG_TAIL_LENGTH: usize = 450;
/// Longer than any citation id a result is framed with.
const LONGEST_CITATION_ID: &str = "C999999";

/// `AI_READ_RECORD_TABLE_LINES.workflowArchived`.
const ARCHIVED_WORKFLOW_NOTE: &str =
    "This workflow is archived, so it does not run from any trigger. Unarchive it to run it again.";
const STEPS_TOO_LONG: &str = "\nThis workflow's steps are too long to read here, so they cannot be changed with update_workflow. Tell the user to change them in its Builder.";
/// Said where the runs are left out, so that none is not read as none.
const RUNS_NOT_READABLE: &str =
    "\nThe user may not read the runs of workflows, so this does not say how they ran.";

/// As whom, and where, workflows are read.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WorkflowReader<'a> {
    pub(crate) project_id: Uuid,
    pub(crate) service: &'a PgService,
    pub(crate) props: &'a InteractionProps,
}

/// The steps a read showed the model, as they are saved.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StepsShown {
    pub(crate) workflow_id: Uuid,
    pub(crate) graph: Option<Value>,
    pub(crate) graph_revision: i64,
}

/// What a read gives the model, its secrets out.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WorkflowsRead {
    pub(crate) text: String,
    pub(crate) row_count: usize,
    /// What its source is called, and what the answer shows of it.
    pub(crate) details: ReadDetails,
    /// The steps it shows; none when it shows none.
    pub(crate) steps_shown: Option<StepsShown>,
}

impl WorkflowReader<'_> {
    /// The rows of `table` in this project that meet `query`, newest first.
    async fn newest(
        &self,
        table: &'static str,
        query: Map<String, Value>,
        columns: &[&str],
        skip: u64,
        limit: u32,
    ) -> Result<Vec<PgRow>, DbError> {
        let select: Map<String, Value> = columns
            .iter()
            .map(|column| ((*column).to_string(), Value::Bool(true)))
            .collect();
        let newest_first = Map::from_iter([("createdAt".to_string(), json!("DESC"))]);
        let found = self
            .service
            .find_by(
                descriptor(table)?,
                self.in_project(query),
                Some(&select),
                Some(&newest_first),
                skip,
                limit,
                self.props,
                false,
            )
            .await?;
        Ok(found.rows)
    }

    /// The query held to the project: a workflow's id is the model's word.
    fn in_project(&self, mut query: Map<String, Value>) -> Map<String, Value> {
        query.insert("projectId".to_string(), json!(self.project_id.to_string()));
        query
    }

    /// The newest runs that meet `query`; none when the person may not read runs, which a
    /// permission of its own decides.
    async fn runs(
        &self,
        query: Map<String, Value>,
        columns: &[&str],
        limit: u32,
    ) -> Result<Option<Vec<PgRow>>, DbError> {
        match self.newest("WorkflowLog", query, columns, 0, limit).await {
            Ok(runs) => Ok(Some(runs)),
            Err(DbError::NotAuthorized(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

fn descriptor(table: &'static str) -> Result<&'static PgTableDescriptor, DbError> {
    find_table(table).ok_or_else(|| DbError::Database(format!("the table {table} is not known")))
}

/// A row's text; "" when it has none.
fn row_text(row: &PgRow, column: &str) -> String {
    row.get(column)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn row_moment(row: &PgRow, column: &str) -> Option<DateTime<Utc>> {
    let text = row.get(column)?.as_str()?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|moment| moment.with_timezone(&Utc))
}

/// A moment as a row shows it; nothing for none.
fn moment_json(moment: Option<DateTime<Utc>>) -> Value {
    json!(moment.map(iso))
}

/// The end of a log (`tailOfLog`).
fn tail_of_log(logs: &str) -> String {
    let units: Vec<u16> = logs.encode_utf16().collect();
    let Some(from) = units
        .len()
        .checked_sub(LOG_TAIL_LENGTH)
        .filter(|at| *at > 0)
    else {
        return logs.to_string();
    };
    format!(
        "\u{2026} {}",
        String::from_utf16_lossy(units.get(from..).unwrap_or_default())
    )
}

fn is_failed(run: &PgRow) -> bool {
    FAILED_RUNS.contains(&row_text(run, "workflowStatus").as_str())
}

/// `query_workflows`, read as the reader's person (`QueryWorkflowsTool.execute`).
pub(crate) async fn query_workflows(
    reader: &WorkflowReader<'_>,
    args: &Map<String, Value>,
) -> Result<WorkflowsRead, DbError> {
    match arg_string(args, "workflowId") {
        Some(workflow_id) => read_one(reader, args, workflow_id).await,
        None => list(reader, args).await,
    }
}

/// One workflow with its last runs, and its steps with `includeSteps`.
async fn read_one(
    reader: &WorkflowReader<'_>,
    args: &Map<String, Value>,
    workflow_id: &str,
) -> Result<WorkflowsRead, DbError> {
    let include_steps = arg_boolean(args, "includeSteps") == Some(true);
    let mut columns = vec![
        "name",
        "description",
        "isEnabled",
        "isArchived",
        "createdAt",
    ];
    if include_steps {
        columns.extend(["graph", "graphRevision"]);
    }
    let workflow = match Uuid::parse_str(workflow_id) {
        Ok(id) => {
            let by_id = Map::from_iter([("_id".to_string(), json!(id.to_string()))]);
            let found = reader.newest("Workflow", by_id, &columns, 0, 1).await?;
            found.into_iter().next().map(|workflow| (id, workflow))
        }
        // No workflow goes by anything else.
        Err(_) => None,
    };
    let Some((id, mut workflow)) = workflow else {
        let nothing = serialize_rows::<&str>(&[], HIDE_ALL);
        return Ok(WorkflowsRead {
            text: nothing.text,
            row_count: 0,
            details: ReadDetails::of(called(workflow_id), Some(page_of(workflow_id))),
            steps_shown: None,
        });
    };
    let runs_limit = u32::try_from(arg_number(args, "runsLimit", 10, 1, 20)).unwrap_or(10);
    let runs = reader
        .runs(
            Map::from_iter([("workflowId".to_string(), json!(id.to_string()))]),
            &[
                "_id",
                "workflowStatus",
                "startedAt",
                "completedAt",
                "resumeAt",
                "createdAt",
                "logs",
                "isTestRun",
            ],
            runs_limit,
        )
        .await?;

    let is_archived = row_flag(&workflow, "isArchived");
    let mut rows: Vec<Row> = vec![vec![
        ("record", json!("workflow")),
        ("id", json!(id.to_string())),
        ("name", json!(row_text(&workflow, "name"))),
        ("description", json!(row_text(&workflow, "description"))),
        ("enabled", json!(row_flag(&workflow, "isEnabled"))),
        ("archived", json!(is_archived.then_some(true))),
        ("createdAt", moment_json(row_moment(&workflow, "createdAt"))),
    ]];
    let run_rows: Vec<Row> = runs.iter().flatten().map(run_row).collect();
    let name = row_text(&workflow, "name");
    let count_of_runs = runs.as_ref().map(Vec::len);
    let page = page_of(&id.to_string());
    let widget = if run_rows.is_empty() {
        card(&workflow, count_of_runs).into()
    } else {
        runs_table(&workflow, &run_rows)
    };
    rows.extend(run_rows);

    let serialized = serialize_rows(&rows, HIDE_ALL);
    let details = match count_of_runs {
        Some(count) => ReadDetails::of(
            Sentence::counting(
                WITH_ITS_RUNS,
                i64::try_from(count).unwrap_or(i64::MAX),
                vec![("name", said(&name))],
            ),
            Some(page.clone()),
        ),
        None => ReadDetails::of(called(&name), Some(page.clone())),
    }
    .told_as(&serialized)
    .showing(Some(widget.opening(page)));
    let mut text = serialized.text;
    if is_archived {
        text = format!("{ARCHIVED_WORKFLOW_NOTE}\n{text}");
    }
    if runs.is_none() {
        text.push_str(RUNS_NOT_READABLE);
    }
    let mut steps_shown = None;
    if include_steps {
        let graph = workflow.remove("graph").filter(|graph| !graph.is_null());
        let steps = steps_as_shown(graph.as_ref());
        let whole =
            format!("{text}\nIts steps and connections, as update_workflow takes them:\n{steps}");
        let (_, is_cut) = fit_to_frame(
            QUERY_WORKFLOWS,
            &whole,
            LONGEST_CITATION_ID,
            serialized.row_count,
        );
        if is_cut {
            text.push_str(STEPS_TOO_LONG);
        } else {
            text = whole;
            steps_shown = Some(StepsShown {
                workflow_id: id,
                graph,
                graph_revision: graph_revision_of(&workflow),
            });
        }
    }
    Ok(WorkflowsRead {
        text,
        row_count: serialized.row_count,
        details,
        steps_shown,
    })
}

/// A workflow by its name, or its id where no name is known.
fn called(name: &str) -> Sentence {
    Sentence::of("Workflow {{id}}", vec![("id", said(name))])
}

/// A workflow's own page.
fn page_of(id: &str) -> Value {
    json!({ "type": "WorkflowView", "params": { "workflowId": id } })
}

/// The table of a workflow's last runs, of their rows.
fn runs_table(workflow: &PgRow, runs: &[Row]) -> ReadWidget {
    let columns = [
        Column::text("status", "Status"),
        Column::date("startedAt", "Started"),
        Column::date("completedAt", "Completed"),
        Column::number("durationSeconds", "Duration (s)"),
    ];
    let cells = cells_with(runs, &columns, |key, value| match key {
        "status" => named(value, &RUN_STATUSES),
        _ => value.into(),
    });
    let title = Sentence::of(
        "Workflow \"{{name}}\" — recent runs",
        vec![("name", said(row_text(workflow, "name")))],
    );
    let table = ReadWidget::table(&title, &columns, cells);
    if row_flag(workflow, "isArchived") {
        table.saying(&Sentence::plain(ARCHIVED_WORKFLOW_NOTE))
    } else if row_flag(workflow, "isEnabled") {
        table
    } else {
        table.saying(&Sentence::plain("This workflow is disabled."))
    }
}

/// The card of a workflow that has not run (`getUnrunWorkflowCardWords`), or whose runs the
/// person may not read: they are not counted then.
fn card(workflow: &PgRow, count_of_runs: Option<usize>) -> ReadCard {
    let name = row_text(workflow, "name");
    let description = row_text(workflow, "description");
    let mut facts = vec![(
        term("Enabled").into(),
        yes_or_no(row_flag(workflow, "isEnabled")),
    )];
    if row_flag(workflow, "isArchived") {
        let does_not_run = term("Yes - does not run");
        facts.push((term("Archived").into(), does_not_run.into()));
    }
    facts.extend(count_of_runs.map(|count| (term("Recent runs").into(), figure(count).into())));
    ReadCard {
        title: format!("Workflow \"{name}\""),
        heading: match name.is_empty() {
            true => "Workflow".to_string(),
            false => name,
        },
        kind: "Workflow",
        line: match description.is_empty() {
            true => Vec::new(),
            false => vec![json!(description).into()],
        },
        facts,
        status_color: None,
    }
}

/// A run of a workflow as a row.
fn run_row(run: &PgRow) -> Row {
    let started = row_moment(run, "startedAt");
    let completed = row_moment(run, "completedAt");
    let took = started
        .zip(completed)
        .map(|(started, completed)| (completed - started).num_seconds());
    let logs = row_text(run, "logs");
    vec![
        ("record", json!("run")),
        ("runId", json!(row_text(run, "_id"))),
        ("status", json!(row_text(run, "workflowStatus"))),
        ("startedAt", moment_json(started)),
        ("completedAt", moment_json(completed)),
        ("durationSeconds", json!(took)),
        ("resumeAt", moment_json(row_moment(run, "resumeAt"))),
        // A person ran it from the Builder while the workflow was off: said only then, so that
        // a workflow that is off is not read as running.
        ("testRun", json!(row_flag(run, "isTestRun").then_some(true))),
        // Only a failed run carries its log: that is where the answer lies.
        (
            "logTail",
            json!((is_failed(run) && !logs.is_empty()).then(|| tail_of_log(&logs))),
        ),
    ]
}

/// How the last runs of a workflow ended (`WorkflowRunOutcome`).
#[derive(Debug, Default)]
struct Outcome {
    last_status: String,
    last_at: Option<DateTime<Utc>>,
    runs: u32,
    failures: u32,
}

impl Outcome {
    /// None before a first run.
    fn last_status(&self) -> Option<&str> {
        Some(self.last_status.as_str()).filter(|status| !status.is_empty())
    }
}

/// The project's workflows that are not archived, newest first, each with how its last runs
/// ended.
async fn list(
    reader: &WorkflowReader<'_>,
    args: &Map<String, Value>,
) -> Result<WorkflowsRead, DbError> {
    let limit = u32::try_from(arg_number(args, "limit", 10, 1, 25)).unwrap_or(10);
    let skip = u64::try_from(arg_number(args, "skip", 0, 0, 500)).unwrap_or(0);
    // An archived workflow never runs, so the list leaves it out, as the Workflows page does.
    let not_archived = Map::from_iter([(
        "isArchived".to_string(),
        json!({ "_type": "EqualToOrNull", "value": false }),
    )]);
    let workflows = reader
        .newest(
            "Workflow",
            not_archived.clone(),
            &["_id", "name", "description", "isEnabled", "createdAt"],
            skip,
            limit,
        )
        .await?;
    let total = reader
        .service
        .count_by(
            descriptor("Workflow")?,
            reader.in_project(not_archived),
            None,
            reader.props,
            false,
        )
        .await?
        .count;

    let ids: Vec<String> = workflows
        .iter()
        .filter_map(|workflow| row_id(workflow, "_id"))
        .map(|id| id.to_string())
        .collect();
    // One query for all of them, newest run first.
    let runs = if ids.is_empty() {
        Some(Vec::new())
    } else {
        let of_these = Map::from_iter([(
            "workflowId".to_string(),
            json!({ "_type": "Includes", "value": ids }),
        )]);
        let columns = ["workflowId", "workflowStatus", "createdAt"];
        reader
            .runs(of_these, &columns, RECENT_RUNS_LOOKBACK)
            .await?
    };
    let mut outcomes: HashMap<Uuid, Outcome> = HashMap::new();
    for run in runs.iter().flatten() {
        let Some(workflow_id) = row_id(run, "workflowId") else {
            continue;
        };
        let outcome = outcomes.entry(workflow_id).or_insert_with(|| Outcome {
            last_status: row_text(run, "workflowStatus"),
            last_at: row_moment(run, "createdAt"),
            ..Outcome::default()
        });
        outcome.runs += 1;
        outcome.failures += u32::from(is_failed(run));
    }

    let rows: Vec<Row> = workflows
        .iter()
        .map(|workflow| {
            let mut row: Row = vec![
                ("id", json!(row_text(workflow, "_id"))),
                ("name", json!(row_text(workflow, "name"))),
                ("description", json!(row_text(workflow, "description"))),
                ("enabled", json!(row_flag(workflow, "isEnabled"))),
            ];
            if runs.is_some() {
                let none = Outcome::default();
                let outcome = row_id(workflow, "_id")
                    .and_then(|id| outcomes.get(&id))
                    .unwrap_or(&none);
                row.extend([
                    ("lastRunStatus", json!(outcome.last_status())),
                    ("lastRunAt", moment_json(outcome.last_at)),
                    ("recentRuns", json!(outcome.runs)),
                    ("recentFailures", json!(outcome.failures)),
                ]);
            }
            row
        })
        .collect();
    let serialized = serialize_rows(&rows, HIDE_ALL);
    let shown = u64::try_from(rows.len()).unwrap_or(u64::MAX);
    let count = ("count", figure(shown));
    let label = if total > shown {
        Sentence::of(
            "Workflows (showing {{count}} of {{total}})",
            vec![count, ("total", figure(total))],
        )
    } else {
        Sentence::of("Workflows ({{count}} found)", vec![count])
    };
    let page = json!({ "type": "Workflows" });
    let table = (!rows.is_empty()).then(|| list_table(&rows, runs.is_some()).opening(page.clone()));
    let details = ReadDetails::of(label, Some(page))
        .told_as(&serialized)
        .showing(table);
    let mut text = serialized.text;
    if total > shown {
        text = format!(
            "Showing rows {}\u{2013}{} of {total} total. Pass skip to page further.\n{text}",
            skip + 1,
            skip + shown
        );
    }
    if runs.is_none() {
        text.push_str(RUNS_NOT_READABLE);
    }
    Ok(WorkflowsRead {
        text,
        row_count: serialized.row_count,
        details,
        steps_shown: None,
    })
}

/// The table of the workflows listed: each with how it last ran, where that may be read.
fn list_table(rows: &[Row], with_runs: bool) -> ReadWidget {
    let mut columns = vec![
        Column::text("name", "Name"),
        Column::text("enabled", "Enabled"),
    ];
    if with_runs {
        columns.extend([
            Column::text("lastRunStatus", "Last run"),
            Column::date("lastRunAt", "Last run at"),
            Column::number("recentFailures", "Recent failures"),
        ]);
    }
    let cells = cells_with(rows, &columns, |key, value| match key {
        "enabled" => yes_or_no(value == json!(true)),
        "lastRunStatus" => named(value, &RUN_STATUSES),
        _ => value.into(),
    });
    let title = Sentence::of("Workflows ({{count}})", vec![("count", figure(rows.len()))]);
    let table = ReadWidget::table(&title, &columns, cells);
    if !with_runs {
        return table;
    }
    table.saying(&Sentence::of(
        "Run outcomes from the last {{count}} runs across these workflows",
        vec![("count", figure(RECENT_RUNS_LOOKBACK))],
    ))
}

#[cfg(test)]
#[path = "workflow_reads_tests.rs"]
mod tests;
