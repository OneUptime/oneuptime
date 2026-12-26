//! Platform facade for security playbook containment, external product undo, and
//! cloud data store response steps.
//!
//! Keeps `ou-security-connectors` and cloud response dependencies inside
//! `ou-domain-platform` so `ou-domain-security` stays lightweight and shares the
//! exact same connection decryption, SSRF egress guard, and Data Security response
//! engine as the HTTP API routes.

use crate::data_security::response::service::{run as run_store_response, RunResponseInput};
use crate::security_connections::connection::Connection;
use chrono::Utc;
use ou_config::{should_block_private_addresses, EnvSource};
use ou_db_pg::PgService;
use ou_http_kit::outbound_user_agent;
use ou_security_connectors::containment::{act_on_targets, undo_target};
use ou_security_connectors::transport::GuardedTransport;
use ou_workers::ExecutorDeps;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

pub use crate::data_security::response::actions::{actions_for_kind, ResponseAction};
pub use crate::data_security::response::ResponseOutcome;
pub use ou_domain_core::cloud_savings::aws::AwsKeys;
pub use ou_domain_core::cloud_savings::clouds::Clouds;
pub use ou_security_connectors::containment::{
    ContainmentAction, ContainmentOutcomeState, ContainmentTargetOutcome, DefenderIsolationType,
};
pub use ou_security_connectors::transport::{HttpBody, HttpRequest, HttpResponse, TransportError};
pub use ou_security_connectors::ConnectorTransport;

/// Default egress-guarded HTTP transport for security product response actions,
/// matching `SecurityConnections::new`.
pub fn default_connector_transport(
    env: &EnvSource,
    billing_enabled: bool,
) -> Arc<dyn ConnectorTransport> {
    let mut warnings = Vec::new();
    let block_private = should_block_private_addresses(env, billing_enabled, &mut warnings);
    let user_agent = outbound_user_agent(&env.app_version());
    Arc::new(GuardedTransport::new(block_private, user_agent))
}

/// Runs a containment or undo playbook action on `values` through the project's
/// `SecurityEventConnection` (`SecurityPlaybookActions.contain` +
/// `SecurityPlaybookContainment.run`).
///
/// # Errors
///
/// Returns an error when the connection no longer exists in `project_id`, does
/// not match the action's provider, has invalid settings, or fails before
/// reaching individual targets (e.g. OAuth token acquisition).
#[allow(clippy::too_many_arguments)]
pub async fn run_containment_step(
    service: &PgService,
    env: &EnvSource,
    billing_enabled: bool,
    project_id: Uuid,
    connection_id: Uuid,
    action: ContainmentAction,
    values: &[String],
    isolation_type: DefenderIsolationType,
    case_number: &str,
    transport_override: Option<Arc<dyn ConnectorTransport>>,
) -> Result<HashMap<String, ContainmentTargetOutcome>, String> {
    let connection = Connection::read(service, connection_id)
        .await?
        .filter(|conn| conn.project_id == project_id)
        .ok_or_else(|| "The connection this step acts through no longer exists.".to_owned())?;
    let settings = connection.settings()?;
    let transport =
        transport_override.unwrap_or_else(|| default_connector_transport(env, billing_enabled));
    act_on_targets(
        action,
        &connection.name,
        &settings,
        values,
        isolation_type,
        case_number,
        transport,
    )
    .await
    .map_err(|error| error.to_string())
}

/// Releases one previously contained target in the external product through the
/// step's own connection (`SecurityPlaybookRunDecision.undoInProduct` +
/// `SecurityPlaybookContainment.undo`).
///
/// # Errors
///
/// Returns a user-facing refusal matching Node's exact messages when the action
/// has no undo, the connection no longer exists, the product refuses the release,
/// or the target was not found / failed in the product.
#[allow(clippy::too_many_arguments)]
pub async fn undo_containment_target(
    service: &PgService,
    env: &EnvSource,
    billing_enabled: bool,
    project_id: Uuid,
    connection_id: Option<Uuid>,
    action: ContainmentAction,
    value: &str,
    case_number: &str,
    transport_override: Option<Arc<dyn ConnectorTransport>>,
) -> Result<ContainmentTargetOutcome, String> {
    let undo = action.undo_action().ok_or_else(|| {
        format!(
            "Nothing undoes \"{}\": what it did cannot be taken back.",
            action.title()
        )
    })?;
    let Some(connection_id) = connection_id else {
        return Err(
            "The connection this step acted through no longer exists. Release it in the product itself."
                .to_owned(),
        );
    };
    let connection = Connection::read(service, connection_id)
        .await
        .map_err(|error| {
            let reason = error.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
            format!(
                "{} did not work for {value}: {reason}. Try again, or release it in the product itself.",
                undo.title()
            )
        })?
        .filter(|conn| conn.project_id == project_id)
        .ok_or_else(|| {
            "The connection this step acted through no longer exists. Release it in the product itself."
                .to_owned()
        })?;
    let settings = connection.settings().map_err(|error| {
        let reason = error.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
        format!(
            "{} did not work for {value}: {reason}. Try again, or release it in the product itself.",
            undo.title()
        )
    })?;
    let transport =
        transport_override.unwrap_or_else(|| default_connector_transport(env, billing_enabled));
    let outcome = undo_target(
        action,
        &connection.name,
        &settings,
        value,
        case_number,
        transport,
    )
    .await
    .map_err(|error| {
        let msg = error.to_string();
        let reason = msg.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
        format!(
            "{} did not work for {value}: {reason}. Try again, or release it in the product itself.",
            undo.title()
        )
    })?;
    if !matches!(
        outcome.state,
        ContainmentOutcomeState::Done | ContainmentOutcomeState::AlreadyDone
    ) {
        return Err(format!(
            "{} did not work for {value}: {}.",
            undo.title(),
            outcome.detail
        ));
    }
    Ok(outcome)
}

/// Runs one Data Security cloud response action (`BlockPublicAccess` or
/// `RevokeSharing`) on a `DataStore` for a playbook step
/// (`SecurityPlaybookDataStoreResponse.run` -> `DataSecurityResponse.run`).
///
/// # Errors
///
/// Returns the Data Security response refusal or cloud API error text.
pub async fn run_data_store_response(
    deps: &ExecutorDeps,
    clouds_override: Option<&Clouds>,
    project_id: Uuid,
    data_store_id: Uuid,
    action: ResponseAction,
) -> Result<ResponseOutcome, String> {
    let default_clouds;
    let clouds: &Clouds = match clouds_override {
        Some(clouds) => clouds,
        None => {
            let cache = Arc::clone(&deps.cache);
            default_clouds = Clouds::new(Arc::clone(&deps.env), Some(cache))?;
            &default_clouds
        }
    };
    let previous_secret = deps.env.previous_encryption_secret();
    run_store_response(RunResponseInput {
        pool: &deps.pool,
        service: &deps.service,
        clouds,
        encryption_secret: deps.service.encryption_secret(),
        previous_encryption_secret: previous_secret.as_deref(),
        project_id,
        data_store_id,
        action,
        user_id: None,
        data_security_issue_id: None,
        now: Utc::now(),
    })
    .await
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn default_connector_transport_blocks_private_addresses_when_billing_enabled_even_if_env_false(
    ) {
        let cloud_env = EnvSource::from_pairs([
            ("BILLING_ENABLED", "true"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]);
        let cloud = default_connector_transport(&cloud_env, true);
        for url in ["http://10.0.0.1/", "http://192.168.1.10/"] {
            assert!(
                cloud.assert_url_allowed(url).await.is_err(),
                "cloud default_connector_transport must block {url}"
            );
        }

        let self_hosted_env = EnvSource::from_pairs([
            ("BILLING_ENABLED", "false"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]);
        let self_hosted = default_connector_transport(&self_hosted_env, false);
        for url in ["http://10.0.0.1/", "http://192.168.1.10/"] {
            assert!(
                self_hosted.assert_url_allowed(url).await.is_ok(),
                "self-hosted default_connector_transport must allow {url}"
            );
        }
    }
}
