//! `POST /security-event-destination/test` (`SecurityEventDestinationAPI.ts`): one test event sent
//! to the SIEM, so a person setting a destination up sees it arrive before anything real is sent.
//!
//! The body is either `{ destinationId, config?, secrets? }` - a saved destination, with the edit
//! form's unsaved values over it by the rule a save applies (a credential's value replaces the
//! stored one, `""` or none keeps it, `null` takes it away) - or `{ provider, config, secrets }`,
//! settings never saved, so the create form can test before storing anything. Whoever may change
//! a destination may test it; its stored credentials are read here and never returned. Nothing is
//! kept.

use super::catalog::{
    definition_of, merge_destination_secrets, validate_destination_settings, validate_settings_of,
};
use super::settings_of_row;
use super::siems::{send_test_event, DestinationSettings};
use crate::caller::RequestHeaders;
use crate::caller_guard::{
    first_refusal, Check, Envelope, Model, Permissions, NOT_AUTHORIZED_FOR_PROJECT,
};
use crate::security_connections::routes::target_config_changed;
use crate::security_connections::SecurityConnections;
use crate::security_data_hooks::common::{id_of, select, table};
use crate::state::PlatformDomainState;
use crate::PlatformError;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{DatabaseRequestType, InteractionProps};
use ou_security_connectors::settings::parse_json_object;
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// What the route asks of its caller: the same as editing a destination.
static CHECKS: [Check; 4] = [
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Member,
    Check::Permitted(
        Permissions::Of(
            Model::Table("SecurityEventDestination"),
            DatabaseRequestType::Update,
        ),
        "Testing a destination takes Security Admin, or Project Owner or Project Admin.",
    ),
];

/// What a test the SIEM took is answered with.
pub const TEST_EVENT_SENT: &str =
    "A test event was sent. It shows in your SIEM within a few minutes.";

/// The product name a test event names when the installation sets none.
const DEFAULT_PRODUCT_NAME: &str = "OneUptime";

fn bad_data(message: impl Into<String>) -> PlatformError {
    PlatformError::Thrown {
        code: ExceptionCode::BadDataException,
        message: message.into(),
    }
}

/// The request's members; anything but an object reads as none.
fn members(body: &Bytes) -> Map<String, Value> {
    match serde_json::from_slice(body) {
        Ok(Value::Object(members)) => members,
        _ => Map::new(),
    }
}

/// `POST /security-event-destination/test`: `{ isSuccessful, message }`, the SIEM's own words
/// for why it did not take the event when it did not.
pub async fn post_test(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        &CHECKS,
        Envelope::Thrown,
        &state,
        &headers,
        &no_params,
        &Value::Null,
    )
    .await
    {
        return refused;
    }
    match test(&state, &headers, &members(&body)).await {
        Ok(answer) => Json(answer).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn test(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    body: &Map<String, Value>,
) -> Result<Value, PlatformError> {
    let props = headers.props()?;
    let project_id = props
        .normalized_tenant_id()
        .and_then(|id| Uuid::parse_str(&id).ok())
        .ok_or_else(|| bad_data("Project ID is required"))?;
    let destinations = state
        .security_connections
        .as_deref()
        .ok_or_else(|| bad_data("This server has no database to read destinations from."))?;
    let settings = settings_to_test(destinations, props, project_id, body).await?;
    let product_name = destinations
        .deps
        .branding
        .product_name()
        .await
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_PRODUCT_NAME.to_string());
    Ok(
        match send_test_event(destinations.destinations(), &settings, &product_name).await {
            Ok(()) => json!({ "isSuccessful": true, "message": TEST_EVENT_SENT }),
            Err(message) => json!({ "isSuccessful": false, "message": message }),
        },
    )
}

/// The settings to test (`readSettingsToTest`): a saved destination's with the form's values over
/// them, or settings never saved, checked as a save checks them.
async fn settings_to_test(
    destinations: &SecurityConnections,
    props: &InteractionProps,
    project_id: Uuid,
    body: &Map<String, Value>,
) -> Result<DestinationSettings, PlatformError> {
    let given = |key: &str, name: &str| parse_json_object(body.get(key), name).map_err(bad_data);
    let destination_id = match body.get("destinationId") {
        None | Some(Value::Null) => {
            return validate_destination_settings(
                body.get("provider"),
                given("config", "Configuration")?,
                given("secrets", "Credentials")?,
                true,
            )
            .map_err(bad_data);
        }
        Some(Value::String(id)) => id.clone(),
        Some(other) => other.to_string(),
    };
    let destination_id = Uuid::parse_str(&destination_id)
        .ok()
        .filter(|_| destination_id.len() == 36)
        .ok_or_else(|| bad_data("A valid destination ID is required."))?;
    // Read as the caller first, so a destination of another project is never found.
    let service = &destinations.deps.service;
    let visible = service
        .find_one_by_id(
            table("SecurityEventDestination")
                .map_err(crate::dashboards_integrations::map_db_error)?,
            destination_id,
            Some(&select(&["_id", "projectId"])),
            props,
        )
        .await
        .map_err(crate::dashboards_integrations::map_db_error)?
        .and_then(|row| id_of(&row, "projectId"))
        .and_then(|project| Uuid::parse_str(&project).ok());
    if visible != Some(project_id) {
        return Err(PlatformError::Thrown {
            code: ExceptionCode::NotAuthorizedException,
            message: NOT_AUTHORIZED_FOR_PROJECT.to_string(),
        });
    }
    let stored_row = sqlx::query(
        r#"SELECT "provider", "config", "secrets" FROM "SecurityEventDestination"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(destination_id)
    .fetch_optional(&destinations.deps.pool)
    .await
    .map_err(|error| PlatformError::Internal(error.to_string()))?
    .filter(|row| {
        sqlx::Row::try_get::<Option<String>, _>(row, "provider")
            .ok()
            .flatten()
            .is_some_and(|provider| !provider.is_empty())
    })
    .ok_or_else(|| bad_data("The destination no longer exists."))?;
    let stored = settings_of_row(&destinations.deps, &stored_row).map_err(bad_data)?;
    let config = match body.get("config") {
        None | Some(Value::Null) => stored.config.clone(),
        Some(_) => given("config", "Configuration")?,
    };
    let definition = definition_of(stored.siem);
    // A4-T5-05 (`#16527` parity): drop stored write-only secrets whenever the caller overrides
    // any target endpoint/host/region/cloud/tenant config key relative to the saved destination.
    let empty_secrets = Map::new();
    let base_secrets = if target_config_changed(definition.config_fields, &stored.config, &config) {
        &empty_secrets
    } else {
        &stored.secrets
    };
    let secrets =
        merge_destination_secrets(&definition, base_secrets, &given("secrets", "Credentials")?)
            .map_err(bad_data)?;
    validate_settings_of(&definition, config, secrets, true).map_err(bad_data)
}
