//! The Dashboard's way to a connection's runs (`SecurityEventConnectionAPI.ts`): Run now, Preview
//! and Import this time range queue a run; Test connection tests settings where they are, saved or
//! not; and a form reads the choices that are the product's own with the credentials on it.
//!
//! Whoever may change a connection may run and test it. Its credentials are read here and never
//! returned.

use super::blocking_control;
use super::connection::{check_saved_credentials, Connection};
use super::crowdsec_own_address::lift_crowdsec_ban;
use super::run::{RunOptions, RunType};
use super::run_executor::RunRequest;
use super::tester::REQUEST_TIMEOUT;
use super::SecurityConnections;
use crate::caller::RequestHeaders;
use crate::caller_guard::{
    first_refusal, Check, Envelope, Model, Permissions, NOT_AUTHORIZED_FOR_PROJECT,
};
use crate::security_data_hooks::common::{id_of, select, table};
use crate::state::PlatformDomainState;
use crate::PlatformError;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{DatabaseRequestType, InteractionProps};
use ou_security_connectors::catalog::PUSHED_ALERTS_NOTHING_TO_POLL;
use ou_security_connectors::settings::{
    definition_of, merge_secrets, parse_json_object, validate_credentials, validate_settings,
};
use ou_security_connectors::ConnectorSettings;
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use uuid::Uuid;

/// What each of the diagnostics/run routes asks of its caller.
static CHECKS: [Check; 4] = [
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Member,
    Check::Permitted(
        Permissions::Of(
            Model::Table("SecurityEventConnection"),
            DatabaseRequestType::Update,
        ),
        "Project Owners, Project Admins, and Security Admins can run connection diagnostics.",
    ),
];

/// What `/:connectionId/crowdsec/lift-ban` asks of its caller (`LIFT_CROWDSEC_BAN_REFUSED_MESSAGE`).
static LIFT_CROWDSEC_BAN_CHECKS: [Check; 4] = [
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Member,
    Check::Permitted(
        Permissions::Of(
            Model::Table("SecurityEventConnection"),
            DatabaseRequestType::Update,
        ),
        "Project Owners, Project Admins and Security Admins can lift CrowdSec's bans through a connection. Ask one of them, or lift it on the CrowdSec host.",
    ),
];

/// What `/:connectionId/blocking/:action` asks of its caller (`BLOCKING_REFUSED_MESSAGE`).
static BLOCKING_CHECKS: [Check; 4] = [
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Member,
    Check::Permitted(
        Permissions::Of(
            Model::Table("SecurityEventConnection"),
            DatabaseRequestType::Update,
        ),
        "Project Owners, Project Admins and Security Admins can turn blocking on and off.",
    ),
];

/// Supported actions for `POST /security-event-connection/:connectionId/blocking/:action`
/// (`BLOCKING_ACTIONS`).
const BLOCKING_ACTIONS: [&str; 4] = ["check", "turn-on", "turn-off", "put-back"];

const INVALID_CONNECTION_ID: &str = "A valid connection ID is required.";

fn bad_data(message: impl Into<String>) -> PlatformError {
    PlatformError::Thrown {
        code: ExceptionCode::BadDataException,
        message: message.into(),
    }
}

/// Who asks, in which project, and what reads its connections.
struct Caller<'a> {
    runs: &'a SecurityConnections,
    props: &'a InteractionProps,
    project_id: Uuid,
}

impl<'a> Caller<'a> {
    fn of(
        state: &'a PlatformDomainState,
        headers: &'a RequestHeaders,
    ) -> Result<Self, PlatformError> {
        let props = headers.props()?;
        let runs = state
            .security_connections
            .as_deref()
            .ok_or_else(|| bad_data("This server has no database to read connections from."))?;
        let project_id = props
            .normalized_tenant_id()
            .and_then(|id| Uuid::parse_str(&id).ok())
            .ok_or_else(|| bad_data("Project ID is required"))?;
        Ok(Self {
            runs,
            props,
            project_id,
        })
    }

    /// The connection `id` names, when the caller may read it and it is the project's: one that is
    /// not is refused as one that is not there, so nobody learns which ids are other projects'.
    async fn connection(&self, id: &str) -> Result<Connection, PlatformError> {
        let id = Uuid::parse_str(id)
            .ok()
            .filter(|_| id.len() == 36)
            .ok_or_else(|| bad_data(INVALID_CONNECTION_ID))?;
        let connections = table("SecurityEventConnection")
            .map_err(crate::dashboards_integrations::map_db_error)?;
        let service = &self.runs.deps.service;
        let visible = service
            .find_one_by_id(
                connections,
                id,
                Some(&select(&["_id", "projectId"])),
                self.props,
            )
            .await
            .map_err(crate::dashboards_integrations::map_db_error)?
            .and_then(|row| id_of(&row, "projectId"))
            .and_then(|project| Uuid::parse_str(&project).ok());
        if visible != Some(self.project_id) {
            return Err(PlatformError::Thrown {
                code: ExceptionCode::NotAuthorizedException,
                message: NOT_AUTHORIZED_FOR_PROJECT.to_string(),
            });
        }
        Connection::read(service, id)
            .await
            .map_err(PlatformError::Internal)?
            .ok_or_else(|| bad_data("The connection no longer exists."))
    }
}

/// `body`'s members; none when it is no object.
fn members(body: &Bytes) -> Map<String, Value> {
    match serde_json::from_slice(body) {
        Ok(Value::Object(members)) => members,
        _ => Map::new(),
    }
}

/// The routes' answer: the caller checked as Node checks them, then `answer`.
async fn answered<'a, F>(
    state: &'a PlatformDomainState,
    headers: &'a RequestHeaders,
    params: &HashMap<String, String>,
    answer: impl FnOnce(Caller<'a>) -> F,
) -> Response
where
    F: std::future::Future<Output = Result<Value, PlatformError>>,
{
    answered_with(&CHECKS, state, headers, params, answer).await
}

async fn answered_with<'a, F>(
    checks: &'static [Check],
    state: &'a PlatformDomainState,
    headers: &'a RequestHeaders,
    params: &HashMap<String, String>,
    answer: impl FnOnce(Caller<'a>) -> F,
) -> Response
where
    F: std::future::Future<Output = Result<Value, PlatformError>>,
{
    let refused = first_refusal(
        checks,
        Envelope::Thrown,
        state,
        headers,
        params,
        &Value::Null,
    )
    .await;
    if let Some(refused) = refused {
        return refused;
    }
    let answer = match Caller::of(state, headers) {
        Ok(caller) => answer(caller).await,
        Err(error) => Err(error),
    };
    match answer {
        Ok(body) => Json(body).into_response(),
        Err(error) => error.into_response(),
    }
}

/// `POST /security-event-connection/:connectionId/crowdsec/lift-ban`: lifts CrowdSec's active
/// non-OneUptime decisions on one of the project's own addresses through the connection's Local
/// API (`SecurityEventConnectionAPI`).
pub async fn post_crowdsec_lift_ban(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let body = members(&body);
    let connection_id_raw = params.get("connectionId").cloned().unwrap_or_default();
    answered_with(
        &LIFT_CROWDSEC_BAN_CHECKS,
        &state,
        &headers,
        &params,
        |caller| async move {
            let connection_id = Uuid::parse_str(&connection_id_raw)
                .ok()
                .filter(|_| connection_id_raw.len() == 36)
                .ok_or_else(|| bad_data(INVALID_CONNECTION_ID))?;
            let value = body
                .get("value")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let security_case_id = body
                .get("securityCaseId")
                .and_then(Value::as_str)
                .filter(|id| id.len() == 36)
                .and_then(|id| Uuid::parse_str(id).ok());
            let user_id = caller
                .props
                .user_id
                .as_deref()
                .and_then(|id| Uuid::parse_str(id).ok());
            let ended = lift_crowdsec_ban(
                caller.runs,
                caller.project_id,
                connection_id,
                value,
                security_case_id,
                user_id,
            )
            .await?;
            Ok(json!({ "ended": ended }))
        },
    )
    .await
}

/// `POST /security-event-connection/:connectionId/blocking/:action`: turns Cloudflare blocking on
/// or off, checks write permissions, or requests Put It Back (`SecurityEventConnectionAPI`).
pub async fn post_blocking(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let body = members(&body);
    let action = params.get("action").cloned().unwrap_or_default();
    let connection_id = params.get("connectionId").cloned().unwrap_or_default();
    answered_with(
        &BLOCKING_CHECKS,
        &state,
        &headers,
        &params,
        |caller| async move {
            if !BLOCKING_ACTIONS.contains(&action.as_str()) {
                let excerpt: String = action.chars().take(40).collect();
                return Err(bad_data(format!(
                    "Blocking has no \"{excerpt}\": choose check, turn-on, turn-off or put-back."
                )));
            }
            let connection = caller.connection(&connection_id).await?;
            let now = Utc::now();
            match action.as_str() {
                "check" => {
                    let result = blocking_control::check(caller.runs, &connection, &body).await?;
                    Ok(json!({
                        "isReady": result.is_ready,
                        "checks": result.checks,
                    }))
                }
                "turn-on" => {
                    let result = blocking_control::turn_on(
                        caller.runs,
                        &connection,
                        &body,
                        caller.props,
                        now,
                    )
                    .await?;
                    Ok(json!({
                        "isOn": result.is_ready,
                        "checks": result.checks,
                    }))
                }
                "turn-off" => {
                    blocking_control::turn_off(caller.runs, &connection, &body, now).await?;
                    Ok(json!({ "isOn": false }))
                }
                _ => {
                    blocking_control::put_back(caller.runs, &connection, &body, now).await?;
                    Ok(json!({ "isOn": true }))
                }
            }
        },
    )
    .await
}

/// `POST /security-event-connection/:connectionId/run`: queues a test, a poll, a preview or an
/// import, and answers its run's id.
pub async fn post_run(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let asked: Value = serde_json::from_slice(&body).unwrap_or_default();
    let connection_id = params.get("connectionId").cloned().unwrap_or_default();
    answered(&state, &headers, &params, |caller| async move {
        let connection = caller.connection(&connection_id).await?;
        let options = RunOptions::read(&asked, Utc::now()).map_err(bad_data)?;
        let is_pushed = connection
            .provider
            .is_some_and(|provider| provider.definition().alerts_are_pushed());
        if is_pushed && options.run_type != RunType::Test {
            return Err(bad_data(PUSHED_ALERTS_NOTHING_TO_POLL));
        }
        let run_id = caller
            .runs
            .enqueue(RunRequest {
                project_id: caller.project_id,
                connection_id: connection.id,
                options,
                requested_by: caller
                    .props
                    .user_id
                    .as_deref()
                    .and_then(|id| Uuid::parse_str(id).ok()),
                is_scheduled: false,
            })
            .await
            .map_err(|error| bad_data(error.to_string()))?;
        Ok(json!({ "runId": run_id.to_string() }))
    })
    .await
}

/// `POST /security-event-connection/test`: `{ connectionId, config?, secrets?, alertingOnly? }`
/// tests a saved connection with the edit form's values over it, `{ provider, config, secrets,
/// alertingOnly? }` settings that were never saved. Nothing is kept but, for a saved connection
/// tested as it is, the test in its run history.
pub async fn post_test(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let body = members(&body);
    answered(&state, &headers, &params, |caller| async move {
        let named = Named::read(&caller, &body, true).await?;
        let report = caller
            .runs
            .test(
                caller.project_id,
                &named.settings,
                named.connection.as_ref(),
                named.is_as_stored,
            )
            .await;
        Ok(json!(report))
    })
    .await
}

/// `GET /security-event-connection/aws-role-setup`: whether connections to AWS may sign in as this
/// server, and what an IAM role they sign in to has to trust.
pub async fn get_aws_role_setup(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
) -> Response {
    answered(&state, &headers, &params, |caller| async move {
        Ok(json!(caller.runs.aws.role_setup(caller.project_id).await))
    })
    .await
}

/// `POST /security-event-connection/field-choices`: the choices of the settings whose choices are
/// the product's own (a Cloudflare token's accounts and zones), read with the credentials of the
/// same body as a test's.
pub async fn post_field_choices(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let body = members(&body);
    answered(&state, &headers, &params, |caller| async move {
        let settings = Named::read(&caller, &body, false).await?.settings;
        let choices = caller
            .runs
            .connector(settings.provider)
            .list_field_choices(&settings, REQUEST_TIMEOUT)
            .await
            .map_err(|error| bad_data(error.message()))?
            .ok_or_else(|| {
                bad_data(format!(
                    "{} has no settings to choose from its own lists.",
                    settings.provider.definition().title
                ))
            })?;
        Ok(json!({ "provider": settings.provider.as_str(), "choices": choices }))
    })
    .await
}

/// The settings a request names (`resolveSettings`): a saved connection's with the form's unsaved
/// values over them, or settings never saved.
struct Named {
    settings: ConnectorSettings,
    connection: Option<Connection>,
    /// Whether they are a saved connection's own.
    is_as_stored: bool,
}

impl Named {
    /// `is_whole` is false for a form still being filled in, whose credentials alone must be
    /// complete.
    async fn read(
        caller: &Caller<'_>,
        body: &Map<String, Value>,
        is_whole: bool,
    ) -> Result<Self, PlatformError> {
        // Refused as a save refuses it, never read as "not given": another selection than the one
        // on screen would be tested.
        let alerting_only = match body.get("alertingOnly") {
            None | Some(Value::Null) => None,
            Some(Value::Bool(alerting_only)) => Some(*alerting_only),
            Some(_) => return Err(bad_data("Alerting records only must be true or false.")),
        };
        let given =
            |key: &str, name: &str| parse_json_object(body.get(key), name).map_err(bad_data);
        let (connection, stored) = match body.get("connectionId") {
            None | Some(Value::Null) => (None, None),
            Some(id) => {
                let connection = caller.connection(id.as_str().unwrap_or("")).await?;
                let stored = connection.settings().map_err(bad_data)?;
                (Some(connection), Some(stored))
            }
        };
        let secrets = given("secrets", "Credentials")?;
        let settings = match &stored {
            None => ConnectorSettings {
                provider: definition_of(body.get("provider"))
                    .map_err(bad_data)?
                    .provider,
                config: given("config", "Configuration")?,
                secrets: secrets.clone(),
                alerting_only: alerting_only != Some(false),
                blocking: None,
            },
            // What a save would store: tested by another rule, settings could pass that cannot be
            // saved, or a cleared credential be reported as in use.
            Some(stored) => {
                let config = match body.get("config") {
                    None => stored.config.clone(),
                    Some(_) => given("config", "Configuration")?,
                };
                let definition = stored.provider.definition();
                ConnectorSettings {
                    provider: stored.provider,
                    secrets: merge_secrets(definition, &config, &stored.secrets, &secrets)
                        .map_err(bad_data)?,
                    config,
                    alerting_only: alerting_only.unwrap_or(stored.alerting_only),
                    blocking: stored.blocking.clone(),
                }
            }
        };
        let is_as_stored = stored
            .as_ref()
            .is_some_and(|stored| is_whole && is_as_stored(stored, &settings, &secrets));
        let settings = if is_whole {
            validate_settings(settings, &caller.runs.transport).await
        } else {
            validate_credentials(settings)
        }
        .map_err(bad_data)?;
        if let Some(stored) = &stored {
            check_saved_credentials(&stored.config, &settings, &secrets).map_err(bad_data)?;
        }
        Ok(Self {
            settings,
            connection,
            is_as_stored,
        })
    }
}

/// Whether a saved connection is tested with what it has (`overlaysStoredSettings`, the other way
/// round). Any credential given counts as another, even one equal to the stored: whether a test
/// was kept must not tell whether a guess was right.
fn is_as_stored(
    stored: &ConnectorSettings,
    tested: &ConnectorSettings,
    given_secrets: &Map<String, Value>,
) -> bool {
    values_of(&stored.config) == values_of(&tested.config)
        && given_secrets
            .values()
            .all(|value| value.as_str().is_some_and(str::is_empty))
        && stored.alerting_only == tested.alerting_only
}

/// Settings as they read, whatever shape they were sent in: trimmed, and an empty one the same as
/// none, as a form sends an optional setting it left empty.
fn values_of(config: &Map<String, Value>) -> BTreeMap<&str, String> {
    config
        .iter()
        .map(|(key, value)| {
            let text = match value {
                Value::Null => String::new(),
                Value::String(text) => text.trim().to_string(),
                other => other.to_string(),
            };
            (key.as_str(), text)
        })
        .filter(|(_, text)| !text.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_security_connectors::Provider;

    fn settings(config: Value, secrets: Value, alerting_only: bool) -> ConnectorSettings {
        ConnectorSettings {
            provider: Provider::OktaSystemLog,
            config: config.as_object().cloned().unwrap_or_default(),
            secrets: secrets.as_object().cloned().unwrap_or_default(),
            alerting_only,
            blocking: None,
        }
    }

    #[test]
    fn a_test_is_kept_only_for_a_connection_as_it_is() {
        let url = "https://acme.okta.com";
        let stored = settings(json!({ "orgUrl": url }), json!({ "apiToken": "t" }), true);
        for (config, secrets, alerting_only, is_kept) in [
            (json!({ "orgUrl": url }), json!({}), true, true),
            // As a form sends it: spaces around, an empty filter, an untouched credential.
            (
                json!({ "orgUrl": format!(" {url} "), "filter": "" }),
                json!({ "apiToken": "" }),
                true,
                true,
            ),
            (
                json!({ "orgUrl": url, "filter": "x" }),
                json!({}),
                true,
                false,
            ),
            (json!({ "orgUrl": url }), json!({}), false, false),
            // The stored credential itself: kept, the run history would say the guess was right.
            (
                json!({ "orgUrl": url }),
                json!({ "apiToken": "t" }),
                true,
                false,
            ),
            (
                json!({ "orgUrl": url }),
                json!({ "other": null }),
                true,
                false,
            ),
        ] {
            let tested = settings(config.clone(), json!({}), alerting_only);
            let given = secrets.as_object().cloned().unwrap_or_default();
            assert_eq!(
                is_as_stored(&stored, &tested, &given),
                is_kept,
                "{config} {secrets}"
            );
        }
    }
}
