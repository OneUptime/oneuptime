//! `Incident From Another Tool` (`incident-from-another-tool`) and
//! `Alert From Another Tool` (`alert-from-another-tool`) workflow steps
//! (`#14458` Finding 1, porting Node's `FromAnotherTool/RecordFromAnotherTool.ts`).
//!
//! Reads and writes exclusively through [`crate::components::BaseModelStore`] under the
//! run's [`crate::principal::RunPrincipal`] so every RBAC rule, private-record check,
//! feed entry, on-call policy trigger, and webhook runs identically to a user action.

use ou_config::each_once;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::base_model::{link_affected_resources_setting, model_of, why_it_failed};
use crate::components::{ComponentRunContext, ComponentRunOutcome};
use crate::js::{js_trim, utf16_len, utf16_prefix, value_to_string};
use crate::json_tolerant::parse_tolerant_json;
use crate::step_log::StepLog;
use crate::types::WorkflowError;

/// Default custom field key used to store the external tool's problem ID.
pub(crate) const DEFAULT_OUTSIDE_ID_FIELD: &str = "externalId";
/// Maximum outside ID length accepted.
pub(crate) const MAX_OUTSIDE_ID_LENGTH: usize = 500;
/// Maximum `what-happened` length inspected.
pub(crate) const MAX_WHAT_HAPPENED_LENGTH: usize = 200;
/// How many states, or severities, of a project are read.
const MAX_ROWS: usize = 1_000;
/// What is read of a state: its name, its place and what it stands for.
const STATE_FIELDS: [&str; 5] = [
    "_id",
    "name",
    "order",
    "isAcknowledgedState",
    "isResolvedState",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FromAnotherToolKind {
    Incident,
    Alert,
}

impl FromAnotherToolKind {
    const fn table_name(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
        }
    }

    const fn noun(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
        }
    }

    const fn noun_cap(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
        }
    }

    const fn opened_verb(self) -> &'static str {
        match self {
            Self::Incident => "Opened",
            Self::Alert => "Created",
        }
    }

    const fn opened(self) -> &'static str {
        match self {
            Self::Incident => "opened",
            Self::Alert => "created",
        }
    }

    const fn severity_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentSeverity",
            Self::Alert => "AlertSeverity",
        }
    }

    const fn severity_id_column(self) -> &'static str {
        match self {
            Self::Incident => "incidentSeverityId",
            Self::Alert => "alertSeverityId",
        }
    }

    const fn severity_relation(self) -> &'static str {
        match self {
            Self::Incident => "incidentSeverity",
            Self::Alert => "alertSeverity",
        }
    }

    const fn state_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentState",
            Self::Alert => "AlertState",
        }
    }

    const fn state_relation(self) -> &'static str {
        match self {
            Self::Incident => "currentIncidentState",
            Self::Alert => "currentAlertState",
        }
    }

    const fn timeline_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentStateTimeline",
            Self::Alert => "AlertStateTimeline",
        }
    }

    const fn timeline_state_column(self) -> &'static str {
        match self {
            Self::Incident => "incidentStateId",
            Self::Alert => "alertStateId",
        }
    }

    const fn note_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentInternalNote",
            Self::Alert => "AlertInternalNote",
        }
    }

    const fn record_id_column(self) -> &'static str {
        match self {
            Self::Incident => "incidentId",
            Self::Alert => "alertId",
        }
    }

    const fn number_column(self) -> &'static str {
        match self {
            Self::Incident => "incidentNumber",
            Self::Alert => "alertNumber",
        }
    }

    const fn number_with_prefix_column(self) -> &'static str {
        match self {
            Self::Incident => "incidentNumberWithPrefix",
            Self::Alert => "alertNumberWithPrefix",
        }
    }
}

/// What an event asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    Open,
    Note,
    Move(Goal),
    /// Nothing: What Happened is empty.
    None,
}

/// Where an event moves its record.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Goal {
    Acknowledged,
    Resolved,
    /// The project's state of this name.
    Named(String),
}

/// What the step did: the output it takes, the sentence that says it, and the record as it is now.
struct Done {
    port: &'static str,
    summary: String,
    record: Option<Value>,
}

impl Done {
    fn unchanged(summary: String, record: Option<Value>) -> Self {
        Self {
            port: "unchanged",
            summary,
            record,
        }
    }

    fn updated(summary: String, record: Option<Value>) -> Self {
        Self {
            port: "updated",
            summary,
            record,
        }
    }
}

/// Why the step takes its Error output.
fn refused(reason: String) -> WorkflowError {
    WorkflowError::BadData(reason)
}

fn read_text(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(text)) => js_trim(text).to_string(),
        Some(number @ Value::Number(_)) => value_to_string(number),
        _ => String::new(),
    }
}

/// Whether a checkbox is on, as it is stored: `true`, or the text of it.
fn is_on(val: Option<&Value>) -> bool {
    match val {
        Some(Value::Bool(on)) => *on,
        Some(Value::String(text)) => text == "true",
        _ => false,
    }
}

/// An outside ID or a name as a sentence quotes it: on one line, and short.
fn quoted(value: &str) -> String {
    let line = value.replace(['\n', '\r'], " ");
    if utf16_len(&line) > 100 {
        format!("{}…", utf16_prefix(&line, 99))
    } else {
        line
    }
}

fn normalize_phrase(input: &str) -> String {
    let mut word = String::new();
    let mut last_space = false;
    for ch in input.to_lowercase().chars() {
        if matches!(ch, ' ' | '-' | '_' | '\t') {
            last_space = !word.is_empty();
            continue;
        }
        if last_space {
            word.push(' ');
            last_space = false;
        }
        word.push(ch);
    }
    word
}

fn read_what_happened(val: Option<&Value>) -> Action {
    let given = read_text(val);
    let clipped = utf16_prefix(&given, MAX_WHAT_HAPPENED_LENGTH);
    let is_state = clipped
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("state:"));
    if is_state {
        return match js_trim(&clipped[6..]) {
            "" => Action::None,
            name => Action::Move(Goal::Named(name.to_string())),
        };
    }
    match normalize_phrase(clipped).as_str() {
        _ if clipped.is_empty() => Action::None,
        "open" | "opened" | "create" | "created" | "declare" | "declared" | "new" | "problem"
        | "trigger" | "triggered" | "firing" | "alerting" | "alert" | "down" => Action::Open,
        "acknowledge" | "acknowledged" | "ack" | "acked" => Action::Move(Goal::Acknowledged),
        "resolve" | "resolved" | "recovery" | "recovered" | "ok" | "close" | "closed" | "clear"
        | "cleared" | "up" => Action::Move(Goal::Resolved),
        "note" | "update" | "updated" | "comment" | "commented" | "comment added" => Action::Note,
        _ => Action::Move(Goal::Named(clipped.to_string())),
    }
}

fn read_outside_id_field(val: Option<&Value>) -> Option<String> {
    let given = val.and_then(Value::as_str).map(js_trim).unwrap_or_default();
    if given.is_empty() {
        return Some(DEFAULT_OUTSIDE_ID_FIELD.to_string());
    }
    let is_key = given.len() <= 100
        && given.starts_with(|first: char| first.is_ascii_alphabetic())
        && given
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    is_key.then(|| given.to_string())
}

/// The Custom Fields setting: a JSON object, or the text of one; none when it is empty.
fn read_custom_fields(val: Option<&Value>) -> Option<Map<String, Value>> {
    match val {
        None | Some(Value::Null) => Some(Map::new()),
        Some(Value::Object(fields)) => Some(fields.clone()),
        Some(Value::String(text)) if js_trim(text).is_empty() => Some(Map::new()),
        Some(Value::String(text)) => match parse_tolerant_json(text) {
            Ok(Value::Object(fields)) => Some(fields),
            _ => None,
        },
        _ => None,
    }
}

/// The labels the setting names by ID, each once: a list, or text separated by commas or lines.
/// The run's log says how many entries are no ID.
fn read_labels(val: Option<&Value>, logs: &mut StepLog) -> Vec<Value> {
    let entries: Vec<String> = match val {
        Some(Value::Array(entries)) => entries
            .iter()
            .map(|entry| match entry {
                Value::Object(label) => read_text(label.get("_id")),
                Value::String(id) => js_trim(id).to_string(),
                _ => String::new(),
            })
            .collect(),
        Some(Value::String(text)) => text
            .split([',', '\n'])
            .map(|entry| js_trim(entry).to_string())
            .collect(),
        _ => Vec::new(),
    };
    let given = entries.into_iter().filter(|entry| !entry.is_empty());
    let (ids, others): (Vec<String>, Vec<String>) =
        given.partition(|entry| Uuid::parse_str(entry).is_ok());
    match others.len() {
        0 => {}
        1 => logs.push("Labels: 1 entry is not a label's ID and was left out.".to_string()),
        count => logs.push(format!(
            "Labels: {count} entries are not a label's ID and were left out."
        )),
    }
    let ids = each_once(ids).into_iter();
    ids.map(|id| json!({ "_id": id })).collect()
}

/// Which of `severities`, most severe first, a setting names: by ID or by name, in any case, or
/// by its place among them. None when it names none of them.
fn pick_severity(given: &str, severities: &[Value]) -> Option<usize> {
    if given.is_empty() {
        return None;
    }
    let wanted = given.to_lowercase();
    let called = |field: &str| {
        severities
            .iter()
            .position(|severity| js_trim(text_of(severity, field)).to_lowercase() == wanted)
    };
    called("_id").or_else(|| called("name")).or_else(|| {
        let least_severe = severities.len().checked_sub(1)?;
        match normalize_phrase(given).as_str() {
            "most severe" => Some(0),
            "middle" => Some(least_severe.div_ceil(2)),
            "least severe" => Some(least_severe),
            _ => None,
        }
    })
}

/// The text in a row's column, empty when there is none.
fn text_of<'a>(row: &'a Value, column: &str) -> &'a str {
    row.get(column).and_then(Value::as_str).unwrap_or_default()
}

fn id_of(row: &Value) -> Value {
    row.get("_id").cloned().unwrap_or_default()
}

/// A state's or a severity's place in the project's list.
fn order_of(row: &Value) -> f64 {
    let order = row.get("order").and_then(Value::as_f64);
    order.unwrap_or(f64::INFINITY)
}

fn number_of(record: &Value, kind: FromAnotherToolKind) -> String {
    match text_of(record, kind.number_with_prefix_column()) {
        "" => format!("the {}", kind.noun()),
        number => number.to_string(),
    }
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

fn select_of(columns: &[&str]) -> Map<String, Value> {
    let columns = columns.iter();
    columns
        .map(|column| (column.to_string(), Value::Bool(true)))
        .collect()
}

/// What the step hands on of its record, for the next steps to read: its ID, number and title,
/// and the state and severity it has.
fn record_select(kind: FromAnotherToolKind) -> Map<String, Value> {
    let mut select = select_of(&[
        "_id",
        "title",
        kind.number_column(),
        kind.number_with_prefix_column(),
    ]);
    select.insert(
        kind.severity_relation().to_string(),
        select_of(&["_id", "name"]).into(),
    );
    select.insert(
        kind.state_relation().to_string(),
        select_of(&STATE_FIELDS).into(),
    );
    select
}

/// The newest of the project's records that match `query`, with what the step hands on.
async fn find_record(
    kind: FromAnotherToolKind,
    mut query: Map<String, Value>,
    ctx: &ComponentRunContext<'_>,
) -> Result<Option<Value>, WorkflowError> {
    query.insert("projectId".to_string(), ctx.project_id.into());
    let select = record_select(kind);
    let found = ctx
        .model_store
        .find_many(kind.table_name(), ctx.principal, &query, Some(&select), 1)
        .await?;
    Ok(found.into_iter().next())
}

/// `record` as it is after the step opened or moved it. When it cannot be read, the run goes on
/// with what is known of it: what the step did is done.
async fn read_again(
    kind: FromAnotherToolKind,
    record: Value,
    ctx: &mut ComponentRunContext<'_>,
) -> Value {
    let query = Map::from_iter([("_id".to_string(), id_of(&record))]);
    match find_record(kind, query, ctx).await {
        Ok(found) => found.unwrap_or(record),
        Err(error) => {
            let number = number_of(&record, kind);
            ctx.logs.push(format!(
                "Could not read {number} again, so the next steps get what was known of it before: {error}"
            ));
            record
        }
    }
}

/// The project's rows of `table`, its states or severities, top to bottom.
async fn rows_in_order(
    table: &str,
    columns: &[&str],
    ctx: &ComponentRunContext<'_>,
) -> Result<Vec<Value>, WorkflowError> {
    let query = Map::from_iter([("projectId".to_string(), ctx.project_id.into())]);
    let select = select_of(columns);
    let mut rows = ctx
        .model_store
        .find_many(table, ctx.principal, &query, Some(&select), MAX_ROWS)
        .await?;
    rows.sort_by(|a, b| order_of(a).total_cmp(&order_of(b)));
    Ok(rows)
}

/// Executes `incident-from-another-tool` or `alert-from-another-tool`: its record is handed on
/// as every database step hands one on (`BaseModel.toJSON`).
pub(crate) async fn run_from_another_tool(
    kind: FromAnotherToolKind,
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let done = act(kind, args, ctx).await.unwrap_or_else(|error| {
        let title = format!("{} From Another Tool", kind.noun_cap());
        Done {
            port: "error",
            summary: why_it_failed(&title, ctx.principal, &error),
            record: None,
        }
    });
    ctx.logs.push(done.summary.clone());
    let select = record_select(kind);
    let record = done
        .record
        .map(|record| model_of(kind.table_name(), record, &select));
    let returned = json!({ "record": record, "summary": done.summary });
    Ok(ComponentRunOutcome {
        execute_port_reason: Some(done.summary),
        ..ComponentRunOutcome::ok(done.port, returned)
    })
}

async fn act(
    kind: FromAnotherToolKind,
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<Done, WorkflowError> {
    let noun = kind.noun();
    let action = read_what_happened(args.get("what-happened"));
    if action == Action::None {
        let summary = "What Happened is empty, so nothing changed.".to_string();
        return Ok(Done::unchanged(summary, None));
    }
    let field = read_outside_id_field(args.get("outside-id-field")).ok_or_else(|| {
        refused(
            "Outside ID Field must be a custom field's key: letters, digits and underscores, starting with a letter."
                .to_string(),
        )
    })?;
    let record_id = read_text(args.get("record-id"));
    let outside_id = read_text(args.get("outside-id"));
    if !record_id.is_empty() && Uuid::parse_str(&record_id).is_err() {
        return Err(refused(format!(
            "{} ID must be the ID of an {noun}, and \"{}\" is not one.",
            kind.noun_cap(),
            quoted(&record_id)
        )));
    }
    if record_id.is_empty() && outside_id.is_empty() {
        return Err(refused(format!(
            "Outside ID is empty, so the step cannot tell which {noun} the event is about."
        )));
    }
    if utf16_len(&outside_id) > MAX_OUTSIDE_ID_LENGTH {
        return Err(refused(format!(
            "Outside ID is longer than {MAX_OUTSIDE_ID_LENGTH} characters, so it is not an ID."
        )));
    }

    // The record is known by its own ID, or by the outside ID in its custom field.
    let (named, column, value) = if record_id.is_empty() {
        let held = Map::from_iter([(field.clone(), outside_id.as_str().into())]);
        let named = format!("{field} {}", quoted(&outside_id));
        (named, "customFields", held.into())
    } else {
        (format!("ID {record_id}"), "_id", record_id.as_str().into())
    };
    let query = Map::from_iter([(column.to_string(), value)]);
    let found = match find_record(kind, query, ctx).await {
        // A problem that pages nobody is worse than a problem with two records.
        Err(error) if action == Action::Open && record_id.is_empty() => {
            ctx.logs.push(format!(
                "Could not check whether an {noun} has {named} already, so a new one is {}: {error}",
                kind.opened()
            ));
            None
        }
        found => found?,
    };
    let Some(record) = found else {
        let doing = match action {
            Action::Open => {
                let held = (field.as_str(), outside_id.as_str());
                return open_record(kind, args, held, &named, ctx).await;
            }
            Action::Move(Goal::Acknowledged) => "there was nothing to acknowledge",
            Action::Move(Goal::Resolved) => "there was nothing to resolve",
            Action::Move(Goal::Named(_)) => "there was nothing to move",
            Action::Note | Action::None => "the note was not added",
        };
        let summary = format!("No {noun} has {named}, so {doing}.");
        return Ok(Done::unchanged(summary, None));
    };

    let number = number_of(&record, kind);
    let note = read_text(args.get("note"));
    let is_left_open =
        action == Action::Move(Goal::Resolved) && is_on(args.get("note-instead-of-resolving"));
    match action {
        Action::Open => {
            let summary = format!(
                "{} already has {named}, so no other {noun} was {}.",
                capitalize_first(&number),
                kind.opened()
            );
            Ok(Done::unchanged(summary, Some(record)))
        }
        Action::Move(goal) if !is_left_open => {
            let reason = read_text(args.get("reason"));
            if reason.is_empty() || note.is_empty() {
                let why = if reason.is_empty() { note } else { reason };
                return move_record(kind, record, &goal, &why, ctx).await;
            }
            // Worth keeping whether the record then moves or not.
            add_internal_note(kind, &record, &note, ctx).await?;
            let moved = move_record(kind, record, &goal, &reason, ctx).await?;
            let summary = format!("Added the note to {number}. {}", moved.summary);
            Ok(Done::updated(summary, moved.record))
        }
        _ if note.is_empty() => {
            let summary = if is_left_open {
                let number = capitalize_first(&number);
                format!("{number} was left for people to resolve, and Note is empty, so nothing was added.")
            } else {
                format!("Note is empty, so nothing was added to {number}.")
            };
            Ok(Done::unchanged(summary, Some(record)))
        }
        _ => {
            add_internal_note(kind, &record, &note, ctx).await?;
            let left = if is_left_open {
                ", and left it for people to resolve"
            } else {
                ""
            };
            let summary = format!("Added the note to {number}{left}.");
            Ok(Done::updated(summary, Some(record)))
        }
    }
}

/// Opens a record that keeps the outside ID in the custom field `held` names.
async fn open_record(
    kind: FromAnotherToolKind,
    args: &Map<String, Value>,
    held: (&str, &str),
    named: &str,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<Done, WorkflowError> {
    let noun = kind.noun();
    let title = read_text(args.get("title"));
    if title.is_empty() {
        return Err(refused(format!(
            "Title is empty, so no {noun} was {}.",
            kind.opened()
        )));
    }

    let severities = rows_in_order(kind.severity_table(), &["_id", "name", "order"], ctx).await?;
    let given = read_text(args.get("severity"));
    let picked = pick_severity(&given, &severities);
    let Some(severity) = severities.get(picked.unwrap_or_default()) else {
        return Err(refused(format!(
            "This project has no {noun} severities to put the {noun} at."
        )));
    };
    let severity_name = text_of(severity, "name");
    if picked.is_none() {
        ctx.logs.push(if given.is_empty() {
            format!("Severity is empty, so it is {severity_name}, the most severe.")
        } else {
            format!(
                "Severity \"{}\" names none of this project's {noun} severities, so it is {severity_name}, the most severe.",
                quoted(&given)
            )
        });
    }

    let mut custom_fields = read_custom_fields(args.get("custom-fields")).ok_or_else(|| {
        refused(format!(
            "Custom Fields must be a JSON object, such as {{\"caseNumber\": \"CAS-1\"}}. No {noun} was {}.",
            kind.opened()
        ))
    })?;
    // The outside ID last, so that no other field takes its place.
    let (field, outside_id) = held;
    if !outside_id.is_empty() {
        custom_fields.insert(field.to_string(), outside_id.into());
    }

    let mut data = Map::from_iter([
        ("projectId".to_string(), ctx.project_id.into()),
        ("title".to_string(), title.into()),
        (kind.severity_id_column().to_string(), id_of(severity)),
    ]);
    let description = read_text(args.get("description"));
    if !description.is_empty() {
        data.insert("description".to_string(), description.into());
    }
    if !custom_fields.is_empty() {
        data.insert("customFields".to_string(), custom_fields.into());
    }
    let labels = read_labels(args.get("labels"), ctx.logs);
    if !labels.is_empty() {
        data.insert("labels".to_string(), labels.into());
    }
    if kind == FromAnotherToolKind::Incident {
        let is_shown = is_on(args.get("show-on-status-pages"));
        for column in [
            "isVisibleOnStatusPage",
            "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated",
        ] {
            data.insert(column.to_string(), is_shown.into());
        }
    }
    link_affected_resources_setting(
        kind.table_name(),
        &mut data,
        None,
        args.get("affectedResources"),
        ctx.model_store.as_ref(),
        ctx.principal,
        ctx.logs,
    )
    .await?;

    let created = ctx
        .model_store
        .create_one(kind.table_name(), ctx.principal, data)
        .await?;
    let record = read_again(kind, created, ctx).await;
    let summary = format!(
        "{} {} at {}{}.",
        kind.opened_verb(),
        number_of(&record, kind),
        match severity_name {
            "" => "its severity".to_string(),
            name => quoted(name),
        },
        match outside_id {
            "" => String::new(),
            _ => format!(" for {named}"),
        }
    );
    Ok(Done {
        port: "opened",
        summary,
        record: Some(record),
    })
}

async fn add_internal_note(
    kind: FromAnotherToolKind,
    record: &Value,
    note: &str,
    ctx: &ComponentRunContext<'_>,
) -> Result<(), WorkflowError> {
    let row = Map::from_iter([
        ("projectId".to_string(), ctx.project_id.into()),
        (kind.record_id_column().to_string(), id_of(record)),
        ("note".to_string(), note.into()),
    ]);
    ctx.model_store
        .create_one(kind.note_table(), ctx.principal, row)
        .await?;
    Ok(())
}

/// Moves `record` forward to the state the event asks for, with `why` on its timeline. One at
/// that state or past it, or resolved, stays as it is: a state the project placed after its
/// resolved one is resolved too.
async fn move_record(
    kind: FromAnotherToolKind,
    record: Value,
    goal: &Goal,
    why: &str,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<Done, WorkflowError> {
    let noun = kind.noun();
    let states = rows_in_order(kind.state_table(), &STATE_FIELDS, ctx).await?;
    let is = |state: &Value, flag: &str| state.get(flag) == Some(&Value::Bool(true));
    let resolved = states.iter().find(|state| is(state, "isResolvedState"));
    let (target, wanted) = match goal {
        Goal::Acknowledged => {
            let acknowledged = states.iter().find(|state| is(state, "isAcknowledgedState"));
            (acknowledged, "acknowledged")
        }
        Goal::Resolved => (resolved, "resolved"),
        Goal::Named(name) => {
            let wanted = name.to_lowercase();
            let named = states
                .iter()
                .find(|state| js_trim(text_of(state, "name")).to_lowercase() == wanted);
            if named.is_none() {
                let summary = format!(
                    "\"{}\" is not open, acknowledge, resolve or note, nor one of this project's {noun} states, so its state did not change.",
                    quoted(name)
                );
                return Ok(Done::unchanged(summary, Some(record)));
            }
            (named, "")
        }
    };
    let Some(target) = target else {
        return Err(refused(format!(
            "This project has no {wanted} {noun} state."
        )));
    };

    let number = number_of(&record, kind);
    let current = record
        .get(kind.state_relation())
        .filter(|state| state.is_object());
    let is_past = |other: &Value| current.is_some_and(|state| order_of(state) >= order_of(other));
    let is_over = current.is_some_and(|state| is(state, "isResolvedState"));
    if is_over || resolved.is_some_and(is_past) || is_past(target) {
        let current = match current
            .map(|state| text_of(state, "name"))
            .unwrap_or_default()
        {
            "" => format!("past {}", text_of(target, "name")),
            name => name.to_string(),
        };
        let summary = format!(
            "{} is already {}, so it was left as it is.",
            capitalize_first(&number),
            quoted(&current)
        );
        return Ok(Done::unchanged(summary, Some(record)));
    }

    let mut row = Map::from_iter([
        ("projectId".to_string(), ctx.project_id.into()),
        (kind.record_id_column().to_string(), id_of(&record)),
        (kind.timeline_state_column().to_string(), id_of(target)),
    ]);
    if !why.is_empty() {
        row.insert("rootCause".to_string(), why.into());
    }
    ctx.model_store
        .create_one(kind.timeline_table(), ctx.principal, row)
        .await?;
    let summary = format!("Moved {number} to {}.", quoted(text_of(target, "name")));
    let record = read_again(kind, record, ctx).await;
    Ok(Done::updated(summary, Some(record)))
}

#[cfg(test)]
mod tests;
