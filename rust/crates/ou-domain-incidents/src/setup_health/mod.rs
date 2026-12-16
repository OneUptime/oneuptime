//! Setup Health (`SetupHealthAPI`, `SetupHealthService`, #6812): what in a project stops
//! people from being told when something breaks, or is worth fixing - the Setup health page,
//! its count on Home, and the line at the top of a record's page.
//!
//! - `GET /setup-health[?refresh=true]`: the caller's findings, the dismissed ones apart.
//! - `GET /setup-health/summary`: their counts.
//! - `GET /setup-health/record?kind=&id=[&refresh=true]`: the open findings about a record.
//!
//! A project's findings are worked out from its records ([`facts`]) by Node's rules
//! ([`model`]), kept a minute and shared by whoever asks meanwhile ([`service`]). The checks of
//! whom a monitor's incidents and alerts page, of whether the people on-call policies page can
//! be paged, and of a server's email failure when the email settings come from the server's
//! environment are not worked out here yet: an answer they would change is refused
//! ([`NOT_SERVED_CHAINS`], [`NOT_SERVED_RESPONDERS`], [`NOT_SERVED_SERVER_EMAIL`]) rather than
//! given without them, which would say that nothing is wrong where something may be.

mod facts;
pub mod model;
pub mod schedule;
mod service;

pub use service::{ProjectFindings, SetupHealthHub};

use crate::incidents_api::is_uuid_text;
use crate::state::{
    assert_authenticated_project_member, authenticate_http, json_no_cache, DomainError,
    IncidentsDomainState,
};
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use model::{RecordKind, RECORD_KINDS_WITH_A_PAGE};
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// What an answer is refused with while a monitor's incidents or alerts would page somebody:
/// whom they page, and why it fails, is not worked out here yet.
pub const NOT_SERVED_CHAINS: &str = "Checking whom your monitors' incidents and alerts would page is not served by this OneUptime server yet. Setup Health answers nothing rather than leave those checks out.";

/// What an answer is refused with while on-call policies page people: whether they can be
/// paged (`OnCallReadinessService`) is not worked out here yet.
pub const NOT_SERVED_RESPONDERS: &str = "Checking whether the people on your on-call policies can be paged is not served by this OneUptime server yet. Setup Health answers nothing rather than leave those checks out.";

/// What an answer is refused with while the server's email has a failure recorded and its
/// settings come from its environment (`GLOBAL_EMAIL_*`): whether the failure is about the
/// settings it sends with now is not worked out here yet.
pub const NOT_SERVED_SERVER_EMAIL: &str = "Checking whether this server can send email is not served by this OneUptime server yet. Setup Health answers nothing rather than leave that check out.";

/// What Setup Health reads of the server it runs on, set when the server starts
/// ([`SetupHealthHub::configure`]).
#[derive(Clone, Default)]
pub struct SetupHealthSettings {
    /// OneUptime Cloud (`IsBillingEnabled`): a project's balance is read, the server's email
    /// is not.
    pub is_billing_enabled: bool,
    /// Whether the server orders free certificates for custom domains
    /// (`issuesFreeCustomDomainCertificates`).
    pub issues_free_custom_domain_certificates: bool,
    /// The release the server runs (`AppVersion`).
    pub app_version: Option<String>,
    /// The server's environment: its email settings, when they are set there.
    pub env: EnvSource,
    /// The cache failed certificate orders are kept in.
    pub cache: Option<Arc<dyn CacheBackend>>,
}

impl fmt::Debug for SetupHealthSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SetupHealthSettings")
            .field("is_billing_enabled", &self.is_billing_enabled)
            .field(
                "issues_free_custom_domain_certificates",
                &self.issues_free_custom_domain_certificates,
            )
            .field("app_version", &self.app_version)
            .field("has_cache", &self.cache.is_some())
            .finish_non_exhaustive()
    }
}

/// Setup Health's routes, under `/api`.
pub fn router() -> Router<Arc<IncidentsDomainState>> {
    Router::new()
        .route("/setup-health", get(setup_health))
        .route("/setup-health/summary", get(setup_health_summary))
        .route("/setup-health/record", get(setup_health_record))
}

/// The signed-in member's project (`getDatabaseCommonInteractionProps`, then
/// `assertAuthenticatedProjectMember`), and what they may do in it.
async fn member_of_project(
    state: &IncidentsDomainState,
    headers: &HeaderMap,
) -> Result<(Uuid, ou_db_pg::InteractionProps), DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let project = Uuid::parse_str(&project_id).map_err(|_| {
        DomainError::BadData(
            "Setup Health can't check a project whose id is not valid.".to_string(),
        )
    })?;
    Ok((project, props))
}

/// Whether the caller asks for the findings to be worked out again now (`isRefreshRequested`).
fn is_refresh_requested(query: &HashMap<String, String>) -> bool {
    query.get("refresh").is_some_and(|raw| {
        let normalized = raw.trim().to_lowercase();
        normalized == "true" || normalized == "1"
    })
}

/// The record a record's page asks about (`readSetupHealthRecordQuery`).
fn read_record_query(query: &HashMap<String, String>) -> Result<(RecordKind, String), DomainError> {
    let kind = query
        .get("kind")
        .map(|kind| kind.trim())
        .unwrap_or_default();
    let id = query.get("id").map(|id| id.trim()).unwrap_or_default();
    let Some(kind) = RecordKind::parse(kind).filter(|kind| RECORD_KINDS_WITH_A_PAGE.contains(kind))
    else {
        let kinds: Vec<&str> = RECORD_KINDS_WITH_A_PAGE
            .iter()
            .map(|kind| kind.as_str())
            .collect();
        return Err(DomainError::BadData(format!(
            "Setup Health can't check a record of that kind. Send kind as one of {}.",
            kinds.join(", ")
        )));
    };
    if !is_uuid_text(id) {
        return Err(DomainError::BadData(
            "Setup Health can't check that record, because its id is not valid. Send the id of the record whose page is open.".to_string(),
        ));
    }
    Ok((kind, id.to_string()))
}

async fn setup_health(
    State(state): State<Arc<IncidentsDomainState>>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let (project, props) = member_of_project(&state, &headers).await?;
    let answer =
        service::answer_for_caller(&state, project, &props, is_refresh_requested(&query)).await?;
    Ok(json_no_cache(&answer))
}

async fn setup_health_summary(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let (project, props) = member_of_project(&state, &headers).await?;
    let answer = service::answer_for_caller(&state, project, &props, false).await?;
    Ok(json_no_cache(&model::Summary {
        counts: answer.counts,
        checked_at: answer.checked_at,
    }))
}

async fn setup_health_record(
    State(state): State<Arc<IncidentsDomainState>>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let (project, props) = member_of_project(&state, &headers).await?;
    let (kind, id) = read_record_query(&query)?;
    let answer = service::answer_for_record(
        &state,
        project,
        &props,
        kind,
        &id,
        is_refresh_requested(&query),
    )
    .await?;
    Ok(json_no_cache(&answer))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn refresh_is_asked_with_true_or_1() {
        assert!(is_refresh_requested(&query(&[("refresh", " TRUE ")])));
        assert!(is_refresh_requested(&query(&[("refresh", "1")])));
        assert!(!is_refresh_requested(&query(&[("refresh", "yes")])));
        assert!(!is_refresh_requested(&query(&[])));
    }

    #[test]
    fn a_record_is_asked_by_a_kind_with_a_page_and_its_id_as_sent() {
        let id = "3F2504E0-4F89-11D3-9A0C-0305E82C3301";
        assert_eq!(
            read_record_query(&query(&[("kind", " Monitor "), ("id", id)])),
            Ok((RecordKind::Monitor, id.to_string()))
        );
        assert_eq!(
            read_record_query(&query(&[("kind", "User"), ("id", id)])),
            Err(DomainError::BadData(
                "Setup Health can't check a record of that kind. Send kind as one of Monitor, OnCallDutyPolicy, OnCallDutyPolicySchedule, StatusPage, TelemetryIngestionKey.".to_string()
            ))
        );
        assert_eq!(
            read_record_query(&query(&[("kind", "Monitor"), ("id", "nope")])),
            Err(DomainError::BadData(
                "Setup Health can't check that record, because its id is not valid. Send the id of the record whose page is open.".to_string()
            ))
        );
    }
}
