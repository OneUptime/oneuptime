//! A person's progress through one of Home's guided setups, kept so that it
//! can be picked up again on another device (`GuidedSetupRunAPI` /
//! `GuidedSetupRunService`, `Types/GuidedSetup/GuidedSetupRun.ts`):
//!
//! - `GET  /api/guided-setup-run/:setup`: the caller's run, or none;
//! - `POST /api/guided-setup-run/:setup`: a change to it, `{ values,
//!   resources }`, merged name by name;
//! - `POST /api/guided-setup-run/:setup/forget`: deletes it, to start afresh.
//!
//! A run belongs to one person in one project (`GuidedSetupRun`, unique by
//! project, user and setup). The answer is `{ setup, run }`, `run` being
//! `null` or `{ values, resources, revision, updatedAt }`. Runs nobody
//! touched for [`GUIDED_SETUP_RUN_ABANDONED_AFTER_DAYS`] days are purged by
//! the workers' hard-delete job.

use crate::state::CoreDomainState;
use crate::{assert_authenticated_project_member, assert_tenant_scoped, authenticate, DomainError};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use sqlx::Row as _;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use uuid::Uuid;

/// The routes' base, under `/api` (`GUIDED_SETUP_RUN_ROUTE`).
pub const GUIDED_SETUP_RUN_ROUTE: &str = "/guided-setup-run";

/// Every guided setup a run is kept for (`GuidedSetupKey`).
pub const GUIDED_SETUP_KEYS: &[&str] = &[
    "website_down",
    "on_call",
    "status_page",
    "telemetry",
    "infrastructure",
    "member_onboarding",
];

/// How many days after its last change an untouched run is purged.
pub const GUIDED_SETUP_RUN_ABANDONED_AFTER_DAYS: u32 = 30;

/// The statuses a resource's progress is kept with: `waiting` is the
/// page's own, before anything was sent, and is never kept.
const KEPT_RESOURCE_STATUSES: &[&str] = &["creating", "created", "existing", "failed", "skipped"];

/// `GUIDED_SETUP_RUN_LIMITS`.
const MAX_VALUES: usize = 50;
const MAX_RESOURCES: usize = 50;
const MAX_NAME_LENGTH: usize = 64;
const MAX_VALUE_LENGTH: usize = 4096;
const MAX_RESOURCE_NAME_LENGTH: usize = 512;
const MAX_ERROR_LENGTH: usize = 2000;
const MAX_RECORD_ID_LENGTH: usize = 64;

/// What a setup that does not exist is answered.
const UNKNOWN_SETUP_MESSAGE: &str =
    "There is no guided setup by that name. Open the setup from Home or its product's page.";

/// A value kept under a name: text, or `true`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunValue {
    /// A piece of text, at most [`MAX_VALUE_LENGTH`] long.
    Text(String),
    /// A step done, a box ticked.
    True,
}

impl RunValue {
    fn to_json(&self) -> Value {
        match self {
            Self::Text(text) => Value::String(text.clone()),
            Self::True => Value::Bool(true),
        }
    }
}

/// How far one of the resources a setup makes got
/// (`GuidedSetupResourceProgress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceProgress {
    /// One of [`KEPT_RESOURCE_STATUSES`].
    pub status: String,
    /// The record made or found.
    pub record_id: Option<String>,
    /// Its name.
    pub name: Option<String>,
    /// Why it failed.
    pub error: Option<String>,
    /// When it was told, as an ISO time.
    pub at: String,
}

impl ResourceProgress {
    fn to_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("status".into(), Value::String(self.status.clone()));
        if let Some(record_id) = &self.record_id {
            object.insert("recordId".into(), Value::String(record_id.clone()));
        }
        if let Some(name) = &self.name {
            object.insert("name".into(), Value::String(name.clone()));
        }
        if let Some(error) = &self.error {
            object.insert("error".into(), Value::String(error.clone()));
        }
        object.insert("at".into(), Value::String(self.at.clone()));
        Value::Object(object)
    }
}

/// A run's values by name (`GuidedSetupRunValues`).
pub type RunValues = BTreeMap<String, RunValue>;

/// A run's resources' progress by name (`GuidedSetupRunResources`).
pub type RunResources = BTreeMap<String, ResourceProgress>;

/// A resource's progress as a change tells it: its time is the server's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceProgressChange {
    /// One of [`KEPT_RESOURCE_STATUSES`].
    pub status: String,
    /// The record made or found.
    pub record_id: Option<String>,
    /// Its name.
    pub name: Option<String>,
    /// Why it failed.
    pub error: Option<String>,
}

/// A change to a run (`GuidedSetupRunChange`): `None` deletes the name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunChange {
    /// Values by name.
    pub values: BTreeMap<String, Option<RunValue>>,
    /// Resources' progress by name.
    pub resources: BTreeMap<String, Option<ResourceProgressChange>>,
}

impl RunChange {
    fn is_empty(&self) -> bool {
        self.values.is_empty() && self.resources.is_empty()
    }
}

/// What a run holds (`GuidedSetupRunState`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunState {
    /// Values by name.
    pub values: BTreeMap<String, RunValue>,
    /// Resources' progress by name.
    pub resources: BTreeMap<String, ResourceProgress>,
    /// How many changes it has had.
    pub revision: i64,
    /// When it last changed, as an ISO time.
    pub updated_at: String,
}

impl RunState {
    fn to_json(&self) -> Value {
        let values: Map<String, Value> = self
            .values
            .iter()
            .map(|(name, value)| (name.clone(), value.to_json()))
            .collect();
        let resources: Map<String, Value> = self
            .resources
            .iter()
            .map(|(name, progress)| (name.clone(), progress.to_json()))
            .collect();
        json!({
            "values": values,
            "resources": resources,
            "revision": self.revision,
            "updatedAt": self.updated_at,
        })
    }
}

/// The answer to each route (`toGuidedSetupRunAnswerJSON`).
pub fn answer_json(setup: &str, run: Option<&RunState>) -> Value {
    json!({
        "setup": setup,
        "run": run.map_or(Value::Null, RunState::to_json),
    })
}

/// The guided setup routes, mounted under `/api`.
pub fn routes() -> Router<Arc<CoreDomainState>> {
    Router::new()
        .route(
            "/guided-setup-run/{setup}",
            get(get_guided_setup_run).post(post_guided_setup_run),
        )
        .route(
            "/guided-setup-run/{setup}/forget",
            post(post_guided_setup_run_forget),
        )
}

/// Whose run: one person's, in one project, of one setup.
struct Caller {
    project_id: Uuid,
    user_id: Uuid,
    setup: String,
}

/// The caller, as Node's `readCaller` reads it: a signed-in member of the
/// project the request is for, and a setup that exists.
async fn read_caller(
    state: &CoreDomainState,
    headers: &HeaderMap,
    query: HashMap<String, String>,
    setup: String,
) -> Result<Caller, DomainError> {
    let path_params = HashMap::from([("setup".to_string(), setup.clone())]);
    let props = authenticate(state, headers, path_params, query, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    let user_id = assert_authenticated_project_member(&props, &project_id)?;
    if !GUIDED_SETUP_KEYS.contains(&setup.as_str()) {
        return Err(DomainError::BadData(UNKNOWN_SETUP_MESSAGE.to_string()));
    }
    let project_id = Uuid::parse_str(project_id.trim())
        .map_err(|_| DomainError::BadData("The project id is not a valid id.".to_string()))?;
    let user_id = Uuid::parse_str(user_id.trim()).map_err(|_| {
        DomainError::NotAuthorized("You are not authorized to do this.".to_string())
    })?;
    Ok(Caller {
        project_id,
        user_id,
        setup,
    })
}

async fn get_guided_setup_run(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Path(setup): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let caller = read_caller(&state, &headers, query, setup).await?;
    let run = get_run(&state, &caller).await?;
    Ok(Json(answer_json(&caller.setup, run.as_ref())))
}

async fn post_guided_setup_run(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Path(setup): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let caller = read_caller(&state, &headers, query, setup).await?;
    let change = parse_change(&read_body(&body)?)?;
    let run = change_run(&state, &caller, &change).await?;
    Ok(Json(answer_json(&caller.setup, run.as_ref())))
}

async fn post_guided_setup_run_forget(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Path(setup): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let caller = read_caller(&state, &headers, query, setup).await?;
    forget_run(&state, &caller).await?;
    Ok(Json(answer_json(&caller.setup, None)))
}

/// The request's body: an empty one is `{}`, as Express's JSON parser
/// leaves it.
fn read_body(body: &Bytes) -> Result<Value, DomainError> {
    if body.is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    serde_json::from_slice(body)
        .map_err(|_| DomainError::BadData("Invalid JSON request body.".to_string()))
}

/// The length of `text` as JavaScript counts it, in UTF-16 code units.
fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text` cut to at most `length` UTF-16 code units, at a character's end.
fn cut(text: &str, length: usize) -> String {
    let mut used = 0;
    let mut kept = String::new();
    for character in text.chars() {
        used += character.len_utf16();
        if used > length {
            break;
        }
        kept.push(character);
    }
    kept
}

/// Whether `name` is one a run keeps something under: a letter, then
/// letters, digits and underscores, at most [`MAX_NAME_LENGTH`] long.
fn is_name(name: &str) -> bool {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    name.len() <= MAX_NAME_LENGTH
        && first.is_ascii_alphabetic()
        && characters.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_kept_status(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|status| KEPT_RESOURCE_STATUSES.contains(status))
        .map(str::to_string)
}

/// A text field kept when it holds more than spaces, cut to `length`.
fn read_optional_text(value: Option<&Value>, length: usize) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(|text| cut(text, length))
}

/// The values kept in a row, leaving out what a run does not keep
/// (`readGuidedSetupRunValues`).
fn read_values(value: Option<&Value>) -> BTreeMap<String, RunValue> {
    let mut values = BTreeMap::new();
    let Some(Value::Object(object)) = value else {
        return values;
    };
    for (name, entry) in object {
        if !is_name(name) {
            continue;
        }
        match entry {
            Value::String(text) if !text.is_empty() && js_length(text) <= MAX_VALUE_LENGTH => {
                values.insert(name.clone(), RunValue::Text(text.clone()));
            }
            Value::Bool(true) => {
                values.insert(name.clone(), RunValue::True);
            }
            _ => {}
        }
    }
    values
}

/// The resources' progress kept in a row (`readGuidedSetupRunResources`).
fn read_resources(value: Option<&Value>) -> BTreeMap<String, ResourceProgress> {
    let mut resources = BTreeMap::new();
    let Some(Value::Object(object)) = value else {
        return resources;
    };
    for (name, entry) in object {
        let Value::Object(entry) = entry else {
            continue;
        };
        if !is_name(name) {
            continue;
        }
        let Some(status) = is_kept_status(entry.get("status")) else {
            continue;
        };
        let Some(at) = entry
            .get("at")
            .and_then(Value::as_str)
            .filter(|at| !at.is_empty())
        else {
            continue;
        };
        resources.insert(
            name.clone(),
            ResourceProgress {
                status,
                record_id: read_optional_text(entry.get("recordId"), MAX_RECORD_ID_LENGTH),
                name: read_optional_text(entry.get("name"), MAX_RESOURCE_NAME_LENGTH),
                error: read_optional_text(entry.get("error"), MAX_ERROR_LENGTH),
                at: at.to_string(),
            },
        );
    }
    resources
}

/// A change as the page sends it (`parseGuidedSetupRunChange`): refused,
/// naming what is wrong, unless every name and value is one a run keeps.
pub fn parse_change(body: &Value) -> Result<RunChange, DomainError> {
    let Value::Object(body) = body else {
        return Err(DomainError::BadData(
            "A guided setup's run is changed with an object of values and resources.".to_string(),
        ));
    };
    let values = match body.get("values") {
        None | Some(Value::Null) => None,
        Some(Value::Object(values)) => Some(values),
        Some(_) => {
            return Err(DomainError::BadData(
                "A guided setup's values are an object of names and values.".to_string(),
            ))
        }
    };
    let resources = match body.get("resources") {
        None | Some(Value::Null) => None,
        Some(Value::Object(resources)) => Some(resources),
        Some(_) => {
            return Err(DomainError::BadData(
                "A guided setup's resources are an object of names and their progress.".to_string(),
            ))
        }
    };

    let mut change = RunChange::default();
    for (name, entry) in values.into_iter().flatten() {
        if !is_name(name) {
            return Err(DomainError::BadData(format!(
                "The name \"{}\" is not one a guided setup keeps a value under.",
                cut(name, 80)
            )));
        }
        let value = match entry {
            Value::Null | Value::Bool(false) => None,
            Value::String(text) if text.is_empty() => None,
            Value::Bool(true) => Some(RunValue::True),
            Value::String(text) => {
                if js_length(text) > MAX_VALUE_LENGTH {
                    return Err(DomainError::BadData(format!(
                        "The guided setup's value \"{name}\" is longer than {MAX_VALUE_LENGTH} characters."
                    )));
                }
                Some(RunValue::Text(text.clone()))
            }
            _ => {
                return Err(DomainError::BadData(format!(
                    "The guided setup's value \"{name}\" must be text, true or null."
                )))
            }
        };
        change.values.insert(name.clone(), value);
    }
    for (name, entry) in resources.into_iter().flatten() {
        if !is_name(name) {
            return Err(DomainError::BadData(format!(
                "The name \"{}\" is not one a guided setup keeps a resource under.",
                cut(name, 80)
            )));
        }
        if entry.is_null() {
            change.resources.insert(name.clone(), None);
            continue;
        }
        let status = match entry {
            Value::Object(progress) => is_kept_status(progress.get("status")),
            _ => None,
        };
        let Some(status) = status else {
            return Err(DomainError::BadData(format!(
                "The guided setup's resource \"{name}\" needs a status: creating, created, existing, failed or skipped."
            )));
        };
        change.resources.insert(
            name.clone(),
            Some(ResourceProgressChange {
                status,
                record_id: read_optional_text(entry.get("recordId"), MAX_RECORD_ID_LENGTH),
                name: read_optional_text(entry.get("name"), MAX_RESOURCE_NAME_LENGTH),
                error: read_optional_text(entry.get("error"), MAX_ERROR_LENGTH),
            }),
        );
    }
    Ok(change)
}

/// A run's values and resources with `change` merged in, each resource
/// told stamped `now` (`applyGuidedSetupRunChange`); refused past the
/// limits.
pub fn apply_change(
    mut values: RunValues,
    mut resources: RunResources,
    change: &RunChange,
    now: &str,
) -> Result<(RunValues, RunResources), DomainError> {
    for (name, value) in &change.values {
        match value {
            None => {
                values.remove(name);
            }
            Some(value) => {
                values.insert(name.clone(), value.clone());
            }
        }
    }
    for (name, progress) in &change.resources {
        match progress {
            None => {
                resources.remove(name);
            }
            Some(progress) => {
                resources.insert(
                    name.clone(),
                    ResourceProgress {
                        status: progress.status.clone(),
                        record_id: progress.record_id.clone(),
                        name: progress.name.clone(),
                        error: progress.error.clone(),
                        at: now.to_string(),
                    },
                );
            }
        }
    }
    if values.len() > MAX_VALUES {
        return Err(DomainError::BadData(format!(
            "A guided setup's run keeps at most {MAX_VALUES} values."
        )));
    }
    if resources.len() > MAX_RESOURCES {
        return Err(DomainError::BadData(format!(
            "A guided setup's run keeps at most {MAX_RESOURCES} resources."
        )));
    }
    Ok((values, resources))
}

fn values_json(values: &BTreeMap<String, RunValue>) -> Value {
    Value::Object(
        values
            .iter()
            .map(|(name, value)| (name.clone(), value.to_json()))
            .collect(),
    )
}

fn resources_json(resources: &BTreeMap<String, ResourceProgress>) -> Value {
    Value::Object(
        resources
            .iter()
            .map(|(name, progress)| (name.clone(), progress.to_json()))
            .collect(),
    )
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn now_iso(state: &CoreDomainState) -> String {
    iso(DateTime::<Utc>::from_timestamp_millis(state.now_ms()).unwrap_or_else(Utc::now))
}

/// A row's run, or none when it holds nothing (`toState`).
fn to_state(row: &sqlx::postgres::PgRow) -> Result<Option<RunState>, DomainError> {
    let values: Option<Value> = row.try_get("values").map_err(database)?;
    let resources: Option<Value> = row.try_get("resources").map_err(database)?;
    let revision: Option<i32> = row.try_get("revision").map_err(database)?;
    let updated_at: Option<DateTime<Utc>> = row.try_get("updatedAt").map_err(database)?;
    let state = RunState {
        values: read_values(values.as_ref()),
        resources: read_resources(resources.as_ref()),
        revision: revision.filter(|r| *r > 0).map_or(0, i64::from),
        updated_at: updated_at.map(iso).unwrap_or_default(),
    };
    Ok((!state.values.is_empty() || !state.resources.is_empty()).then_some(state))
}

fn database(error: sqlx::Error) -> DomainError {
    DomainError::Internal(format!("reading or writing a guided setup's run: {error}"))
}

fn pool(state: &CoreDomainState) -> Result<&sqlx::PgPool, DomainError> {
    state.store.pg_pool().ok_or_else(|| {
        DomainError::ServiceUnavailable(
            "Guided setup runs are kept in the database, which this server is not connected to."
                .to_string(),
        )
    })
}

/// The caller's run, or none (`GuidedSetupRunService.getRun`).
async fn get_run(
    state: &CoreDomainState,
    caller: &Caller,
) -> Result<Option<RunState>, DomainError> {
    let row = sqlx::query(
        r#"SELECT "values", "resources", "revision", "updatedAt" FROM "GuidedSetupRun"
           WHERE "projectId" = $1 AND "userId" = $2 AND "setup" = $3 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(caller.project_id)
    .bind(caller.user_id)
    .bind(&caller.setup)
    .fetch_optional(pool(state)?)
    .await
    .map_err(database)?;
    match row {
        Some(row) => to_state(&row),
        None => Ok(None),
    }
}

/// Merges `change` into the caller's run, under a lock on its row so two
/// tabs do not lose each other's change (`GuidedSetupRunService.changeRun`).
/// A run left with nothing is deleted.
async fn change_run(
    state: &CoreDomainState,
    caller: &Caller,
    change: &RunChange,
) -> Result<Option<RunState>, DomainError> {
    if change.is_empty() {
        return get_run(state, caller).await;
    }
    let mut transaction = pool(state)?.begin().await.map_err(database)?;
    sqlx::query(
        r#"INSERT INTO "GuidedSetupRun" ("projectId", "userId", "setup", "values", "resources", "revision", "version")
           VALUES ($1, $2, $3, '{}'::jsonb, '{}'::jsonb, 0, 1)
           ON CONFLICT ("projectId", "userId", "setup") DO NOTHING"#,
    )
    .bind(caller.project_id)
    .bind(caller.user_id)
    .bind(&caller.setup)
    .execute(&mut *transaction)
    .await
    .map_err(database)?;
    let row = sqlx::query(
        r#"SELECT "values", "resources", "revision", "deletedAt" FROM "GuidedSetupRun"
           WHERE "projectId" = $1 AND "userId" = $2 AND "setup" = $3
           FOR UPDATE"#,
    )
    .bind(caller.project_id)
    .bind(caller.user_id)
    .bind(&caller.setup)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(database)?;

    // A row deleted but not yet purged holds a run that was forgotten.
    let kept = match &row {
        Some(row) => {
            let deleted_at: Option<DateTime<Utc>> = row.try_get("deletedAt").map_err(database)?;
            deleted_at.is_none().then_some(row)
        }
        None => None,
    };
    let (values, resources, revision) = match kept {
        Some(row) => {
            let values: Option<Value> = row.try_get("values").map_err(database)?;
            let resources: Option<Value> = row.try_get("resources").map_err(database)?;
            let revision: Option<i32> = row.try_get("revision").map_err(database)?;
            (
                read_values(values.as_ref()),
                read_resources(resources.as_ref()),
                revision.filter(|r| *r > 0).unwrap_or(0),
            )
        }
        None => (BTreeMap::new(), BTreeMap::new(), 0),
    };
    let (values, resources) = apply_change(values, resources, change, &now_iso(state))?;

    if values.is_empty() && resources.is_empty() {
        sqlx::query(
            r#"DELETE FROM "GuidedSetupRun" WHERE "projectId" = $1 AND "userId" = $2 AND "setup" = $3"#,
        )
        .bind(caller.project_id)
        .bind(caller.user_id)
        .bind(&caller.setup)
        .execute(&mut *transaction)
        .await
        .map_err(database)?;
        transaction.commit().await.map_err(database)?;
        return Ok(None);
    }

    let updated = sqlx::query(
        r#"UPDATE "GuidedSetupRun"
           SET "values" = $4::jsonb, "resources" = $5::jsonb, "revision" = $6,
               "updatedAt" = now(), "deletedAt" = NULL, "version" = "version" + 1
           WHERE "projectId" = $1 AND "userId" = $2 AND "setup" = $3
           RETURNING "values", "resources", "revision", "updatedAt""#,
    )
    .bind(caller.project_id)
    .bind(caller.user_id)
    .bind(&caller.setup)
    .bind(values_json(&values))
    .bind(resources_json(&resources))
    .bind(revision.saturating_add(1))
    .fetch_optional(&mut *transaction)
    .await
    .map_err(database)?;
    transaction.commit().await.map_err(database)?;
    match updated {
        Some(row) => to_state(&row),
        None => Ok(None),
    }
}

/// Deletes the caller's run: the next one starts afresh
/// (`GuidedSetupRunService.forgetRun`).
async fn forget_run(state: &CoreDomainState, caller: &Caller) -> Result<(), DomainError> {
    sqlx::query(
        r#"DELETE FROM "GuidedSetupRun" WHERE "projectId" = $1 AND "userId" = $2 AND "setup" = $3"#,
    )
    .bind(caller.project_id)
    .bind(caller.user_id)
    .bind(&caller.setup)
    .execute(pool(state)?)
    .await
    .map_err(database)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bad_data(result: Result<RunChange, DomainError>) -> String {
        match result {
            Err(DomainError::BadData(message)) => message,
            other => format!("not refused: {other:?}"),
        }
    }

    #[test]
    fn a_change_keeps_names_values_and_resources_a_run_keeps() -> Result<(), DomainError> {
        let change = parse_change(&json!({
            "values": { "url": "https://example.com", "done": true, "gone": null, "off": false, "empty": "" },
            "resources": {
                "monitor": { "status": "created", "recordId": "  id-1  ", "name": " ", "error": 5 },
                "policy": null,
            },
        }))?;
        assert_eq!(
            change.values.get("url"),
            Some(&Some(RunValue::Text("https://example.com".into())))
        );
        assert_eq!(change.values.get("done"), Some(&Some(RunValue::True)));
        for name in ["gone", "off", "empty"] {
            assert_eq!(change.values.get(name), Some(&None), "{name}");
        }
        assert_eq!(
            change.resources.get("monitor"),
            Some(&Some(ResourceProgressChange {
                status: "created".into(),
                record_id: Some("  id-1  ".into()),
                name: None,
                error: None,
            }))
        );
        assert_eq!(change.resources.get("policy"), Some(&None));
        assert!(parse_change(&json!({}))?.is_empty());
        assert!(parse_change(&json!({ "values": null, "resources": null }))?.is_empty());
        Ok(())
    }

    #[test]
    fn a_change_is_refused_naming_what_a_run_does_not_keep() {
        assert_eq!(
            bad_data(parse_change(&json!([]))),
            "A guided setup's run is changed with an object of values and resources."
        );
        assert_eq!(
            bad_data(parse_change(&json!({ "values": [] }))),
            "A guided setup's values are an object of names and values."
        );
        assert_eq!(
            bad_data(parse_change(&json!({ "resources": "x" }))),
            "A guided setup's resources are an object of names and their progress."
        );
        assert_eq!(
            bad_data(parse_change(&json!({ "values": { "1st": "x" } }))),
            "The name \"1st\" is not one a guided setup keeps a value under."
        );
        assert_eq!(
            bad_data(parse_change(&json!({ "values": { "count": 3 } }))),
            "The guided setup's value \"count\" must be text, true or null."
        );
        assert_eq!(
            bad_data(parse_change(
                &json!({ "values": { "long": "x".repeat(MAX_VALUE_LENGTH + 1) } })
            )),
            "The guided setup's value \"long\" is longer than 4096 characters."
        );
        assert_eq!(
            bad_data(parse_change(&json!({ "resources": { "a-b": null } }))),
            "The name \"a-b\" is not one a guided setup keeps a resource under."
        );
        assert_eq!(
            bad_data(parse_change(
                &json!({ "resources": { "monitor": { "status": "waiting" } } })
            )),
            "The guided setup's resource \"monitor\" needs a status: creating, created, existing, failed or skipped."
        );
        let long_name = format!("a{}", "b".repeat(MAX_NAME_LENGTH));
        assert_eq!(
            bad_data(parse_change(
                &json!({ "values": { long_name.clone(): "x" } })
            )),
            format!(
                "The name \"{}\" is not one a guided setup keeps a value under.",
                &long_name[..65]
            )
        );
    }

    #[test]
    fn a_change_merges_name_by_name_and_stops_at_the_limits() -> Result<(), DomainError> {
        let mut values = BTreeMap::new();
        values.insert("kept".to_string(), RunValue::True);
        values.insert("dropped".to_string(), RunValue::Text("x".into()));
        let change = parse_change(&json!({
            "values": { "dropped": null, "added": "y" },
            "resources": { "monitor": { "status": "failed", "error": "No probe" } },
        }))?;
        let (values, resources) =
            apply_change(values, BTreeMap::new(), &change, "2026-12-16T10:00:00.000Z")?;
        assert_eq!(values.len(), 2);
        assert_eq!(values.get("added"), Some(&RunValue::Text("y".into())));
        assert_eq!(values.get("kept"), Some(&RunValue::True));
        let monitor = resources.get("monitor").cloned();
        assert_eq!(
            monitor.map(|m| (m.status, m.error, m.at)),
            Some((
                "failed".to_string(),
                Some("No probe".to_string()),
                "2026-12-16T10:00:00.000Z".to_string()
            ))
        );

        let many: Map<String, Value> = (0..=MAX_VALUES)
            .map(|i| (format!("v{i}"), Value::Bool(true)))
            .collect();
        let change = parse_change(&json!({ "values": many }))?;
        match apply_change(BTreeMap::new(), BTreeMap::new(), &change, "now") {
            Err(DomainError::BadData(message)) => {
                assert_eq!(message, "A guided setup's run keeps at most 50 values.")
            }
            other => return Err(DomainError::Internal(format!("not refused: {other:?}"))),
        }
        Ok(())
    }

    #[test]
    fn a_row_keeps_only_what_a_run_keeps() {
        let values = read_values(Some(&json!({
            "ok": "x", "yes": true, "no": false, "empty": "", "9": "x", "n": 1
        })));
        assert_eq!(values.len(), 2);
        let resources = read_resources(Some(&json!({
            "kept": { "status": "existing", "at": "2026-12-16T10:00:00.000Z", "name": "API" },
            "waiting": { "status": "waiting", "at": "2026-12-16T10:00:00.000Z" },
            "untimed": { "status": "created" },
        })));
        assert_eq!(resources.keys().collect::<Vec<_>>(), vec!["kept"]);
        assert_eq!(read_values(Some(&json!([]))).len(), 0);
    }

    #[test]
    fn text_is_cut_and_counted_as_javascript_counts_it() {
        assert_eq!(js_length("a😀"), 3);
        assert_eq!(cut("a😀b", 2), "a");
        assert_eq!(cut("abc", 2), "ab");
        assert!(is_name("onCall_2"));
        assert!(!is_name(""));
        assert!(!is_name("_x"));
        assert!(!is_name("é"));
    }
}
