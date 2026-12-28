//! What the two steps answer, log, hand on and write, as Node's own code did when it was run on
//! the stories of `node_from_another_tool.json`.

use super::*;
use crate::components::{BaseModelStore, InMemoryBaseModelStore};
use crate::principal::RunPrincipal;
use crate::test_step_context::StepHarness;
use async_trait::async_trait;
use parking_lot::Mutex;
use std::sync::Arc;

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

/// Node's answers.
fn recorded() -> Fallible<Value> {
    let text = include_str!("../../tests/fixtures/node_from_another_tool.json");
    Ok(serde_json::from_str(text)?)
}

fn rows<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map(Vec::as_slice).unwrap_or_default()
}

fn object(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// The records of a project as their services keep them: a new one gets its ID, its number and
/// the first state, a row of a timeline moves its record, and the newest is read first.
#[derive(Debug)]
struct Project {
    kind: FromAnotherToolKind,
    rows: InMemoryBaseModelStore,
    /// The tables that fail, each at the call after so many more, and how.
    failing: Mutex<Vec<(String, usize, WorkflowError)>>,
    /// What the steps wrote, each with the story's name for its table.
    wrote: Mutex<Vec<Value>>,
    /// The story's names for the IDs of the records there are.
    names: Mutex<Vec<(String, String)>>,
}

impl Project {
    /// The tables a story speaks of, and what it calls them.
    fn tables(kind: FromAnotherToolKind) -> [(&'static str, &'static str); 5] {
        [
            ("records", kind.table_name()),
            ("states", kind.state_table()),
            ("severities", kind.severity_table()),
            ("timeline", kind.timeline_table()),
            ("notes", kind.note_table()),
        ]
    }

    /// The column that holds the state a record is in.
    fn state_column(kind: FromAnotherToolKind) -> &'static str {
        match kind {
            FromAnotherToolKind::Incident => "currentIncidentStateId",
            FromAnotherToolKind::Alert => "currentAlertStateId",
        }
    }

    /// The project of a story, with its states, its severities and the records it begins with.
    fn of(story: &Value) -> Self {
        let kind = match story["kind"].as_str() {
            Some("alert") => FromAnotherToolKind::Alert,
            _ => FromAnotherToolKind::Incident,
        };
        let project = Self {
            kind,
            rows: InMemoryBaseModelStore::default(),
            failing: Mutex::default(),
            wrote: Mutex::default(),
            names: Mutex::new(vec![("<project>".to_string(), "proj-1".to_string())]),
        };
        for (table, noun, listed) in [
            (kind.state_table(), "state", "states"),
            (kind.severity_table(), "severity", "severities"),
        ] {
            for row in rows(story, listed) {
                project.keep(table, noun, object(row));
            }
        }
        for seed in rows(story, "seeds") {
            let mut record = Map::from_iter([
                (
                    "title".to_string(),
                    json!(seed["title"].as_str().unwrap_or("Existing")),
                ),
                ("customFields".to_string(), seed["customFields"].clone()),
                (
                    kind.severity_id_column().to_string(),
                    json!(project.id_of("<severity 1>")),
                ),
            ]);
            let mut states = rows(story, "states").iter();
            if let Some(at) = states.position(|state| state["name"] == seed["stateName"]) {
                let state = project.id_of(&format!("<state {}>", at + 1));
                record.insert(Self::state_column(kind).to_string(), json!(state));
            }
            project.keep(kind.table_name(), "record", record);
        }
        project
    }

    /// The ID the story calls `name`.
    fn id_of(&self, name: &str) -> String {
        let names = self.names.lock();
        let found = names.iter().find(|(called, _)| called == name);
        found.map(|(_, id)| id.clone()).unwrap_or_default()
    }

    /// Keeps `row`, the next `noun` of the story.
    fn keep(&self, table: &str, noun: &str, mut row: Map<String, Value>) -> Value {
        let mut names = self.names.lock();
        let of_its_kind = |(name, _): &&(String, String)| name.starts_with(&format!("<{noun} "));
        let count = names.iter().filter(of_its_kind).count() + 1;
        let id = Uuid::from_u128(names.len() as u128 + 1).to_string();
        names.push((format!("<{noun} {count}>"), id.clone()));
        if noun == "record" {
            let prefix = match self.kind {
                FromAnotherToolKind::Incident => "INC",
                FromAnotherToolKind::Alert => "ALT",
            };
            row.insert(self.kind.number_column().to_string(), json!(count));
            row.insert(
                self.kind.number_with_prefix_column().to_string(),
                json!(format!("{prefix}-{count}")),
            );
            let first = names.iter().find(|(name, _)| name == "<state 1>");
            row.entry(Self::state_column(self.kind))
                .or_insert(json!(first.map(|(_, id)| id)));
        }
        self.rows
            .seed_record(table, "proj-1", &id, row.clone(), false);
        row.insert("_id".to_string(), json!(id));
        Value::Object(row)
    }

    /// `value` with each of the story's names in place of the ID it stands for, or the other way.
    fn named(&self, value: &Value, is_to_ids: bool) -> Fallible<Value> {
        let names = self.names.lock();
        let text = names.iter().fold(value.to_string(), |text, (name, id)| {
            let (from, to) = if is_to_ids { (name, id) } else { (id, name) };
            text.replace(from.as_str(), to)
        });
        Ok(serde_json::from_str(&text)?)
    }

    /// Lets `table` fail at the call after `calls` more, as one whose database is away.
    fn goes_away(&self, table: &str, calls: usize) {
        let error = refused("The database is away.".to_string());
        self.failing.lock().push((table.to_string(), calls, error));
    }

    fn fail(&self, table: &str) -> Result<(), WorkflowError> {
        let mut failing = self.failing.lock();
        for (_, left, _) in failing.iter_mut().filter(|(name, ..)| name == table) {
            *left = left.wrapping_sub(1);
        }
        let failed = failing.iter().position(|(_, left, _)| *left == usize::MAX);
        match failed.map(|at| failing.remove(at)) {
            Some((.., error)) => Err(error),
            None => Ok(()),
        }
    }
}

#[async_trait]
impl BaseModelStore for Project {
    async fn is_private_record(&self, table_name: &str, record_id: &str) -> bool {
        self.rows.is_private_record(table_name, record_id).await
    }

    async fn create_one(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        data: Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        let tables = Self::tables(self.kind);
        let called = tables.iter().find(|(_, table)| *table == table_name);
        let called = called.map_or(table_name, |(name, _)| name);
        // As Node's record has it: also a write that is then refused.
        self.wrote.lock().push(json!({ called: data }));
        self.fail(table_name)?;
        if table_name == self.kind.table_name() {
            return Ok(self.keep(table_name, "record", data));
        }
        self.rows.create_one(table_name, principal, data).await
    }

    async fn find_many(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        select: Option<&Map<String, Value>>,
        limit: usize,
    ) -> Result<Vec<Value>, WorkflowError> {
        self.fail(table_name)?;
        let mut found = self
            .rows
            .find_many(table_name, principal, query, select, usize::MAX)
            .await?;
        if table_name == self.kind.table_name() {
            found.reverse();
        }
        found.truncate(limit);
        Ok(found)
    }

    async fn update_many(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        data: &Map<String, Value>,
        skip: usize,
        limit: usize,
    ) -> Result<usize, WorkflowError> {
        self.wrote.lock().push(json!({ "updated": table_name }));
        self.rows
            .update_many(table_name, principal, query, data, skip, limit)
            .await
    }

    async fn delete_many(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        skip: usize,
        limit: usize,
    ) -> Result<usize, WorkflowError> {
        self.wrote.lock().push(json!({ "deleted": table_name }));
        self.rows
            .delete_many(table_name, principal, query, skip, limit)
            .await
    }
}

/// What the step told, of one event: as the recorded answers are written.
async fn told(project: &Arc<Project>, args: &Value) -> Fallible<Value> {
    let given = object(&project.named(args, true)?);
    let mut harness = StepHarness::new();
    let done = {
        let mut context = harness.context();
        context.model_store = Arc::clone(project) as _;
        run_from_another_tool(project.kind, &given, &mut context).await?
    };
    let returned: Value = done.return_values.into();
    assert_eq!(
        done.execute_port_reason.as_deref(),
        returned["summary"].as_str()
    );

    let mut said = harness.logs.to_vec();
    assert_eq!(said.pop().as_deref(), returned["summary"].as_str());
    let mut answer = json!({
        "args": args,
        "port": done.execute_port,
        "summary": returned["summary"],
        "record": returned["record"],
    });
    let wrote = std::mem::take(&mut *project.wrote.lock());
    if !said.is_empty() {
        answer["said"] = json!(said);
    }
    if !wrote.is_empty() {
        answer["wrote"] = json!(wrote);
    }
    project.named(&answer, false)
}

#[tokio::test]
async fn each_event_does_and_says_what_it_did_on_node() -> Fallible<()> {
    let recorded = recorded()?;
    for story in rows(&recorded, "stories") {
        let about = format!("{} of an {}", story["about"], story["kind"]);
        let project = Arc::new(Project::of(story));
        for (at, step) in rows(story, "steps").iter().enumerate() {
            for fail in rows(story, "fails") {
                if fail["step"] == at {
                    let tables = Project::tables(project.kind);
                    let table = tables.iter().find(|(name, _)| fail["table"] == *name);
                    let (_, table) = table.ok_or("no such table")?;
                    project.goes_away(table, 0);
                }
            }
            assert_eq!(&told(&project, &step["args"]).await?, step, "{about}, {at}");
        }
    }
    Ok(())
}

#[test]
fn settings_are_read_as_node_reads_them() -> Fallible<()> {
    let recorded = recorded()?;
    for row in rows(&recorded, "happened") {
        let read = row["read"].as_str().unwrap_or_default().to_string();
        let action = match row["action"].as_str() {
            Some("open") => Action::Open,
            Some("acknowledge") => Action::Move(Goal::Acknowledged),
            Some("resolve") => Action::Move(Goal::Resolved),
            Some("note") => Action::Note,
            Some("move-to-state") => Action::Move(Goal::Named(read)),
            _ => Action::None,
        };
        assert_eq!(read_what_happened(Some(&row["given"])), action, "{row}");
    }
    for row in rows(&recorded, "fields") {
        let read = read_outside_id_field(Some(&row["given"]));
        assert_eq!(read.as_deref(), row["read"].as_str(), "{row}");
    }
    for row in rows(&recorded, "ids") {
        assert_eq!(row["read"], read_text(Some(&row["given"])), "{row}");
    }
    for row in rows(&recorded, "customs") {
        // Keys without quotes are read here, as in every setting that takes JSON.
        let fields = match row["given"].as_str() {
            Some("{a:1}") => json!({ "a": 1 }),
            _ => row["fields"].clone(),
        };
        let read = read_custom_fields(Some(&row["given"]));
        assert_eq!(json!(read), fields, "{row}");
    }
    for row in rows(&recorded, "picked") {
        let named = rows(row, "names").iter().enumerate();
        let severities: Vec<Value> = named
            .map(|(at, name)| json!({ "_id": format!("id-{}", at + 1), "name": name }))
            .collect();
        let given = js_trim(row["given"].as_str().unwrap_or_default());
        let picked = pick_severity(given, &severities);
        let is_named = row["namedBy"] != "none";
        assert_eq!(
            json!(picked),
            if is_named {
                row["index"].clone()
            } else {
                Value::Null
            },
            "{row}"
        );
    }
    Ok(())
}

/// An incident that is open pages, though the database cannot say what it looks like now.
#[tokio::test]
async fn what_was_opened_or_moved_is_so_when_it_cannot_be_read_again() -> Fallible<()> {
    let story = json!({
        "kind": "incident",
        "states": [
            { "name": "Identified", "order": 1 },
            { "name": "Acknowledged", "order": 2, "isAcknowledgedState": true },
        ],
        "severities": [{ "name": "Major", "order": 1 }],
    });
    let project = Arc::new(Project::of(&story));
    let away = "Could not read INC-1 again, so the next steps get what was known of it before: The database is away.";
    let known = json!({
        "_id": "<record 1>", "title": "Disk full",
        "incidentNumber": 1, "incidentNumberWithPrefix": "INC-1"
    });
    // The look-up, the write, and then what fails.
    project.goes_away("Incident", 2);
    let opened = told(
        &project,
        &json!({ "what-happened": "open", "outside-id": 7, "title": "Disk full", "severity": "Major" }),
    )
    .await?;
    assert_eq!(opened["port"], "opened");
    assert_eq!(opened["summary"], "Opened INC-1 at Major for externalId 7.");
    assert_eq!(opened["said"], json!([away]));
    assert_eq!(opened["record"], known);

    project.goes_away("Incident", 1);
    let moved = told(
        &project,
        &json!({ "what-happened": "ack", "outside-id": 7 }),
    )
    .await?;
    assert_eq!(moved["port"], "updated");
    assert_eq!(moved["summary"], "Moved INC-1 to Acknowledged.");
    assert_eq!(moved["said"], json!([away]));
    assert_eq!(
        moved["record"]["currentIncidentState"]["name"],
        "Identified"
    );
    Ok(())
}

/// What a run's steps may not do is said as every step that writes records says it: with the
/// step's name, and who may.
#[tokio::test]
async fn a_refusal_names_the_step() -> Fallible<()> {
    for (kind, step) in [
        ("incident", "Incident From Another Tool"),
        ("alert", "Alert From Another Tool"),
    ] {
        let severities = json!([{ "name": "Major", "order": 1 }]);
        let project = Arc::new(Project::of(
            &json!({ "kind": kind, "severities": severities }),
        ));
        let reason = WorkflowError::NotAuthorized("Only some roles may.".to_string());
        let table = project.kind.table_name().to_string();
        project.failing.lock().push((table, 1, reason));
        let args = json!({ "what-happened": "open", "outside-id": 7, "title": "Disk full" });
        let answer = told(&project, &args).await?;
        assert_eq!(answer["port"], "error");
        assert_eq!(
            answer["summary"],
            format!("\"{step}\" was refused. Workflow steps can do only what a Project Admin of this project can do: Only some roles may.")
        );
    }
    Ok(())
}
