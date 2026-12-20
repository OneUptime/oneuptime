//! DataSourceAPI test/query handlers, automatic protections, and Data Observability / Data Security unserved definitions.

use super::*;
use crate::custom_domain_readiness::no_cache_json;
use crate::dashboards_integrations::dashboard_pg_service;
use crate::security_protected_addresses::ProtectedAddressGroup;
use crate::state::{DataSourceQueryRequest, DataSourceRecord, PlatformDomainState};
use crate::telemetry_reads::service_filter_of;
use crate::unserved::{first_refusal, Check, Holding, Model, Permissions, Unserved};
use crate::{assert_authenticated_project_member, PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_analytics_api::AnalyticsApiError;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::trial_features::{assert_may_use, TrialHeldBackFeature};
use ou_db_pg::{find_table, DatabaseRequestType};
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// DataObservabilityAPI & DataSecurityAPI Handlers
// ============================================================================

// ============================================================================
// DataSourceAPI (100,000-char query cap & <=100 serviceIds / seriesLabels)
// ============================================================================

/// The built-in data source: the project's own metrics (`PROJECT_METRICS_DATA_SOURCE_ID`).
const PROJECT_METRICS_DATA_SOURCE_IDS: [&str; 2] = ["oneuptime-metrics", "project-metrics"];

/// What a caller is told of a data source they may not read, and of one there is none of.
const DATA_SOURCE_NOT_FOUND: &str = "Data source not found, or you do not have access to it.";

/// What a caller who may not read metrics is told (`PROJECT_METRICS_NOT_ALLOWED_MESSAGE`).
const PROJECT_METRICS_NOT_ALLOWED: &str = "You do not have permission to read this project's metrics. Ask a Project Owner or Project Admin for a role that reads telemetry.";

/// The data source a request names, with its credentials, once the caller's own
/// permissions, its labels included, have read it (`DataSourceAPI.getAccessibleDataSource`).
async fn accessible_data_source(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    project_id: &str,
    data_source_id: Option<&Value>,
) -> Result<DataSourceRecord, PlatformError> {
    let bad_data = |message: &str| PlatformError::Thrown {
        code: ExceptionCode::BadDataException,
        message: message.to_string(),
    };
    let id = data_source_id
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| bad_data("dataSourceId is required"))?;
    let id = Uuid::parse_str(id).map_err(|_| bad_data(DATA_SOURCE_NOT_FOUND))?;
    let is_readable = match (state.store.pg_pool(), find_table("DataSource")) {
        (Some(pool), Some(table)) => {
            let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
            dashboard_pg_service(pool, state)
                .find_one_by_id(table, id, Some(&select), headers.props()?)
                .await
                .map_err(|refused| PlatformError::Thrown {
                    code: refused.exception_code(),
                    message: refused.to_string(),
                })?
                .is_some()
        }
        _ => headers
            .principal()
            .is_some_and(|caller| caller.may("DataSource", DatabaseRequestType::Read)),
    };
    if !is_readable {
        return Err(bad_data(DATA_SOURCE_NOT_FOUND));
    }
    let source = state
        .store
        .get_data_source(project_id, &id.to_string())
        .await?
        .ok_or_else(|| bad_data(DATA_SOURCE_NOT_FOUND))?;
    // Testing or querying a data source connects to its host: held back from
    // a trial without a card (`ou_db_pg::trial_features`), for sources saved
    // before that was asked too. The project's own metrics, answered without
    // connecting anywhere, never come here.
    assert_may_use(
        state.trial_gate.as_ref(),
        Some(project_id),
        TrialHeldBackFeature::DataSources,
        headers.props()?,
    )
    .await
    .map_err(|refused| PlatformError::Thrown {
        code: refused.exception_code(),
        message: refused.to_string(),
    })?;
    Ok(source)
}

/// The services of the project's metrics the caller may read, of those the request names.
async fn readable_metric_services(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    requested: Option<&[String]>,
) -> Result<TelemetryServiceFilter, PlatformError> {
    service_filter_of(
        state.store.pg_pool(),
        headers.props()?,
        "MetricItemV3",
        requested,
    )
    .await
    .map_err(|refused| PlatformError::Thrown {
        code: refused.exception_code(),
        message: match refused {
            AnalyticsApiError::NotAuthorized(_) => PROJECT_METRICS_NOT_ALLOWED.to_string(),
            other => other.to_string(),
        },
    })
}

pub(super) async fn data_source_test(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    state.assert_product_is_on(ProductKey::Dashboards).await?;
    let source =
        accessible_data_source(&state, &headers, &project_id, body.get("dataSourceId")).await?;

    match state.data_source_executor.test_connection(&source).await {
        Ok(()) => Ok(Json(json!({
            "ok": true,
            "message": "Connection successful."
        }))),
        Err(msg) => Ok(Json(json!({
            "ok": false,
            "message": msg
        }))),
    }
}

pub(super) async fn data_source_query(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;

    let query = body.get("query").and_then(Value::as_str).unwrap_or("");
    if query.trim().is_empty() {
        return Err(PlatformError::BadData("query is required".to_string()));
    }
    if query.chars().count() > DATA_SOURCE_MAX_QUERY_LENGTH {
        return Err(PlatformError::BadData("query is too long".to_string()));
    }

    let result_kind = match body.get("resultKind").and_then(Value::as_str) {
        Some("Table") => "Table",
        _ => "TimeSeries",
    };

    let start_str = body
        .get("startDate")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            PlatformError::BadData(
                "A valid startDate and endDate are required (startDate must be before endDate)."
                    .to_string(),
            )
        })?;
    let end_str = body.get("endDate").and_then(Value::as_str).ok_or_else(|| {
        PlatformError::BadData(
            "A valid startDate and endDate are required (startDate must be before endDate)."
                .to_string(),
        )
    })?;

    let start_date = DateTime::parse_from_rfc3339(start_str)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|_| {
            PlatformError::BadData(
                "A valid startDate and endDate are required (startDate must be before endDate)."
                    .to_string(),
            )
        })?;
    let end_date = DateTime::parse_from_rfc3339(end_str)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|_| {
            PlatformError::BadData(
                "A valid startDate and endDate are required (startDate must be before endDate)."
                    .to_string(),
            )
        })?;
    if start_date >= end_date {
        return Err(PlatformError::BadData(
            "A valid startDate and endDate are required (startDate must be before endDate)."
                .to_string(),
        ));
    }

    let step_in_seconds = body
        .get("stepInSeconds")
        .and_then(Value::as_f64)
        .filter(|s| s.is_finite() && *s > 0.0)
        .map(|s| (s.floor() as u64).max(1));

    let service_ids = validate_narrowing_service_ids(body.get("serviceIds"))?;
    let series_labels = validate_narrowing_series_labels(body.get("seriesLabels"))?;

    let data_source_id = body.get("dataSourceId");
    let is_project_metrics = data_source_id
        .and_then(Value::as_str)
        .is_some_and(|id| PROJECT_METRICS_DATA_SOURCE_IDS.contains(&id));
    let (source, services) = if is_project_metrics {
        let services = readable_metric_services(&state, &headers, service_ids.as_deref()).await?;
        (None, services)
    } else {
        let source = accessible_data_source(&state, &headers, &project_id, data_source_id).await?;
        (Some(source), TelemetryServiceFilter::default())
    };

    let result = state
        .data_source_executor
        .execute_query(DataSourceQueryRequest {
            project_id: &project_id,
            source: source.as_ref(),
            query,
            result_kind,
            start_date,
            end_date,
            step_in_seconds,
            service_ids: services.service_ids.as_deref(),
            excluded_service_ids: services.excluded_service_ids.as_deref(),
            series_labels: series_labels.as_ref(),
        })
        .await
        .map_err(PlatformError::BadData)?;

    Ok(Json(json!({
        "resultKind": result.result_kind,
        "result": result.result,
    })))
}

// ============================================================================
// Routes Not Served Yet: Node's Refusals of the Caller, Then This Server's
// ============================================================================

/// A security event read: `new SecurityEvent().getReadPermissions()`.
pub(crate) const SECURITY_EVENT_READ: Permissions = Permissions::Of(
    Model::Analytics("SecurityEventItemV1"),
    DatabaseRequestType::Read,
);

/// What the security event reads refuse a caller who may not read them with.
const READ_EVENTS_REFUSED: &str =
    "Reading security events takes a Security role, or Project Owner or Project Admin.";

/// A signed-in member of the project who may read security events.
pub(crate) const SECURITY_EVENT_READER: &[Check] = &[
    Check::SignedIn,
    Check::Member,
    Check::Permitted(SECURITY_EVENT_READ, READ_EVENTS_REFUSED),
];

/// `SecurityCaseAPI`'s `/incident-security`, in Node's order and words
/// ([`crate::security_incident_security`]); only a server without the database to read it from
/// answers that it does not serve it.
pub(crate) static INCIDENT_SECURITY: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::Member,
        Check::CanRead(
            "SecurityCase",
            "Reading security cases takes a Security role, or Project Owner or Project Admin.",
        ),
    ],
    "Reading an incident's security cases is not served by this OneUptime server yet.",
);

/// `SecurityProtectedEntityAPI`'s `/automatic`.
static AUTOMATIC_PROTECTIONS: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::SecurityEvents),
        Check::Principal,
        Check::CanRead(
            "SecurityProtectedEntity",
            "Reading what OneUptime protects takes a role that can read Protected Entities.",
        ),
    ],
    "Reading what OneUptime protects is not served by this OneUptime server yet.",
);

/// `SecurityProtectedEntityAPI`'s `/security-protected-entity/automatic`: what OneUptime protects
/// of the project by itself, source by source, read as the caller reads
/// (`SecurityProtectedAddresses.listAutomaticProtections`): a kind of record they may not read is
/// listed as not read. Asks what Node's route asks first; a store that reads none of it answers
/// that it is not served.
pub(super) async fn automatic_protections(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        AUTOMATIC_PROTECTIONS.checks,
        AUTOMATIC_PROTECTIONS.envelope,
        &state,
        &headers,
        &no_params,
        &body,
    )
    .await
    {
        return refused;
    }
    let props = match headers.props() {
        Ok(props) => props.clone(),
        Err(refused) => return refused.into_response(),
    };
    let project_id = props.normalized_tenant_id().unwrap_or_default();
    match state
        .store
        .list_automatic_protections(&project_id, &props)
        .await
    {
        Ok(Some(groups)) => no_cache_json(json!({
            "groups": groups
                .iter()
                .map(ProtectedAddressGroup::to_json)
                .collect::<Vec<_>>(),
        })),
        Ok(None) => {
            AUTOMATIC_PROTECTIONS
                .answer_with_state(&state, &headers, &no_params, &body)
                .await
        }
        Err(error) => error.into_response(),
    }
}

// ---- Data Observability ----------------------------------------------------

/// What Data Observability's routes are refused with here.
pub const DATA_OBSERVABILITY_NOT_SERVED: &str =
    "Data Observability is not served by this OneUptime server yet.";

/// What the data product badge is refused with here.
pub const DATA_PRODUCT_BADGE_NOT_SERVED: &str =
    "Data product badges are not served by this OneUptime server yet.";

/// `DATA_OBSERVABILITY_READ_PERMISSIONS`.
const DATA_OBSERVABILITY_READ: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "TelemetryAdmin",
    "TelemetryMember",
    "TelemetryViewer",
    "ReadDataAsset",
    "DataObservabilityAdmin",
    "DataObservabilityMember",
    "DataObservabilityViewer",
];

/// `DATA_OBSERVABILITY_OPERATE_PERMISSIONS`.
const DATA_OBSERVABILITY_OPERATE: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "TelemetryAdmin",
    "TelemetryMember",
    "EditDataAsset",
    "DataObservabilityAdmin",
    "DataObservabilityMember",
];

/// `DATA_OBSERVABILITY_CONNECT_PERMISSIONS`.
pub(crate) const DATA_OBSERVABILITY_CONNECT: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "TelemetryAdmin",
    "CreateDataAsset",
    "DataObservabilityAdmin",
];

/// What Data Observability refuses a caller without the role with.
pub(crate) const DATA_OBSERVABILITY_REFUSED: &str =
    "You do not have permission to do this in Data Observability.";

/// A Data Observability read: a signed-in member who may read it.
pub(crate) const DO_READ: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::Member,
        Check::Permitted(
            Permissions::Listed(DATA_OBSERVABILITY_READ),
            DATA_OBSERVABILITY_REFUSED,
        ),
    ],
    DATA_OBSERVABILITY_NOT_SERVED,
);

/// A Data Observability read the project's API keys may make too
/// (`allowsApiKey`): what a build in CI signs in with.
pub(crate) const DO_READ_BY_KEY: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::Principal,
        Check::Permitted(
            Permissions::Listed(DATA_OBSERVABILITY_READ),
            DATA_OBSERVABILITY_REFUSED,
        ),
    ],
    DATA_OBSERVABILITY_NOT_SERVED,
);

/// A Data Observability action.
pub(crate) const DO_OPERATE: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::DataObservability),
        Check::Member,
        Check::Permitted(
            Permissions::Listed(DATA_OBSERVABILITY_OPERATE),
            DATA_OBSERVABILITY_REFUSED,
        ),
    ],
    DATA_OBSERVABILITY_NOT_SERVED,
);

/// A Data Observability action the project's API keys may take too.
pub(crate) const DO_OPERATE_BY_KEY: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::DataObservability),
        Check::Principal,
        Check::Permitted(
            Permissions::Listed(DATA_OBSERVABILITY_OPERATE),
            DATA_OBSERVABILITY_REFUSED,
        ),
    ],
    DATA_OBSERVABILITY_NOT_SERVED,
);

/// A change of what Data Observability connects to.
pub(crate) const DO_CONNECT: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::DataObservability),
        Check::Member,
        Check::Permitted(
            Permissions::Listed(DATA_OBSERVABILITY_CONNECT),
            DATA_OBSERVABILITY_REFUSED,
        ),
    ],
    DATA_OBSERVABILITY_NOT_SERVED,
);

// ---- Data Security ----------------------------------------------------------

/// What Data Security's routes are refused with here.
pub const DATA_SECURITY_NOT_SERVED: &str =
    "Data Security is not served by this OneUptime server yet.";

/// What Data Security refuses a caller without the role with.
const DATA_SECURITY_REFUSED: &str = "You do not have permission to do this in Data Security.";

/// A Data Security read route: left on while Data Security is off (as Node's
/// `permissions === READ_PERMISSIONS` does).
macro_rules! data_security_read_route {
    ($($permission:literal),+ $(,)?) => {
        Unserved::thrown(
            &[
                Check::SignedIn,
                Check::Member,
                Check::Permitted(
                    Permissions::Listed(&[$($permission),+]),
                    DATA_SECURITY_REFUSED,
                ),
            ],
            DATA_SECURITY_NOT_SERVED,
        )
    };
}

/// A Data Security route: a signed-in member who holds one of `$list`,
/// refused while Data Security is switched off on the server.
macro_rules! data_security_route {
    ($($permission:literal),+ $(,)?) => {
        Unserved::thrown(
            &[
                Check::SignedIn,
                Check::ProductOn(ProductKey::DataSecurity),
                Check::Member,
                Check::Permitted(
                    Permissions::Listed(&[$($permission),+]),
                    DATA_SECURITY_REFUSED,
                ),
            ],
            DATA_SECURITY_NOT_SERVED,
        )
    };
}

/// `DATA_SECURITY_READ_PERMISSIONS`: who reads the stores.
pub(crate) const DS_READ: Unserved = data_security_read_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "SecurityViewer",
    "ReadDataStore",
);

/// `DATA_SECURITY_OPERATE_PERMISSIONS`: who changes the stores.
pub(crate) const DS_OPERATE: Unserved = data_security_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "EditDataStore",
);

/// `EXPLAIN_ISSUE_PERMISSIONS`: who reads the issues.
pub(crate) const DS_READ_ISSUES: Unserved = data_security_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "SecurityViewer",
    "ReadDataSecurityIssue",
);

/// `DATA_SECURITY_ISSUE_PERMISSIONS`: who works the issues.
pub(crate) const DS_WORK_ISSUES: Unserved = data_security_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "EditDataSecurityIssue",
);

/// `DATA_SECURITY_SCRUB_PERMISSIONS`: who may scrub a finding's data.
pub(crate) const DS_SCRUB: Unserved = data_security_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "CreateProjectLogScrubRule",
    "CreateProjectTraceScrubRule",
    "CreateProjectMetricPipelineRule",
);

/// `DROP_METRIC_PERMISSIONS`.
pub(crate) const DS_DROP_METRIC: Unserved = data_security_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "CreateProjectMetricPipelineRule",
);

/// `OCCURRENCE_PERMISSIONS`.
pub(crate) const DS_OCCURRENCES: Unserved = data_security_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "ReadDataStoreFinding",
);

/// `APPLY_TO_SIMILAR_PERMISSIONS`.
pub(crate) const DS_SIMILAR: Unserved = data_security_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "EditDataStoreFinding",
);

/// `AI_PROPOSAL_PERMISSIONS`.
pub(crate) const DS_AI_PROPOSAL: Unserved = data_security_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "SecurityViewer",
    "ReadDataSecurityAiProposal",
);

/// `fix-with-ai` on a Data Security issue: starts a task in Code too.
pub(crate) const DS_FIX_WITH_AI: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::DataSecurity),
        Check::ProductOn(ProductKey::Code),
        Check::Member,
        Check::Permitted(
            Permissions::Listed(&[
                "ProjectOwner",
                "ProjectAdmin",
                "SecurityAdmin",
                "SecurityMember",
                "EditDataSecurityIssue",
            ]),
            DATA_SECURITY_REFUSED,
        ),
    ],
    DATA_SECURITY_NOT_SERVED,
);

/// Who reads a Data Security issue (`ISSUE_GROUP_READ_PERMISSIONS`).
const ISSUE_READERS: Permissions =
    Permissions::Of(Model::Table("DataSecurityIssue"), DatabaseRequestType::Read);

/// `/data-security-issue-group/:id/fix-plan`: a group's fix plan is for
/// anyone who reads issues (`DataSecurityIssueGroups.canReadAny`).
pub(crate) const DS_GROUP_FIX_PLAN: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::DataSecurity),
        Check::Member,
        Check::Permitted(
            Permissions::Listed(&[
                "ProjectOwner",
                "ProjectAdmin",
                "SecurityAdmin",
                "SecurityMember",
                "SecurityViewer",
                "ReadDataSecurityIssue",
            ]),
            DATA_SECURITY_REFUSED,
        ),
        Check::Holds(
            Holding::AnyOf(ISSUE_READERS),
            "Groups of issues are for those who read Data Security issues.",
        ),
    ],
    DATA_SECURITY_NOT_SERVED,
);

/// `/data-security-issue-group/:id/fix`: asking for a group's fix is for one
/// who reads issues across the whole project (`DataSecurityIssueGroups.canRead`).
pub(crate) const DS_GROUP_FIX: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::DataSecurity),
        Check::Member,
        Check::Permitted(
            Permissions::Listed(&[
                "ProjectOwner",
                "ProjectAdmin",
                "SecurityAdmin",
                "SecurityMember",
                "EditDataSecurityIssue",
                "EditDataStore",
            ]),
            DATA_SECURITY_REFUSED,
        ),
        Check::Holds(
            Holding::AcrossProject(ISSUE_READERS),
            "Asking for a group's fix takes permission to read Data Security issues across the whole project.",
        ),
    ],
    DATA_SECURITY_NOT_SERVED,
);

/// `EXPOSURE_ASSESSMENT_READ_PERMISSIONS`: `/security-case/:id/exposure-assessment`.
pub(crate) static EXPOSURE_ASSESSMENT: Unserved = data_security_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "SecurityViewer",
    "ReadDataStoreFinding",
);

/// `EXPOSURE_ASSESSMENT_CHANGE_PERMISSIONS`.
pub(crate) const DS_ASSESS_EXPOSURE: Unserved = data_security_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "EditSecurityCase",
);

/// `DataSecurityActionAPI`'s run: a person of the project or its API key,
/// with no sign-in middleware ahead of it.
pub(crate) static DATA_SECURITY_ACTION_RUN: Unserved = Unserved::thrown(
    &[Check::DataSecurityActionProducts, Check::Principal],
    DATA_SECURITY_NOT_SERVED,
);

/// `DataSecurityCustomDataTypeAPI`'s draft.
pub(crate) const DESCRIBE_DATA_TYPE: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::DataSecurity),
        Check::Member,
        Check::CanCreate(
            "DataSecurityCustomDataType",
            "Describing a data type takes a role that can create data types.",
        ),
    ],
    DATA_SECURITY_NOT_SERVED,
);
