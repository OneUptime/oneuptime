//! Target record facts, state-timeline changes, answer formatting, status-page deep links,
//! and state-change follower notifications for public form follow-ups
//! (`Common/Server/Utils/Form/FormFollowUpRecords.ts` & `FormFollowUp.ts`).

use super::{
    build_form_follow_up_url, form_available_on_plan, form_follow_up_email, status_page_url,
};
use crate::pg_forms_security::canonical_follow_up_type;
use crate::pg_store::{failed, id_of};
use crate::state::{FormRecord, PlatformDomainState};
use crate::PlatformError;
use chrono::{DateTime, Utc};
use ou_crypto::read_stored_value;
use ou_db_pg::server_products::ProductKey;
use ou_notifications::email_color;
use ou_notifications::owed_emails::OwedEmail;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Exact refusal returned when a visitor tries to reply after the target record was deleted
/// (`FORM_FOLLOW_UP_RECORD_GONE_MESSAGE`).
pub const FORM_FOLLOW_UP_RECORD_GONE_MESSAGE: &str =
    "This request was closed, so it cannot take new messages.";

/// Maximum number of state moves shown in a public follow-up conversation
/// (`FORM_FOLLOW_UP_STATE_CHANGE_LIMIT`).
pub(super) const FORM_FOLLOW_UP_STATE_CHANGE_LIMIT: i64 = 100;

/// Maximum number of followers fetched per submission (`FORM_FOLLOW_UP_MAX_PEOPLE + 1`).
const FOLLOWER_FETCH_LIMIT: i64 = 21;

/// State of the record a form submission created (`PublicFormRequestState`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PublicFormRequestState {
    pub(super) name: String,
    pub(super) list: &'static str,
    pub(super) color: Option<String>,
    pub(super) is_closed: bool,
}

impl PublicFormRequestState {
    pub(super) fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("name".to_string(), Value::String(self.name.clone()));
        obj.insert("list".to_string(), Value::String(self.list.to_string()));
        if let Some(ref color) = self.color {
            obj.insert("color".to_string(), Value::String(color.clone()));
        }
        obj.insert("isClosed".to_string(), Value::Bool(self.is_closed));
        Value::Object(obj)
    }
}

/// Record facts shown to followers (`FormFollowUpRecordFacts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FormFollowUpRecordFacts {
    pub(super) state: Option<PublicFormRequestState>,
    pub(super) reference: Option<String>,
}

/// One state transition in the record's timeline (`PublicFormRequestStateChange`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PublicFormRequestStateChange {
    pub(super) id: String,
    pub(super) changed_at: String,
    pub(super) name: String,
    pub(super) list: &'static str,
    pub(super) color: Option<String>,
}

impl PublicFormRequestStateChange {
    pub(super) fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("id".to_string(), Value::String(self.id.clone()));
        obj.insert(
            "changedAt".to_string(),
            Value::String(self.changed_at.clone()),
        );
        obj.insert("name".to_string(), Value::String(self.name.clone()));
        obj.insert("list".to_string(), Value::String(self.list.to_string()));
        if let Some(ref color) = self.color {
            obj.insert("color".to_string(), Value::String(color.clone()));
        }
        Value::Object(obj)
    }
}

/// Input to [`notify_form_followers_of_state_change`], invoked when an Incident, Alert, or
/// ScheduledMaintenance moves into a new state (`FormFollowUp.tellOfStateChange`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFollowUpStateChangeInput {
    /// Owning project UUID.
    pub project_id: String,
    /// Record kind: `"Incident"`, `"Alert"`, or `"ScheduledMaintenance"`.
    pub record_type: String,
    /// Target record UUID (`incidentId`, `alertId`, or `scheduledMaintenanceId`).
    pub record_id: String,
    /// New state UUID (`incidentStateId`, `alertStateId`, or `scheduledMaintenanceStateId`).
    pub state_id: String,
}

fn sanitize_hex_color(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.len() == 7
        && trimmed.starts_with('#')
        && trimmed[1..].bytes().all(|b| b.is_ascii_hexdigit())
    {
        Some(trimmed.to_ascii_lowercase())
    } else {
        None
    }
}

fn format_record_reference(with_prefix: Option<String>, number: Option<i64>) -> Option<String> {
    if let Some(prefixed) = with_prefix
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        return Some(prefixed);
    }
    number.map(|n| format!("#{n}"))
}

/// Where the records of a kind, the states they go through and their changes of state are kept.
#[derive(Debug, Clone, Copy)]
struct RecordKind {
    /// The records' table.
    records: &'static str,
    /// Its column with the state a record is in.
    current_state: &'static str,
    /// Its column with a record's number; the one with `WithPrefix` behind it holds the number as
    /// the project writes it.
    number: &'static str,
    /// The states' table.
    states: &'static str,
    /// Its columns that say of a state that it ends a record.
    ends: &'static [&'static str],
    /// The changes' table.
    changes: &'static str,
    /// Its column with the record.
    of_record: &'static str,
    /// Its column with the new state.
    to_state: &'static str,
}

impl RecordKind {
    /// The kind a form's request makes, or `None` for a name that is none.
    fn of(record_type: &str) -> Option<Self> {
        match canonical_follow_up_type(record_type).as_str() {
            "Incident" => Some(Self {
                records: "Incident",
                current_state: "currentIncidentStateId",
                number: "incidentNumber",
                states: "IncidentState",
                ends: &["isResolvedState"],
                changes: "IncidentStateTimeline",
                of_record: "incidentId",
                to_state: "incidentStateId",
            }),
            "Alert" => Some(Self {
                records: "Alert",
                current_state: "currentAlertStateId",
                number: "alertNumber",
                states: "AlertState",
                ends: &["isResolvedState"],
                changes: "AlertStateTimeline",
                of_record: "alertId",
                to_state: "alertStateId",
            }),
            "ScheduledMaintenance" => Some(Self {
                records: "ScheduledMaintenance",
                current_state: "currentScheduledMaintenanceStateId",
                number: "scheduledMaintenanceNumber",
                states: "ScheduledMaintenanceState",
                ends: &["isEndedState", "isResolvedState"],
                changes: "ScheduledMaintenanceStateTimeline",
                of_record: "scheduledMaintenanceId",
                to_state: "scheduledMaintenanceStateId",
            }),
            _ => None,
        }
    }

    /// What is read of the state `s`. A record is over in a state that ends it and in those after
    /// it: a project may have its own there, such as "Reviewing".
    fn state_columns(&self) -> String {
        let ends = |state: &str| {
            let columns = self.ends.iter();
            let ends: Vec<String> = columns
                .map(|column| format!(r#"{state}."{column}" IS TRUE"#))
                .collect();
            ends.join(" OR ")
        };
        format!(
            r#"s."name", s."color",
               ({ends_it}) OR COALESCE(s."order" >= (
                   SELECT MIN(e."order") FROM "{states}" e
                   WHERE e."projectId" = s."projectId" AND ({ends_one}) AND e."deletedAt" IS NULL
               ), FALSE) AS "isClosed""#,
            ends_it = ends("s"),
            ends_one = ends("e"),
            states = self.states,
        )
    }

    /// The state `row` holds in the `state_columns`; `None` for a state that is gone.
    fn state_of(&self, row: &PgRow) -> Result<Option<PublicFormRequestState>, PlatformError> {
        let Some(name) = name_in(row)? else {
            return Ok(None);
        };
        let color: Option<String> = row.try_get("color").map_err(failed)?;
        Ok(Some(PublicFormRequestState {
            name,
            list: self.states,
            color: sanitize_hex_color(color.as_deref()),
            is_closed: row.try_get("isClosed").map_err(failed)?,
        }))
    }
}

/// The state's name in `row`, unless it is empty.
fn name_in(row: &PgRow) -> Result<Option<String>, PlatformError> {
    let name: Option<String> = row.try_get("name").map_err(failed)?;
    Ok(name
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty()))
}

/// Reads the target record's current state and display reference (`FormFollowUp.readFacts`).
/// Returns `None` when the target record does not exist or has been deleted.
pub(super) async fn read_record_facts(
    pool: Option<&PgPool>,
    record_type: &str,
    record_id: &str,
) -> Result<Option<FormFollowUpRecordFacts>, PlatformError> {
    let kind = RecordKind::of(record_type);
    let (Some(pool), Some(kind), Some(record)) = (pool, kind, id_of(record_id)) else {
        return Ok(None);
    };
    let RecordKind {
        records,
        current_state,
        number,
        states,
        ..
    } = kind;
    let sql = format!(
        r#"SELECT r."{number}"::int8 AS "number", r."{number}WithPrefix" AS "reference", {state}
           FROM "{records}" r
           LEFT JOIN "{states}" s ON s."_id" = r."{current_state}" AND s."deletedAt" IS NULL
           WHERE r."_id" = $1 AND r."deletedAt" IS NULL"#,
        state = kind.state_columns(),
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(record)
        .fetch_optional(pool)
        .await
        .map_err(failed)?;
    let Some(row) = row else {
        return Ok(None);
    };
    let reference: Option<String> = row.try_get("reference").map_err(failed)?;
    let number: Option<i64> = row.try_get("number").map_err(failed)?;
    Ok(Some(FormFollowUpRecordFacts {
        state: kind.state_of(&row)?,
        reference: format_record_reference(reference, number),
    }))
}

/// Reads a single project state by ID for state-change notifications (`FormFollowUpRecordKind.readState`).
async fn read_record_state_by_id(
    pool: &PgPool,
    record_type: &str,
    project_id: Uuid,
    state_id: Uuid,
) -> Result<Option<PublicFormRequestState>, PlatformError> {
    let Some(kind) = RecordKind::of(record_type) else {
        return Ok(None);
    };
    let sql = format!(
        r#"SELECT {state} FROM "{states}" s
           WHERE s."_id" = $1 AND s."projectId" = $2 AND s."deletedAt" IS NULL"#,
        state = kind.state_columns(),
        states = kind.states,
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(state_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(failed)?;
    match row {
        Some(row) => kind.state_of(&row),
        None => Ok(None),
    }
}

/// Reads the record's state transitions after creation, oldest first (`readStateChanges`).
pub(super) async fn read_record_state_changes(
    pool: Option<&PgPool>,
    record_type: &str,
    record_id: &str,
) -> Result<Vec<PublicFormRequestStateChange>, PlatformError> {
    let kind = RecordKind::of(record_type);
    let (Some(pool), Some(kind), Some(record)) = (pool, kind, id_of(record_id)) else {
        return Ok(Vec::new());
    };
    let RecordKind {
        states,
        changes,
        of_record,
        to_state,
        ..
    } = kind;
    let sql = format!(
        r#"SELECT t."_id", t."startsAt", s."name", s."color"
           FROM "{changes}" t
           LEFT JOIN "{states}" s ON s."_id" = t."{to_state}" AND s."deletedAt" IS NULL
           WHERE t."{of_record}" = $1 AND t."deletedAt" IS NULL
           ORDER BY t."startsAt" DESC, t."_id" DESC
           LIMIT $2"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(record)
        .bind(FORM_FOLLOW_UP_STATE_CHANGE_LIMIT + 1)
        .fetch_all(pool)
        .await
        .map_err(failed)?;

    // Reverse newest-first rows to oldest-first and drop the oldest row (the creation state,
    // or the 101st row past the limit), matching Node's `toStateChanges`.
    let mut found = Vec::new();
    for row in rows.iter().rev().skip(1) {
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        let starts_at: Option<DateTime<Utc>> = row.try_get("startsAt").map_err(failed)?;
        let (Some(starts_at), Some(name)) = (starts_at, name_in(row)?) else {
            continue;
        };
        let color: Option<String> = row.try_get("color").map_err(failed)?;
        found.push(PublicFormRequestStateChange {
            id: id.to_string(),
            changed_at: starts_at.to_rfc3339(),
            name,
            list: states,
            color: sanitize_hex_color(color.as_deref()),
        });
    }
    Ok(found)
}

fn extract_file_names(value: &Value) -> Vec<String> {
    let mut names = Vec::new();
    match value {
        Value::Array(items) => {
            for item in items {
                if let Some(obj) = item.as_object() {
                    let has_file_shape = obj.contains_key("fileId") || obj.contains_key("fileType");
                    if has_file_shape {
                        if let Some(name) = obj
                            .get("name")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            names.push(name.to_string());
                        }
                    }
                }
            }
        }
        Value::Object(obj) if obj.contains_key("fileId") || obj.contains_key("fileType") => {
            if let Some(name) = obj
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                names.push(name.to_string());
            }
        }
        _ => {}
    }
    names
}

fn format_answer_value(value: Option<&Value>, display_value: Option<&str>) -> String {
    if let Some(val) = value {
        let file_names = extract_file_names(val);
        if !file_names.is_empty() {
            return file_names.join(", ");
        }
    }
    if let Some(display) = display_value {
        return display.to_string();
    }
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => {
            if *b {
                "Yes".to_string()
            } else {
                "No".to_string()
            }
        }
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| match v {
                Value::String(s) => Some(s.trim().to_string()),
                Value::Number(n) => Some(n.to_string()),
                Value::Bool(b) => Some(b.to_string()),
                _ => None,
            })
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        Some(Value::Object(_)) => String::new(),
    }
}

/// Formats stored `FormSubmission.answers` into Node's `Array<{ label, value }>` wire shape.
pub(super) fn format_follow_up_answers(raw: &Value) -> Vec<Value> {
    match raw {
        Value::Array(items) => items
            .iter()
            .filter_map(|item| {
                let obj = item.as_object()?;
                let label = obj
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?;
                let display_value = obj.get("displayValue").and_then(Value::as_str);
                let value = format_answer_value(obj.get("value"), display_value);
                Some(json!({ "label": label, "value": value }))
            })
            .collect(),
        Value::Object(map) => map
            .iter()
            .filter_map(|(k, v)| {
                let label = k.trim();
                if label.is_empty() {
                    return None;
                }
                let value = format_answer_value(Some(v), None);
                Some(json!({ "label": label, "value": value }))
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Computes the public request title matching Node's `FormFollowUp.getRequestTitle`:
/// `submission.title`, else the first answer's text (truncated to 200 chars), else `form.name`,
/// else `"Your request"`.
pub(super) fn get_request_title(
    form: &FormRecord,
    submission_title: Option<&str>,
    raw_answers: &Value,
) -> String {
    if let Some(title) = submission_title.map(str::trim).filter(|s| !s.is_empty()) {
        return title.to_string();
    }
    let formatted = format_follow_up_answers(raw_answers);
    if let Some(first_val) = formatted
        .first()
        .and_then(|a| a.get("value"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if first_val.chars().count() > 200 {
            let prefix: String = first_val.chars().take(199).collect();
            return format!("{prefix}…");
        }
        return first_val.to_string();
    }
    let form_name = form.title.trim();
    if !form_name.is_empty() {
        return form_name.to_string();
    }
    "Your request".to_string()
}

/// Formats `"{reference}: {title}"` (or whichever is non-empty, fallback `"Your request"`),
/// matching Node's `FormFollowUp.getTitleText`.
pub(super) fn format_title_with_reference(title: &str, reference: Option<&str>) -> String {
    let t = title.trim();
    let r = reference.map(str::trim).unwrap_or("");
    match (!t.is_empty(), !r.is_empty()) {
        (true, true) => format!("{r}: {t}"),
        (true, false) => t.to_string(),
        (false, true) => r.to_string(),
        (false, false) => "Your request".to_string(),
    }
}

/// Where the readers of a request open it: a status page.
struct StatusPageOfRequest {
    url: String,
    /// Whether each of them signs in there with their own address.
    uses_individual_sign_in: bool,
}

/// The status page a request was sent on, while it is live, not archived and still has `form`.
async fn status_page_of_request(
    state: &PlatformDomainState,
    form: &FormRecord,
    status_page_id: Option<&str>,
) -> Result<Option<StatusPageOfRequest>, PlatformError> {
    let Some(id) = status_page_id.map(str::trim).filter(|id| !id.is_empty()) else {
        return Ok(None);
    };
    let Some(page) = state.store.find_status_page(id).await? else {
        return Ok(None);
    };
    let has_form = page
        .embedded_form_ids
        .iter()
        .any(|attached| attached.eq_ignore_ascii_case(&form.id));
    if page.is_archived || !has_form {
        return Ok(None);
    }
    let domains = state.store.find_status_page_domains(&page.id).await?;
    let is_master_password_only = !page.is_public && page.master_password.is_some();
    Ok(Some(StatusPageOfRequest {
        url: status_page_url(&state.config, &page.id, &domains),
        uses_individual_sign_in: form.require_sign_in
            || (!page.is_public && !is_master_password_only),
    }))
}

/// One follower's link to a request, and whether they have to sign in to read it
/// (`FormFollowUp.getLinkWithContext`): on its status `page`, which is
/// `{statusPageUrl}/requests?formId={form.id}&{request|followUp}=...`, or on the form's own.
fn follow_up_link(
    state: &PlatformDomainState,
    form: &FormRecord,
    (submission_id, follower_id, access_token): (&str, &str, &str),
    page: Option<&StatusPageOfRequest>,
) -> (String, bool) {
    let url = build_form_follow_up_url(
        &state.config,
        form,
        submission_id,
        follower_id,
        access_token,
        page.map(|page| (page.url.as_str(), page.uses_individual_sign_in)),
    );
    let signs_in = page.map_or(form.require_sign_in, |page| page.uses_individual_sign_in);
    (url, signs_in)
}

/// The follow-up URL and `isSignInRequired` flag of an email that is sent once. When the status
/// page cannot be read, it links to the form's own page.
pub(super) async fn resolve_form_follow_up_link(
    state: &PlatformDomainState,
    form: &FormRecord,
    submission_id: &str,
    follower_id: &str,
    access_token: &str,
    status_page_id: Option<&str>,
) -> (String, bool) {
    let page = match status_page_of_request(state, form, status_page_id).await {
        Ok(page) => page,
        Err(error) => {
            tracing::warn!(submission_id, %error, "The status page of a form's request could not be read, so an email links to the form itself.");
            None
        }
    };
    let whose = (submission_id, follower_id, access_token);
    follow_up_link(state, form, whose, page.as_ref())
}

/// How long the news of a new state waits before each further try, when the database does not
/// answer.
const TRIED_AGAIN_AFTER: [Duration; 5] = [
    Duration::from_secs(2),
    Duration::from_secs(15),
    Duration::from_secs(60),
    Duration::from_secs(300),
    Duration::from_secs(900),
];

/// [`notify_form_followers_of_state_change`], which goes on in the background when what the emails
/// say cannot be read just now, or the emails cannot be queued. Nobody was told then.
pub async fn tell_form_followers_of_state_change(
    state: &Arc<PlatformDomainState>,
    input: FormFollowUpStateChangeInput,
) {
    let Err(error) = notify_form_followers_of_state_change(state, input.clone()).await else {
        return;
    };
    tracing::warn!(?input, %error, "The followers of a form's request could not be told of its new state, and are told a little later.");
    let state = Arc::clone(state);
    ou_runtime::requests::spawn(async move {
        for wait in TRIED_AGAIN_AFTER {
            tokio::time::sleep(wait).await;
            match notify_form_followers_of_state_change(&state, input.clone()).await {
                Ok(_) => return,
                Err(error) => {
                    tracing::warn!(?input, %error, "The followers of a form's request could still not be told of its new state.");
                }
            }
        }
        tracing::error!(
            ?input,
            "The followers of a form's request were not told of its new state."
        );
    });
}

/// Emails everyone following a form submission when its target Incident, Alert, or
/// ScheduledMaintenance moves into a new state (`FormFollowUp.tellOfStateChange`).
///
/// All that the emails say is read before the first is written, and they are queued together: on
/// an error nobody is told, so the call can be made again. Returns how many followers are told.
pub async fn notify_form_followers_of_state_change(
    state: &PlatformDomainState,
    input: FormFollowUpStateChangeInput,
) -> Result<usize, PlatformError> {
    let Some(pool) = state.store.pg_pool() else {
        return Ok(0);
    };
    let emails = emails_of_state_change(state, pool, &input).await?;
    if let (Some(mail), false) = (&state.mail_service, emails.is_empty()) {
        mail.owe_all(&emails).await.map_err(failed)?;
    }
    Ok(emails.len())
}

/// The emails that tell of `input`, one for each follower of the request.
async fn emails_of_state_change(
    state: &PlatformDomainState,
    pool: &PgPool,
    input: &FormFollowUpStateChangeInput,
) -> Result<Vec<OwedEmail>, PlatformError> {
    let (Some(project_uuid), Some(record_uuid), Some(state_uuid)) = (
        id_of(&input.project_id),
        id_of(&input.record_id),
        id_of(&input.state_id),
    ) else {
        return Ok(Vec::new());
    };
    let Some(RecordKind { of_record, .. }) = RecordKind::of(&input.record_type) else {
        return Ok(Vec::new());
    };

    let sub_sql = format!(
        r#"SELECT "_id", "projectId", "formId", "title", "answers", "statusPageId"
           FROM "FormSubmission"
           WHERE "deletedAt" IS NULL
             AND "{of_record}" = $1
           ORDER BY "createdAt" DESC, "_id" DESC
           LIMIT 1"#
    );
    let Some(sub_row) = sqlx::query(sqlx::AssertSqlSafe(sub_sql.as_str()))
        .bind(record_uuid)
        .fetch_optional(pool)
        .await
        .map_err(failed)?
    else {
        return Ok(Vec::new());
    };

    let sub_project_id: Uuid = sub_row.try_get("projectId").map_err(failed)?;
    if sub_project_id != project_uuid {
        return Ok(Vec::new());
    }
    let submission_id: Uuid = sub_row.try_get("_id").map_err(failed)?;
    let form_id: Uuid = sub_row.try_get("formId").map_err(failed)?;
    let submission_title: Option<String> = sub_row.try_get("title").ok().flatten();
    let answers: Value = sub_row
        .try_get::<Option<Value>, _>("answers")
        .ok()
        .flatten()
        .unwrap_or_else(|| json!([]));
    let status_page_id: Option<String> = sub_row
        .try_get::<Option<Uuid>, _>("statusPageId")
        .ok()
        .flatten()
        .map(|u| u.to_string());

    let Some(form) = state.store.get_form(&form_id.to_string()).await? else {
        return Ok(Vec::new());
    };
    if !form.enable_follow_ups {
        return Ok(Vec::new());
    }
    if state
        .assert_products_on(&[ProductKey::Forms])
        .await
        .is_err()
    {
        return Ok(Vec::new());
    }
    if !form_available_on_plan(&state.config, &form) {
        return Ok(Vec::new());
    }

    let follower_rows = sqlx::query(
        r#"SELECT "_id", "email", "accessToken"
           FROM "FormSubmissionFollower"
           WHERE "formSubmissionId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $2"#,
    )
    .bind(submission_id)
    .bind(FOLLOWER_FETCH_LIMIT)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    if follower_rows.is_empty() {
        return Ok(Vec::new());
    }

    let kind = &input.record_type;
    let new_state = read_record_state_by_id(pool, kind, project_uuid, state_uuid).await?;
    let facts = read_record_facts(Some(pool), kind, &input.record_id).await?;
    let (Some(new_state), Some(facts)) = (new_state, facts) else {
        return Ok(Vec::new());
    };
    let page = status_page_of_request(state, &form, status_page_id.as_deref()).await?;

    let base_title = get_request_title(&form, submission_title.as_deref(), &answers);
    let request_title = format_title_with_reference(&base_title, facts.reference.as_deref());
    let color_vars = email_color::template_variables("currentState", new_state.color.as_deref());

    let mut emails = Vec::new();
    for frow in follower_rows {
        let fid: Uuid = frow.try_get("_id").map_err(failed)?;
        let email = frow
            .try_get::<Option<String>, _>("email")
            .ok()
            .flatten()
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if email.is_empty() {
            continue;
        }
        let stored_token: Option<String> = frow.try_get("accessToken").ok().flatten();
        let token = stored_token
            .and_then(|stored| {
                read_stored_value(
                    &stored,
                    &state.config.encryption_secret,
                    state.config.previous_encryption_secret.as_deref(),
                )
            })
            .unwrap_or_default();

        let (submission_id, follower_id) = (submission_id.to_string(), fid.to_string());
        let whose = (submission_id.as_str(), follower_id.as_str(), token.as_str());
        let (request_url, is_sign_in_required) = follow_up_link(state, &form, whose, page.as_ref());
        if token.is_empty() && !is_sign_in_required {
            continue;
        }

        let mut vars = Map::new();
        vars.insert("formName".to_string(), json!(form.title.trim()));
        vars.insert("requestTitle".to_string(), json!(request_title));
        vars.insert("currentState".to_string(), json!(new_state.name));
        for (k, v) in &color_vars {
            vars.insert(k.clone(), json!(v));
        }
        vars.insert(
            "isClosed".to_string(),
            json!(if new_state.is_closed { "true" } else { "" }),
        );
        vars.insert("requestUrl".to_string(), json!(request_url));
        vars.insert(
            "isSignInRequired".to_string(),
            json!(if is_sign_in_required { "true" } else { "" }),
        );

        emails.push(form_follow_up_email(
            &form.project_id,
            &email,
            format!("Your request is now {}: {request_title}", new_state.name),
            "FormFollowUpStateChanged.hbs",
            vars,
        ));
    }

    Ok(emails)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::ensure_project;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

    /// A project may have states of its own after the one that ends a record, such as "Reviewing":
    /// a request is closed in those as well, and open in the ones before (#18344).
    #[tokio::test]
    async fn a_request_is_closed_from_the_resolved_state_on() -> TestResult {
        let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = Uuid::new_v4();
        ensure_project(&pool, project).await?;
        let kinds = [
            (
                "Incident",
                "currentIncidentStateId",
                "IncidentState",
                "isResolvedState",
            ),
            (
                "Alert",
                "currentAlertStateId",
                "AlertState",
                "isResolvedState",
            ),
            (
                "ScheduledMaintenance",
                "currentScheduledMaintenanceStateId",
                "ScheduledMaintenanceState",
                "isEndedState",
            ),
        ];
        for (kind, column, states, over) in kinds {
            let mut ids = Vec::new();
            for (order, name) in ["Open", "Over", "Reviewing"].into_iter().enumerate() {
                let id = Uuid::new_v4();
                let slug = if kind == "Alert" { "" } else { r#""slug", "# };
                let slug_value = if kind == "Alert" { "" } else { "lower($3), " };
                let sql = format!(
                    r##"INSERT INTO "{states}" ("_id", "version", "projectId", "name", {slug}
                           "color", "order", "{over}")
                       VALUES ($1, 1, $2, $3, {slug_value}'#ef4444', $4, $3 = 'Over')"##
                );
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(id)
                    .bind(project)
                    .bind(name)
                    .bind(i16::try_from(order)? + 1)
                    .execute(&pool)
                    .await?;
                ids.push((id, name));
            }
            let record = seed_record(&pool, project, kind, ids[0].0).await?;
            for (state, name) in ids {
                let is_closed = name != "Open";
                let sql = format!(r#"UPDATE "{kind}" SET "{column}" = $1 WHERE "_id" = $2"#);
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(state)
                    .bind(record)
                    .execute(&pool)
                    .await?;
                let facts = read_record_facts(Some(&pool), kind, &record.to_string()).await?;
                let on_the_page = facts.and_then(|facts| facts.state).ok_or("no state")?;
                assert_eq!(on_the_page.name, name);
                assert_eq!(on_the_page.is_closed, is_closed, "{kind} in {name}");
                let in_the_email = read_record_state_by_id(&pool, kind, project, state).await?;
                assert_eq!(in_the_email, Some(on_the_page), "{kind} in {name}");
            }
        }
        Ok(())
    }

    async fn seed_record(
        pool: &PgPool,
        project: Uuid,
        kind: &str,
        state: Uuid,
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        if kind == "ScheduledMaintenance" {
            sqlx::query(
                r#"INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title",
                       "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt")
                   VALUES ($1, 1, $2, 'New disks', 'new-disks', $3, NOW(), NOW())"#,
            )
            .bind(id)
            .bind(project)
            .bind(state)
            .execute(pool)
            .await?;
            return Ok(id);
        }
        let severity = Uuid::new_v4();
        let severity_sql = format!(
            r##"INSERT INTO "{kind}Severity" ("_id", "version", "projectId", "name", "slug",
                   "color", "order")
               VALUES ($1, 1, $2, 'High', 'high', '#ef4444', 1)"##
        );
        sqlx::query(sqlx::AssertSqlSafe(severity_sql))
            .bind(severity)
            .bind(project)
            .execute(pool)
            .await?;
        let (slug, slug_value) = if kind == "Alert" {
            ("", "")
        } else {
            (r#""slug", "#, "'down', ")
        };
        let first = kind.to_ascii_lowercase();
        let record_sql = format!(
            r#"INSERT INTO "{kind}" ("_id", "version", "projectId", "title", {slug}
                   "current{kind}StateId", "{first}SeverityId")
               VALUES ($1, 1, $2, 'Down', {slug_value}$3, $4)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(record_sql))
            .bind(id)
            .bind(project)
            .bind(state)
            .bind(severity)
            .execute(pool)
            .await?;
        Ok(id)
    }

    #[test]
    fn extract_file_names_and_format_answer_value_cover_files_arrays_and_primitives() {
        assert_eq!(
            extract_file_names(&json!({ "fileId": "f1", "name": " screenshot.png " })),
            vec!["screenshot.png".to_string()]
        );
        assert_eq!(
            extract_file_names(&json!([
                { "fileType": "image/png", "name": "a.png" },
                { "fileId": "f2", "name": "   " },
                { "unrelated": true, "name": "skip.txt" },
                { "fileId": "f3", "name": "b.pdf" }
            ])),
            vec!["a.png".to_string(), "b.pdf".to_string()]
        );
        assert!(extract_file_names(&json!("not-a-file")).is_empty());

        assert_eq!(
            format_answer_value(
                Some(&json!({ "fileId": "f1", "name": "report.csv" })),
                Some("ignored-display")
            ),
            "report.csv"
        );
        assert_eq!(format_answer_value(Some(&json!(true)), None), "Yes");
        assert_eq!(format_answer_value(Some(&json!(false)), None), "No");
        assert_eq!(format_answer_value(Some(&json!(42)), None), "42");
        assert_eq!(
            format_answer_value(Some(&json!([" alpha ", 7, true, null, "  "])), None),
            "alpha, 7, true"
        );
        assert_eq!(format_answer_value(Some(&json!({"k": "v"})), None), "");
        assert_eq!(format_answer_value(None, None), "");
        assert_eq!(format_answer_value(None, Some("Displayed")), "Displayed");
    }
}
