//! DataSourceAPI test/query handlers, automatic protections, and Data Observability / Data Security caller guards.

use super::*;
use crate::caller_guard::{first_refusal, CallerGuard, Check, Holding, Model, Permissions};
use crate::custom_domain_readiness::no_cache_json;
use crate::dashboards_integrations::dashboard_pg_service;
use crate::security_data_hooks::common::{date_of, id_of, select};
use crate::security_protected_addresses::ProtectedAddressGroup;
use crate::state::{DataSourceQueryRequest, DataSourceRecord, PlatformDomainState};
use crate::telemetry_reads::service_filter_of;
use crate::{assert_credentials_present, PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_analytics_api::AnalyticsApiError;
use ou_config::js_json::JsValue;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::trial_features::{assert_may_use, TrialHeldBackFeature};
use ou_db_pg::{find_table, DatabaseRequestType};
use ou_security::log_parsers::js::{js_date_parse, js_len, js_string_to_number};
use ou_wire::ExceptionCode;
use serde::Serialize;
use serde_json::{json, Value};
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

/// What a request for a project's own metrics that names no project is told
/// (`PROJECT_METRICS_NO_PROJECT_MESSAGE`).
const PROJECT_METRICS_NO_PROJECT: &str =
    "This request names no project. Open the dashboard from its project, and try again.";

/// What a query without a window it can read is told.
const QUERY_WINDOW_REQUIRED: &str =
    "A valid startDate and endDate are required (startDate must be before endDate).";

/// What a route threw of the request, as Express's error handler answers it.
fn thrown_bad_data(message: &str) -> PlatformError {
    PlatformError::Thrown {
        code: ExceptionCode::BadDataException,
        message: message.to_string(),
    }
}

/// The data source a request names, with its credentials, once the caller's own
/// permissions, its labels included, have read it (`DataSourceAPI.getAccessibleDataSource`):
/// a session's, a project API key's or the master API key's, in the project the request names
/// when it names one.
async fn accessible_data_source(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    data_source_id: Option<&Value>,
) -> Result<DataSourceRecord, PlatformError> {
    let id = data_source_id
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| thrown_bad_data("dataSourceId is required"))?;
    let id = Uuid::parse_str(id).map_err(|_| thrown_bad_data(DATA_SOURCE_NOT_FOUND))?;
    let project_id = match (state.store.pg_pool(), find_table("DataSource")) {
        (Some(pool), Some(table)) => dashboard_pg_service(pool, state)
            .find_one_by_id(table, id, Some(&select(&["projectId"])), headers.props()?)
            .await
            .map_err(PlatformError::thrown)?
            .and_then(|source| id_of(&source, "projectId")),
        _ => headers
            .principal()
            .filter(|caller| caller.may("DataSource", DatabaseRequestType::Read))
            .and_then(|caller| caller.project_id),
    };
    let project_id = project_id.ok_or_else(|| thrown_bad_data(DATA_SOURCE_NOT_FOUND))?;
    let source = state
        .store
        .get_data_source(&project_id, &id.to_string())
        .await?
        .ok_or_else(|| thrown_bad_data(DATA_SOURCE_NOT_FOUND))?;
    // Testing or querying a data source connects to its host: held back from
    // a trial without a card (`ou_db_pg::trial_features`), for sources saved
    // before that was asked too. The project's own metrics, answered without
    // connecting anywhere, never come here.
    assert_may_use(
        state.trial_gate.as_ref(),
        Some(&project_id),
        TrialHeldBackFeature::DataSources,
        headers.props()?,
    )
    .await
    .map_err(PlatformError::thrown)?;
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
    .map_err(|refused| match refused {
        AnalyticsApiError::NotAuthorized(_) => PlatformError::Thrown {
            code: ExceptionCode::NotAuthorizedException,
            message: PROJECT_METRICS_NOT_ALLOWED.to_string(),
        },
        other => PlatformError::thrown_read(other),
    })
}

/// `POST /data-source/test`: whether a data source the caller may read answers.
pub(super) async fn data_source_test(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    assert_credentials_present(&headers)?;
    state.assert_product_is_on(ProductKey::Dashboards).await?;
    let source = accessible_data_source(&state, &headers, body.get("dataSourceId")).await?;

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

/// `POST /data-source/query`: a query of a data source the caller may read, or of the project's
/// own metrics for one who may read those.
pub(super) async fn data_source_query(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<QueryAnswer>, PlatformError> {
    assert_credentials_present(&headers)?;

    let query = body.get("query").and_then(Value::as_str).unwrap_or("");
    if query.trim().is_empty() {
        return Err(PlatformError::BadData("query is required".to_string()));
    }
    if js_len(query) > DATA_SOURCE_MAX_QUERY_LENGTH {
        return Err(PlatformError::BadData("query is too long".to_string()));
    }

    let result_kind = match body.get("resultKind").and_then(Value::as_str) {
        Some("Table") => "Table",
        _ => "TimeSeries",
    };

    let date_in = |name: &str| match body.get(name)? {
        Value::String(text) => js_date_parse(text),
        other => date_of(other),
    };
    let (Some(start_date), Some(end_date)) = (date_in("startDate"), date_in("endDate")) else {
        return Err(PlatformError::BadData(QUERY_WINDOW_REQUIRED.to_string()));
    };
    if start_date >= end_date {
        return Err(PlatformError::BadData(QUERY_WINDOW_REQUIRED.to_string()));
    }

    let step_in_seconds = match body.get("stepInSeconds") {
        Some(Value::String(text)) => Some(js_string_to_number(text)),
        step => step.and_then(Value::as_f64),
    }
    .filter(|s| s.is_finite() && *s > 0.0)
    .map(|s| (s.floor() as u64).max(1));

    let data_source_id = body.get("dataSourceId");
    let is_project_metrics = data_source_id
        .and_then(Value::as_str)
        .is_some_and(|id| PROJECT_METRICS_DATA_SOURCE_IDS.contains(&id));
    // The project's own metrics are those of the project the request names; a data source has a
    // project of its own, and nothing of it is narrowed.
    let (project_id, source, services, series_labels) = if is_project_metrics {
        let service_ids = validate_narrowing_service_ids(body.get("serviceIds"))?;
        let series_labels = validate_narrowing_series_labels(body.get("seriesLabels"))?;
        let project_id = headers
            .props()?
            .normalized_tenant_id()
            .ok_or_else(|| thrown_bad_data(PROJECT_METRICS_NO_PROJECT))?;
        let services = readable_metric_services(&state, &headers, service_ids.as_deref()).await?;
        (project_id, None, services, series_labels)
    } else {
        let source = accessible_data_source(&state, &headers, data_source_id).await?;
        let services = TelemetryServiceFilter::default();
        (source.project_id.clone(), Some(source), services, None)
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
        .map_err(|why| match source {
            Some(_) => {
                let why: String = why.chars().take(MAX_QUERY_ERROR_CHARS).collect();
                PlatformError::BadData(format!("Data source query failed: {why}"))
            }
            None => promql_did_not_run(&why),
        })?;

    Ok(Json(QueryAnswer {
        result_kind: result.result_kind,
        result: result.result,
    }))
}

/// How much of why a data source's query failed is told.
const MAX_QUERY_ERROR_CHARS: usize = 1_000;

/// Why a query of the project's own metrics has no answer.
pub(crate) fn promql_did_not_run(why: &str) -> PlatformError {
    PlatformError::BadData(format!("The PromQL query did not run. {why}"))
}

/// The answer to a query, for the chart or the table that asked.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QueryAnswer {
    /// What was asked for: `TimeSeries` or `Table`.
    pub(crate) result_kind: String,
    /// The points or the rows.
    pub(crate) result: JsValue,
}

// ============================================================================
// Route Caller Guards: Node's Refusals of the Caller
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
/// ([`crate::security_incident_security`]).
pub(crate) static INCIDENT_SECURITY: CallerGuard = CallerGuard::thrown(&[
    Check::SignedIn,
    Check::Member,
    Check::CanRead(
        "SecurityCase",
        "Reading security cases takes a Security role, or Project Owner or Project Admin.",
    ),
]);

/// `SecurityProtectedEntityAPI`'s `/automatic`.
static AUTOMATIC_PROTECTIONS: CallerGuard = CallerGuard::thrown(&[
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Principal,
    Check::CanRead(
        "SecurityProtectedEntity",
        "Reading what OneUptime protects takes a role that can read Protected Entities.",
    ),
]);

/// `SecurityProtectedEntityAPI`'s `/security-protected-entity/automatic`: what OneUptime protects
/// of the project by itself, source by source, read as the caller reads
/// (`SecurityProtectedAddresses.listAutomaticProtections`): a kind of record they may not read is
/// listed as not read. Asks what Node's route asks first; a store without PostgreSQL answers with
/// [`crate::caller_guard::STORE_UNAVAILABLE`].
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
        Ok(None) => AUTOMATIC_PROTECTIONS.unavailable_response(),
        Err(error) => error.into_response(),
    }
}

// ---- Data Observability ----------------------------------------------------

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
pub(crate) const DATA_OBSERVABILITY_OPERATE: &[&str] = &[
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
pub(crate) const DO_READ: CallerGuard = CallerGuard::thrown(&[
    Check::SignedIn,
    Check::Member,
    Check::Permitted(
        Permissions::Listed(DATA_OBSERVABILITY_READ),
        DATA_OBSERVABILITY_REFUSED,
    ),
]);

/// A Data Observability read the project's API keys may make too
/// (`allowsApiKey`): what a build in CI signs in with.
pub(crate) const DO_READ_BY_KEY: CallerGuard = CallerGuard::thrown(&[
    Check::SignedIn,
    Check::Principal,
    Check::Permitted(
        Permissions::Listed(DATA_OBSERVABILITY_READ),
        DATA_OBSERVABILITY_REFUSED,
    ),
]);

/// A Data Observability action.
pub(crate) const DO_OPERATE: CallerGuard = CallerGuard::thrown(&[
    Check::SignedIn,
    Check::ProductOn(ProductKey::DataObservability),
    Check::Member,
    Check::Permitted(
        Permissions::Listed(DATA_OBSERVABILITY_OPERATE),
        DATA_OBSERVABILITY_REFUSED,
    ),
]);

/// A Data Observability action the project's API keys may take too.
pub(crate) const DO_OPERATE_BY_KEY: CallerGuard = CallerGuard::thrown(&[
    Check::SignedIn,
    Check::ProductOn(ProductKey::DataObservability),
    Check::Principal,
    Check::Permitted(
        Permissions::Listed(DATA_OBSERVABILITY_OPERATE),
        DATA_OBSERVABILITY_REFUSED,
    ),
]);

/// A change of what Data Observability connects to.
pub(crate) const DO_CONNECT: CallerGuard = CallerGuard::thrown(&[
    Check::SignedIn,
    Check::ProductOn(ProductKey::DataObservability),
    Check::Member,
    Check::Permitted(
        Permissions::Listed(DATA_OBSERVABILITY_CONNECT),
        DATA_OBSERVABILITY_REFUSED,
    ),
]);

// ---- Data Security ----------------------------------------------------------

/// What Data Security refuses a caller without the role with.
const DATA_SECURITY_REFUSED: &str = "You do not have permission to do this in Data Security.";

/// What a Data Security route that only a person may ask refuses an API key with.
const TAKES_A_PERSON: &str =
    "This takes a signed-in person of the project, not an API key. Do it in the dashboard.";

/// `DATA_SECURITY_READ_PERMISSIONS`: who reads the stores.
const READ_STORES: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "SecurityViewer",
    "ReadDataStore",
];

/// `DATA_SECURITY_OPERATE_PERMISSIONS`: who changes the stores.
const CHANGE_STORES: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "EditDataStore",
];

/// `EXPLAIN_ISSUE_PERMISSIONS`: who reads the issues.
const READ_ISSUES: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "SecurityViewer",
    "ReadDataSecurityIssue",
];

/// `DROP_METRIC_PERMISSIONS`.
const DROP_METRICS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "CreateProjectMetricPipelineRule",
];

/// A Data Security read route: left on while Data Security is off (as Node's
/// `permissions === READ_PERMISSIONS` does).
macro_rules! data_security_read_route {
    ($who:expr) => {
        CallerGuard::thrown(&[
            Check::SignedIn,
            $who,
            Check::Permitted(Permissions::Listed(READ_STORES), DATA_SECURITY_REFUSED),
        ])
    };
}

/// A Data Security route: `$who` holds one of `$permissions`, refused while
/// Data Security is switched off on the server.
macro_rules! data_security_route {
    ($who:expr, $permissions:expr) => {
        CallerGuard::thrown(&[
            Check::SignedIn,
            Check::ProductOn(ProductKey::DataSecurity),
            $who,
            Check::Permitted(Permissions::Listed($permissions), DATA_SECURITY_REFUSED),
        ])
    };
}

/// A person who reads the stores.
pub(crate) const DS_READ: CallerGuard = data_security_read_route!(Check::Person(TAKES_A_PERSON));

/// A person or an API key that reads the stores.
pub(crate) const DS_READ_BY_KEY: CallerGuard = data_security_read_route!(Check::Principal);

/// A person who changes the stores.
pub(crate) const DS_OPERATE: CallerGuard =
    data_security_route!(Check::Person(TAKES_A_PERSON), CHANGE_STORES);

/// A person or an API key that changes the stores.
pub(crate) const DS_OPERATE_BY_KEY: CallerGuard =
    data_security_route!(Check::Principal, CHANGE_STORES);

/// A person who reads the issues.
pub(crate) const DS_READ_ISSUES: CallerGuard =
    data_security_route!(Check::Person(TAKES_A_PERSON), READ_ISSUES);

/// A person or an API key that reads the issues.
pub(crate) const DS_READ_ISSUES_BY_KEY: CallerGuard =
    data_security_route!(Check::Principal, READ_ISSUES);

/// `DATA_SECURITY_ISSUE_PERMISSIONS`: who works the issues.
pub(crate) const DS_WORK_ISSUES: CallerGuard = data_security_route!(
    Check::Person(TAKES_A_PERSON),
    &[
        "ProjectOwner",
        "ProjectAdmin",
        "SecurityAdmin",
        "SecurityMember",
        "EditDataSecurityIssue",
    ]
);

/// `DATA_SECURITY_SCRUB_PERMISSIONS`: who may scrub a finding's data.
pub(crate) const DS_SCRUB: CallerGuard = data_security_route!(
    Check::Person(TAKES_A_PERSON),
    &[
        "ProjectOwner",
        "ProjectAdmin",
        "CreateProjectLogScrubRule",
        "CreateProjectTraceScrubRule",
        "CreateProjectMetricPipelineRule",
    ]
);

/// A person who drops a finding's metric.
pub(crate) const DS_DROP_METRIC: CallerGuard =
    data_security_route!(Check::Person(TAKES_A_PERSON), DROP_METRICS);

/// A person or an API key that may drop a finding's metric, asking what that would drop.
pub(crate) const DS_DROP_METRIC_IMPACT: CallerGuard =
    data_security_route!(Check::Principal, DROP_METRICS);

/// `OCCURRENCE_PERMISSIONS`.
pub(crate) const DS_OCCURRENCES: CallerGuard = data_security_route!(
    Check::Person(TAKES_A_PERSON),
    &[
        "ProjectOwner",
        "ProjectAdmin",
        "SecurityAdmin",
        "SecurityMember",
        "ReadDataStoreFinding",
    ]
);

/// `APPLY_TO_SIMILAR_PERMISSIONS`.
pub(crate) const DS_SIMILAR: CallerGuard = data_security_route!(
    Check::Person(TAKES_A_PERSON),
    &[
        "ProjectOwner",
        "ProjectAdmin",
        "SecurityAdmin",
        "SecurityMember",
        "EditDataStoreFinding",
    ]
);

/// `AI_PROPOSAL_PERMISSIONS`.
pub(crate) const DS_AI_PROPOSAL: CallerGuard = data_security_route!(
    Check::Person(TAKES_A_PERSON),
    &[
        "ProjectOwner",
        "ProjectAdmin",
        "SecurityAdmin",
        "SecurityMember",
        "SecurityViewer",
        "ReadDataSecurityAiProposal",
    ]
);

/// `fix-with-ai` on a Data Security issue: starts a task in Code too.
pub(crate) const DS_FIX_WITH_AI: CallerGuard = CallerGuard::thrown(&[
    Check::SignedIn,
    Check::ProductOn(ProductKey::DataSecurity),
    Check::ProductOn(ProductKey::Code),
    Check::Person(TAKES_A_PERSON),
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
]);

/// Who reads a Data Security issue (`ISSUE_GROUP_READ_PERMISSIONS`).
const ISSUE_READERS: Permissions =
    Permissions::Of(Model::Table("DataSecurityIssue"), DatabaseRequestType::Read);

/// `/data-security-issue-group/:id/fix-plan`: a group's fix plan is for
/// anyone who reads issues (`DataSecurityIssueGroups.canReadAny`).
pub(crate) const DS_GROUP_FIX_PLAN: CallerGuard = CallerGuard::thrown(&[
    Check::SignedIn,
    Check::ProductOn(ProductKey::DataSecurity),
    Check::Person(TAKES_A_PERSON),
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
]);

/// `/data-security-issue-group/:id/fix`: asking for a group's fix is for one
/// who reads issues across the whole project (`DataSecurityIssueGroups.canRead`).
pub(crate) const DS_GROUP_FIX: CallerGuard = CallerGuard::thrown(&[
    Check::SignedIn,
    Check::ProductOn(ProductKey::DataSecurity),
    Check::Person(TAKES_A_PERSON),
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
]);

/// `EXPOSURE_ASSESSMENT_READ_PERMISSIONS`: `/security-case/:id/exposure-assessment`, for a person
/// or an API key.
pub(crate) static EXPOSURE_ASSESSMENT: CallerGuard = data_security_route!(
    Check::Principal,
    &[
        "ProjectOwner",
        "ProjectAdmin",
        "SecurityAdmin",
        "SecurityMember",
        "SecurityViewer",
        "ReadDataStoreFinding",
    ]
);

/// `EXPOSURE_ASSESSMENT_CHANGE_PERMISSIONS`.
pub(crate) const DS_ASSESS_EXPOSURE: CallerGuard = data_security_route!(
    Check::Person(TAKES_A_PERSON),
    &[
        "ProjectOwner",
        "ProjectAdmin",
        "SecurityAdmin",
        "SecurityMember",
        "EditSecurityCase",
    ]
);

/// `DataSecurityActionAPI`'s run: a person of the project or its API key,
/// with no sign-in middleware ahead of it.
pub(crate) static DATA_SECURITY_ACTION_RUN: CallerGuard =
    CallerGuard::thrown(&[Check::DataSecurityActionProducts, Check::Principal]);

/// `DataSecurityCustomDataTypeAPI`'s draft.
pub(crate) const DESCRIBE_DATA_TYPE: CallerGuard = CallerGuard::thrown(&[
    Check::SignedIn,
    Check::ProductOn(ProductKey::DataSecurity),
    Check::Person(TAKES_A_PERSON),
    Check::CanCreate(
        "DataSecurityCustomDataType",
        "Describing a data type takes a role that can create data types.",
    ),
]);
