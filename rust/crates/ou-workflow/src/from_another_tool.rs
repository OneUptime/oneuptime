//! `Incident From Another Tool` (`incident-from-another-tool`) and
//! `Alert From Another Tool` (`alert-from-another-tool`) workflow steps
//! (`#14458` Finding 1, porting Node's `FromAnotherTool/RecordFromAnotherTool.ts`).
//!
//! Reads and writes exclusively through [`crate::components::BaseModelStore`] under the
//! run's [`crate::principal::RunPrincipal`] so every RBAC rule, private-record check,
//! feed entry, on-call policy trigger, and webhook runs identically to a user action.

use ou_config::js_json::JsValue;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::base_model::{link_affected_resources_setting, model_of, why_it_failed};
use crate::components::{ComponentRunContext, ComponentRunOutcome};
use crate::json_tolerant::parse_tolerant_json;
use crate::principal::RunPrincipal;
use crate::step_log::StepLog;
use crate::types::WorkflowError;

/// Default custom field key used to store the external tool's problem ID.
pub(crate) const DEFAULT_OUTSIDE_ID_FIELD: &str = "externalId";
/// Maximum outside ID length accepted.
pub(crate) const MAX_OUTSIDE_ID_LENGTH: usize = 500;
/// Maximum `what-happened` length inspected.
pub(crate) const MAX_WHAT_HAPPENED_LENGTH: usize = 200;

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

    const fn state_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentState",
            Self::Alert => "AlertState",
        }
    }

    const fn current_state_id_column(self) -> &'static str {
        match self {
            Self::Incident => "currentIncidentStateId",
            Self::Alert => "currentAlertStateId",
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

    const fn number_with_prefix_column(self) -> &'static str {
        match self {
            Self::Incident => "incidentNumberWithPrefix",
            Self::Alert => "alertNumberWithPrefix",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    Open,
    Acknowledge,
    Resolve,
    Note,
    MoveToState(String),
    None,
}

fn read_text(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn is_on(val: Option<&Value>) -> bool {
    matches!(val, Some(Value::Bool(true)))
        || matches!(val, Some(Value::String(s)) if s.trim().eq_ignore_ascii_case("true"))
}

fn quoted(value: &str) -> String {
    let single_line: String = value
        .chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect();
    if single_line.chars().count() > 100 {
        format!("{}…", single_line.chars().take(99).collect::<String>())
    } else {
        single_line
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
    if given.is_empty() {
        return Action::None;
    }
    let clipped: String = given.chars().take(MAX_WHAT_HAPPENED_LENGTH).collect();
    if let Some(rest) = clipped
        .get(..6)
        .filter(|prefix| prefix.eq_ignore_ascii_case("state:"))
        .map(|_| clipped[6..].trim())
    {
        return if rest.is_empty() {
            Action::None
        } else {
            Action::MoveToState(rest.to_string())
        };
    }
    let word = normalize_phrase(&clipped);
    if matches!(
        word.as_str(),
        "open"
            | "opened"
            | "create"
            | "created"
            | "declare"
            | "declared"
            | "new"
            | "problem"
            | "trigger"
            | "triggered"
            | "firing"
            | "alerting"
            | "alert"
            | "down"
    ) {
        return Action::Open;
    }
    if matches!(
        word.as_str(),
        "acknowledge" | "acknowledged" | "ack" | "acked"
    ) {
        return Action::Acknowledge;
    }
    if matches!(
        word.as_str(),
        "resolve"
            | "resolved"
            | "recovery"
            | "recovered"
            | "ok"
            | "close"
            | "closed"
            | "clear"
            | "cleared"
            | "up"
    ) {
        return Action::Resolve;
    }
    if matches!(
        word.as_str(),
        "note" | "update" | "updated" | "comment" | "commented" | "comment added"
    ) {
        return Action::Note;
    }
    Action::MoveToState(clipped)
}

fn read_outside_id_field(val: Option<&Value>) -> Option<String> {
    let given = read_text(val);
    if given.is_empty() {
        return Some(DEFAULT_OUTSIDE_ID_FIELD.to_string());
    }
    let bytes = given.as_bytes();
    let valid = !bytes.is_empty()
        && bytes.len() <= 100
        && bytes[0].is_ascii_alphabetic()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_');
    valid.then_some(given)
}

fn read_custom_fields_arg(val: Option<&Value>) -> Result<Map<String, Value>, String> {
    match val {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(obj)) => Ok(obj.clone()),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(Map::new());
            }
            match parse_tolerant_json(trimmed)? {
                Value::Object(obj) => Ok(obj),
                _ => Err("Custom Fields must be a JSON object.".to_string()),
            }
        }
        _ => Err("Custom Fields must be a JSON object.".to_string()),
    }
}

fn pick_severity_index(given: &str, severities: &[(String, String)]) -> (usize, bool) {
    if severities.is_empty() {
        return (0, false);
    }
    let trimmed = given.trim();
    if trimmed.is_empty() {
        return (0, false);
    }
    // 1. Exact ID match
    if let Some(idx) = severities
        .iter()
        .position(|(id, _)| id.eq_ignore_ascii_case(trimmed))
    {
        return (idx, true);
    }
    // 2. Case-insensitive name match
    if let Some(idx) = severities
        .iter()
        .position(|(_, name)| name.trim().eq_ignore_ascii_case(trimmed))
    {
        return (idx, true);
    }
    // 3. Relative position phrase ("most severe", "middle", "least severe")
    let phrase = normalize_phrase(trimmed);
    match phrase.as_str() {
        "most severe" | "highest" | "critical" | "sev1" | "p1" => return (0, true),
        "middle" | "medium" | "moderate" => return (severities.len() / 2, true),
        "least severe" | "lowest" | "low" | "info" | "informational" => {
            return (severities.len().saturating_sub(1), true);
        }
        _ => {}
    }
    (0, false)
}

fn number_of(record: &Value, kind: FromAnotherToolKind) -> String {
    record
        .get(kind.number_with_prefix_column())
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("the {}", kind.noun()))
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

fn finish(
    port: &str,
    summary: String,
    record: Option<Value>,
    logs: &mut StepLog,
) -> ComponentRunOutcome {
    logs.push(summary.clone());
    let returned = json!({
        "record": record.unwrap_or(Value::Null),
        "summary": summary,
    });
    ComponentRunOutcome {
        execute_port_reason: Some(summary),
        ..ComponentRunOutcome::ok(port, returned)
    }
}

fn fail(reason: String, logs: &mut StepLog) -> ComponentRunOutcome {
    finish("error", reason, None, logs)
}

/// The step's Error output for what the store refused or failed at, told as any database step
/// tells it.
fn store_failed(
    kind: FromAnotherToolKind,
    error: &WorkflowError,
    principal: &RunPrincipal,
    logs: &mut StepLog,
) -> ComponentRunOutcome {
    let title = format!("{} From Another Tool", kind.noun_cap());
    fail(why_it_failed(&title, principal, error), logs)
}

/// Executes `incident-from-another-tool` or `alert-from-another-tool`: its record is handed on
/// as every database step hands one on (`BaseModel.toJSON`).
pub(crate) async fn run_from_another_tool(
    kind: FromAnotherToolKind,
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let mut outcome = act(kind, args, ctx).await?;
    if let JsValue::Object(values) = &mut outcome.return_values {
        if let Some(found) = values.take("record").filter(|found| !found.is_null()) {
            let record = model_of(kind.table_name(), found.into());
            values.insert("record".to_string(), record.into());
        }
    }
    Ok(outcome)
}

async fn act(
    kind: FromAnotherToolKind,
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let action = read_what_happened(args.get("what-happened"));
    if action == Action::None {
        return Ok(finish(
            "unchanged",
            "What Happened is empty, so nothing changed.".to_string(),
            None,
            ctx.logs,
        ));
    }

    let Some(field) = read_outside_id_field(args.get("outside-id-field")) else {
        return Ok(fail(
            "Outside ID Field must be a custom field's key: letters, digits and underscores, starting with a letter."
                .to_string(),
            ctx.logs,
        ));
    };

    let record_id = read_text(args.get("record-id"));
    let outside_id = read_text(args.get("outside-id"));

    if !record_id.is_empty() && Uuid::parse_str(&record_id).is_err() {
        return Ok(fail(
            format!(
                "{} ID must be the ID of an {}, and \"{}\" is not one.",
                kind.noun_cap(),
                kind.noun(),
                quoted(&record_id)
            ),
            ctx.logs,
        ));
    }
    if record_id.is_empty() && outside_id.is_empty() {
        return Ok(fail(
            format!(
                "Outside ID is empty, so the step cannot tell which {} the event is about.",
                kind.noun()
            ),
            ctx.logs,
        ));
    }
    if outside_id.chars().count() > MAX_OUTSIDE_ID_LENGTH {
        return Ok(fail(
            format!(
                "Outside ID is longer than {MAX_OUTSIDE_ID_LENGTH} characters, so it is not an ID."
            ),
            ctx.logs,
        ));
    }

    let named = if !record_id.is_empty() {
        format!("ID {record_id}")
    } else {
        format!("{field} {}", quoted(&outside_id))
    };

    // Look up existing record by record-id or customFields[field] == outsideId
    let lookup_query = if !record_id.is_empty() {
        Map::from_iter([
            ("_id".to_string(), Value::String(record_id.clone())),
            (
                "projectId".to_string(),
                Value::String(ctx.project_id.to_string()),
            ),
        ])
    } else {
        let mut cf = Map::new();
        cf.insert(field.clone(), Value::String(outside_id.clone()));
        Map::from_iter([
            ("customFields".to_string(), Value::Object(cf)),
            (
                "projectId".to_string(),
                Value::String(ctx.project_id.to_string()),
            ),
        ])
    };

    let existing = match ctx
        .model_store
        .find_many(kind.table_name(), ctx.principal, &lookup_query, None, 1)
        .await
    {
        Ok(rows) => rows.into_iter().next(),
        Err(err) => {
            if action != Action::Open || !record_id.is_empty() {
                return Ok(store_failed(kind, &err, ctx.principal, ctx.logs));
            }
            ctx.logs.push(format!(
                "Could not check whether an {} has {named} already, so a new one is {}: {err}",
                kind.noun(),
                kind.opened_verb().to_lowercase()
            ));
            None
        }
    };

    match action {
        Action::Open => {
            if let Some(rec) = existing {
                let num = capitalize_first(&number_of(&rec, kind));
                return Ok(finish(
                    "unchanged",
                    format!(
                        "{num} already has {named}, so no other {} was {}.",
                        kind.noun(),
                        kind.opened_verb().to_lowercase()
                    ),
                    Some(rec),
                    ctx.logs,
                ));
            }
            open_record(kind, args, &field, &outside_id, &named, ctx).await
        }
        Action::Note => {
            let Some(rec) = existing else {
                return Ok(finish(
                    "unchanged",
                    format!("No {} has {named}, so the note was not added.", kind.noun()),
                    None,
                    ctx.logs,
                ));
            };
            let note = read_text(args.get("note"));
            if note.is_empty() {
                return Ok(finish(
                    "unchanged",
                    format!(
                        "Note is empty, so nothing was added to {}.",
                        number_of(&rec, kind)
                    ),
                    Some(rec),
                    ctx.logs,
                ));
            }
            if let Err(err) = add_internal_note(kind, &rec, &note, ctx).await {
                return Ok(store_failed(kind, &err, ctx.principal, ctx.logs));
            }
            Ok(finish(
                "updated",
                format!("Added the note to {}.", number_of(&rec, kind)),
                Some(rec),
                ctx.logs,
            ))
        }
        Action::Acknowledge | Action::Resolve | Action::MoveToState(_) => {
            let Some(rec) = existing else {
                let doing = match action {
                    Action::Acknowledge => "there was nothing to acknowledge",
                    Action::Resolve => "there was nothing to resolve",
                    _ => "there was nothing to move",
                };
                return Ok(finish(
                    "unchanged",
                    format!("No {} has {named}, so {doing}.", kind.noun()),
                    None,
                    ctx.logs,
                ));
            };

            let note = read_text(args.get("note"));
            let resolves_by_note =
                action == Action::Resolve && is_on(args.get("note-instead-of-resolving"));
            if resolves_by_note {
                if note.is_empty() {
                    let num = capitalize_first(&number_of(&rec, kind));
                    return Ok(finish(
                        "unchanged",
                        format!("{num} was left for people to resolve, and Note is empty, so nothing was added."),
                        Some(rec),
                        ctx.logs,
                    ));
                }
                if let Err(err) = add_internal_note(kind, &rec, &note, ctx).await {
                    return Ok(store_failed(kind, &err, ctx.principal, ctx.logs));
                }
                return Ok(finish(
                    "updated",
                    format!(
                        "Added the note to {}, and left it for people to resolve.",
                        number_of(&rec, kind)
                    ),
                    Some(rec),
                    ctx.logs,
                ));
            }

            let reason = read_text(args.get("reason"));
            let adds_note = !reason.is_empty() && !note.is_empty();
            if adds_note {
                if let Err(err) = add_internal_note(kind, &rec, &note, ctx).await {
                    return Ok(store_failed(kind, &err, ctx.principal, ctx.logs));
                }
            }
            let effective_reason = if reason.is_empty() { note } else { reason };
            let moved = move_record_state(kind, &rec, &action, &effective_reason, ctx).await;
            match moved {
                Ok((port, summary, updated_rec)) => {
                    if adds_note {
                        Ok(finish(
                            "updated",
                            format!("Added the note to {}. {summary}", number_of(&rec, kind)),
                            Some(updated_rec),
                            ctx.logs,
                        ))
                    } else {
                        Ok(finish(port, summary, Some(updated_rec), ctx.logs))
                    }
                }
                Err(err) => Ok(store_failed(kind, &err, ctx.principal, ctx.logs)),
            }
        }
        Action::None => Ok(finish(
            "unchanged",
            "What Happened is empty, so nothing changed.".to_string(),
            None,
            ctx.logs,
        )),
    }
}

async fn open_record(
    kind: FromAnotherToolKind,
    args: &Map<String, Value>,
    field: &str,
    outside_id: &str,
    named: &str,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let title = read_text(args.get("title"));
    if title.is_empty() {
        return Ok(fail(
            format!(
                "Title is empty, so no {} was {}.",
                kind.noun(),
                kind.opened_verb().to_lowercase()
            ),
            ctx.logs,
        ));
    }

    let proj_query = Map::from_iter([(
        "projectId".to_string(),
        Value::String(ctx.project_id.to_string()),
    )]);
    let mut severity_rows = ctx
        .model_store
        .find_many(kind.severity_table(), ctx.principal, &proj_query, None, 100)
        .await
        .unwrap_or_default();
    severity_rows.sort_by_key(|row| {
        row.get("order")
            .and_then(|v| v.as_i64().or_else(|| v.as_u64().map(|n| n as i64)))
            .unwrap_or(i64::MAX)
    });
    let severities: Vec<(String, String)> = severity_rows
        .iter()
        .filter_map(|row| {
            let id = row.get("_id").and_then(Value::as_str)?.to_string();
            let name = row
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            Some((id, name))
        })
        .collect();

    let severity_arg = read_text(args.get("severity"));
    let (picked_severity_id, picked_severity_name) = if !severities.is_empty() {
        let (idx, matched) = pick_severity_index(&severity_arg, &severities);
        let (id, name) = &severities[idx];
        if !matched {
            if severity_arg.is_empty() {
                ctx.logs.push(format!(
                    "Severity is empty, so it is {name}, the most severe."
                ));
            } else {
                ctx.logs.push(format!(
                    "Severity \"{}\" names none of this project's {} severities, so it is {name}, the most severe.",
                    quoted(&severity_arg),
                    kind.noun()
                ));
            }
        }
        (Some(id.clone()), name.clone())
    } else if Uuid::parse_str(&severity_arg).is_ok() {
        (Some(severity_arg.clone()), "its severity".to_string())
    } else {
        (None, "its severity".to_string())
    };

    let mut custom_fields = match read_custom_fields_arg(args.get("custom-fields")) {
        Ok(cf) => cf,
        Err(msg) => return Ok(fail(msg, ctx.logs)),
    };
    if !outside_id.is_empty() {
        custom_fields.insert(field.to_string(), Value::String(outside_id.to_string()));
    }

    let mut data = Map::new();
    data.insert(
        "projectId".to_string(),
        Value::String(ctx.project_id.to_string()),
    );
    data.insert("title".to_string(), Value::String(title));
    let description = read_text(args.get("description"));
    if !description.is_empty() {
        data.insert("description".to_string(), Value::String(description));
    }
    if let Some(sev_id) = picked_severity_id {
        data.insert(kind.severity_id_column().to_string(), Value::String(sev_id));
    }
    if !custom_fields.is_empty() {
        data.insert("customFields".to_string(), Value::Object(custom_fields));
    }

    // Labels: accept UUIDs or label names (resolving/creating names in the project).
    if let Some(labels_val) = args.get("labels") {
        let label_entries: Vec<String> = match labels_val {
            Value::Array(arr) => arr
                .iter()
                .filter_map(|v| {
                    v.as_str()
                        .or_else(|| v.get("_id").and_then(Value::as_str))
                        .map(|s| s.trim().to_string())
                })
                .filter(|s| !s.is_empty())
                .collect(),
            Value::String(s) => s
                .split([',', '\n'])
                .map(|part| part.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            _ => Vec::new(),
        };
        let mut label_ids: Vec<Value> = Vec::new();
        for entry in label_entries {
            if Uuid::parse_str(&entry).is_ok() {
                label_ids.push(json!({ "_id": entry }));
            } else if let Ok(Some(created_id)) = ctx
                .model_store
                .find_or_create_project_label(ctx.project_id, &entry)
                .await
            {
                label_ids.push(json!({ "_id": created_id }));
            }
        }
        if !label_ids.is_empty() {
            data.insert("labels".to_string(), Value::Array(label_ids));
        }
    }

    if kind == FromAnotherToolKind::Incident {
        let show_on_status_pages = is_on(args.get("show-on-status-pages"));
        data.insert(
            "isVisibleOnStatusPage".to_string(),
            Value::Bool(show_on_status_pages),
        );
        data.insert(
            "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated".to_string(),
            Value::Bool(show_on_status_pages),
        );
    }

    link_affected_resources_setting(
        kind.table_name(),
        &mut data,
        args.get("affectedResources"),
        ctx.model_store.as_ref(),
        ctx.principal,
        ctx.logs,
    )
    .await;

    let created = match ctx
        .model_store
        .create_one(kind.table_name(), ctx.principal, data)
        .await
    {
        Ok(rec) => rec,
        Err(err) => return Ok(store_failed(kind, &err, ctx.principal, ctx.logs)),
    };

    let summary = format!(
        "{} {} at \"{}\"{}.",
        kind.opened_verb(),
        number_of(&created, kind),
        quoted(&picked_severity_name),
        if outside_id.is_empty() {
            String::new()
        } else {
            format!(" for {named}")
        }
    );
    Ok(finish("opened", summary, Some(created), ctx.logs))
}

async fn add_internal_note(
    kind: FromAnotherToolKind,
    record: &Value,
    note: &str,
    ctx: &ComponentRunContext<'_>,
) -> Result<(), WorkflowError> {
    let record_id = record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or_else(|| WorkflowError::BadData("Record is missing _id.".to_string()))?;
    let mut note_row = Map::new();
    note_row.insert(
        "projectId".to_string(),
        Value::String(ctx.project_id.to_string()),
    );
    note_row.insert(
        kind.record_id_column().to_string(),
        Value::String(record_id.to_string()),
    );
    note_row.insert("note".to_string(), Value::String(note.to_string()));
    ctx.model_store
        .create_one(kind.note_table(), ctx.principal, note_row)
        .await?;
    Ok(())
}

async fn move_record_state(
    kind: FromAnotherToolKind,
    record: &Value,
    action: &Action,
    reason: &str,
    ctx: &ComponentRunContext<'_>,
) -> Result<(&'static str, String, Value), WorkflowError> {
    let record_id = record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or_else(|| WorkflowError::BadData("Record is missing _id.".to_string()))?;
    let proj_query = Map::from_iter([(
        "projectId".to_string(),
        Value::String(ctx.project_id.to_string()),
    )]);
    let mut states = ctx
        .model_store
        .find_many(kind.state_table(), ctx.principal, &proj_query, None, 100)
        .await?;
    states.sort_by_key(|s| {
        s.get("order")
            .and_then(|v| v.as_i64().or_else(|| v.as_u64().map(|n| n as i64)))
            .unwrap_or(i64::MAX)
    });

    let target = match action {
        Action::Acknowledge => states
            .iter()
            .find(|s| s.get("isAcknowledgedState") == Some(&Value::Bool(true))),
        Action::Resolve => states
            .iter()
            .find(|s| s.get("isResolvedState") == Some(&Value::Bool(true))),
        Action::MoveToState(name) => states.iter().find(|s| {
            s.get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| n.trim().eq_ignore_ascii_case(name))
        }),
        _ => None,
    };

    let Some(target_state) = target else {
        let wanted_label = match action {
            Action::Acknowledge => "acknowledged".to_string(),
            Action::Resolve => "resolved".to_string(),
            Action::MoveToState(name) => format!("\"{}\"", quoted(name)),
            _ => "target".to_string(),
        };
        return Ok((
            "unchanged",
            format!(
                "This project has no {} state matching {wanted_label}, so {} was left as it is.",
                kind.noun(),
                number_of(record, kind)
            ),
            record.clone(),
        ));
    };

    let target_id = target_state
        .get("_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let target_name = target_state
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("the target state");
    let target_order = target_state
        .get("order")
        .and_then(|v| v.as_i64().or_else(|| v.as_u64().map(|n| n as i64)))
        .unwrap_or(0);

    // Determine current state order and whether record is already resolved (never move backward).
    let current_state_id = record
        .get(kind.current_state_id_column())
        .and_then(Value::as_str);
    let resolved_order = states
        .iter()
        .find(|s| s.get("isResolvedState") == Some(&Value::Bool(true)))
        .and_then(|s| s.get("order"))
        .and_then(|v| v.as_i64().or_else(|| v.as_u64().map(|n| n as i64)));

    if let Some(curr_id) = current_state_id {
        if let Some(curr) = states
            .iter()
            .find(|s| s.get("_id").and_then(Value::as_str) == Some(curr_id))
        {
            let curr_order = curr
                .get("order")
                .and_then(|v| v.as_i64().or_else(|| v.as_u64().map(|n| n as i64)))
                .unwrap_or(0);
            let curr_name = curr
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("its current state");
            let already_resolved = resolved_order.is_some_and(|ro| curr_order >= ro);
            if curr_id.eq_ignore_ascii_case(target_id)
                || curr_order >= target_order
                || already_resolved
            {
                let num = capitalize_first(&number_of(record, kind));
                return Ok((
                    "unchanged",
                    format!("{num} is already {curr_name}, so it was left as it is."),
                    record.clone(),
                ));
            }
        }
    }

    let mut tl = Map::new();
    tl.insert(
        "projectId".to_string(),
        Value::String(ctx.project_id.to_string()),
    );
    tl.insert(
        kind.record_id_column().to_string(),
        Value::String(record_id.to_string()),
    );
    tl.insert(
        kind.timeline_state_column().to_string(),
        Value::String(target_id.to_string()),
    );
    if !reason.is_empty() {
        tl.insert("rootCause".to_string(), Value::String(reason.to_string()));
    }
    ctx.model_store
        .create_one(kind.timeline_table(), ctx.principal, tl)
        .await?;

    // Keep current state column aligned for in-memory stores without timeline hooks.
    let mut updated_rec = record.clone();
    if let Some(obj) = updated_rec.as_object_mut() {
        obj.insert(
            kind.current_state_id_column().to_string(),
            Value::String(target_id.to_string()),
        );
    }

    let _ = ctx
        .model_store
        .update_many(
            kind.table_name(),
            ctx.principal,
            &Map::from_iter([("_id".to_string(), Value::String(record_id.to_string()))]),
            &Map::from_iter([(
                kind.current_state_id_column().to_string(),
                Value::String(target_id.to_string()),
            )]),
            0,
            1,
        )
        .await;

    Ok((
        "updated",
        format!("Moved {} to {target_name}.", number_of(record, kind)),
        updated_rec,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_step_context::StepHarness;

    #[tokio::test]
    async fn opens_deduplicates_notes_and_resolves_incident_from_another_tool(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut harness = StepHarness::new();
        harness.models.seed_record(
            "IncidentSeverity",
            "proj-1",
            "sev-1",
            json!({ "name": "Critical", "order": 1 })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            false,
        );
        harness.models.seed_record(
            "IncidentState",
            "proj-1",
            "st-created",
            json!({ "name": "Created", "order": 1, "isCreatedState": true })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            false,
        );
        harness.models.seed_record(
            "IncidentState",
            "proj-1",
            "st-resolved",
            json!({ "name": "Resolved", "order": 3, "isResolvedState": true })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            false,
        );

        // 1. Open creates a new incident with customFields.huntressReportId = "1234"
        let open_args = json!({
            "what-happened": "created",
            "outside-id": "1234",
            "outside-id-field": "huntressReportId",
            "title": "CRITICAL - Malware on LAPTOP",
            "description": "See Huntress report",
            "severity": "most severe",
            "show-on-status-pages": false
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let opened = run_from_another_tool(
            FromAnotherToolKind::Incident,
            &open_args,
            &mut harness.context(),
        )
        .await?;
        assert_eq!(opened.execute_port, "opened");
        assert_eq!(
            opened.return_values["record"]["customFields"]["huntressReportId"],
            "1234"
        );
        assert_eq!(
            opened.return_values["record"]["incidentSeverityId"],
            json!({ "_type": "ObjectID", "value": "sev-1" })
        );
        assert_eq!(
            opened.return_values["record"]["isVisibleOnStatusPage"],
            json!(false)
        );

        // 2. Same outside-id opened again -> unchanged, no duplicate incident
        let dup = run_from_another_tool(
            FromAnotherToolKind::Incident,
            &open_args,
            &mut harness.context(),
        )
        .await?;
        assert_eq!(dup.execute_port, "unchanged");

        // 3. comment-added -> adds IncidentInternalNote and takes updated port
        let note_args = json!({
            "what-happened": "comment-added",
            "outside-id": "1234",
            "outside-id-field": "huntressReportId",
            "note": "Host isolated by SOC"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let noted = run_from_another_tool(
            FromAnotherToolKind::Incident,
            &note_args,
            &mut harness.context(),
        )
        .await?;
        assert_eq!(noted.execute_port, "updated");

        // 4. closed -> resolves incident via IncidentStateTimeline
        let close_args = json!({
            "what-happened": "closed",
            "outside-id": "1234",
            "outside-id-field": "huntressReportId",
            "reason": "Closed in Huntress"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let closed = run_from_another_tool(
            FromAnotherToolKind::Incident,
            &close_args,
            &mut harness.context(),
        )
        .await?;
        assert_eq!(closed.execute_port, "updated");
        assert_eq!(
            closed.return_values["record"]["currentIncidentStateId"],
            json!({ "_type": "ObjectID", "value": "st-resolved" })
        );

        // 5. Closing again -> unchanged (already resolved)
        let closed_again = run_from_another_tool(
            FromAnotherToolKind::Incident,
            &close_args,
            &mut harness.context(),
        )
        .await?;
        assert_eq!(closed_again.execute_port, "unchanged");
        Ok(())
    }
}
