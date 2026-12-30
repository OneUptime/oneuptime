//! `POST /cloud-cost/breakdown` and `POST /cloud-cost/export`
//! (`API/CloudCostAPI`): read as the caller may read the costs - a project
//! API key included, so finance can pull the month's chargeback from a
//! script or the CLI.

use super::breakdown::{answer_breakdown, read_breakdown_body, require_pool, BreakdownSource};
use super::export::{export_file_name, read_export_body, start_focus_export};
use super::focus::CLOUD_COST_FOCUS_VERSION;
use super::reader::{cloud_cost_table, CloudCostReader};
use crate::audit_log_access::interaction_props_for_caller;
use crate::caller::RequestCaller;
use crate::scope::{CallerContext, OperationKind};
use crate::{AnalyticsApiError, AnalyticsApiState, RouteError};
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use ou_db_pg::{InteractionProps, UserType};
use ou_wire::copy_safe_json_value;
use serde_json::{Map, Value};
use std::sync::Arc;

/// What a caller who may not read the costs is told.
const MAY_NOT_READ_COSTS: &str =
    "You need a role that may read cloud costs, such as Cloud Viewer or Read Cloud Resource.";

/// What a request without credentials is told.
const AUTHENTICATION_REQUIRED: &str =
    "Authentication required. Please sign in to access this resource.";

/// The caller's project, once it is known they may read its costs
/// (`CloudCostAPI.getCaller`): a master admin names the project they
/// read; anybody else is one of its principals - a member or one of its
/// API keys - holding a role that reads costs. Who may read some accounts
/// only reads those: the reads narrow themselves.
pub fn cost_reader_project(
    caller: &CallerContext,
) -> Result<(String, InteractionProps), AnalyticsApiError> {
    let props = interaction_props_for_caller(caller);
    if props.is_anonymous() && caller.is_anonymous() {
        return Err(AnalyticsApiError::NotAuthenticated(
            AUTHENTICATION_REQUIRED.to_string(),
        ));
    }
    let project_id = props.normalized_tenant_id();
    if props.is_master_admin {
        let project_id = project_id.ok_or_else(|| {
            AnalyticsApiError::BadData(
                "Project ID is required. Please pass the project ID in the 'tenantid' header."
                    .to_string(),
            )
        })?;
        return Ok((project_id, props));
    }
    let project_id = project_id
        .ok_or_else(|| AnalyticsApiError::BadData("Project ID is required".to_string()))?;
    let is_api_key =
        props.user_type == UserType::Api || (caller.api_key.is_some() && caller.user_id.is_none());
    let Some(access) = props.tenant_access(&project_id) else {
        return Err(AnalyticsApiError::NotAuthorized(
            "You are not authorized to access this project's data.".to_string(),
        ));
    };
    if props.user_id.is_none() && !is_api_key {
        return Err(AnalyticsApiError::NotAuthorized(
            "You are not authorized to access this project's data.".to_string(),
        ));
    }
    let readers = cloud_cost_table()?.read_permissions();
    let is_blocked = access.permissions.iter().any(|row| {
        row.is_block_row() && !row.has_labels() && readers.contains(&row.permission.as_str())
    });
    let is_allowed = access
        .permissions
        .iter()
        .any(|row| row.is_allow_row() && readers.contains(&row.permission.as_str()));
    if is_blocked || !is_allowed {
        return Err(AnalyticsApiError::NotAuthorized(
            MAY_NOT_READ_COSTS.to_string(),
        ));
    }
    Ok((project_id, props))
}

/// `Content-Disposition` for a download (`Response.getContentDisposition`).
fn attachment(name: &str) -> String {
    let name: String = name.trim().chars().take(100).collect();
    let name = if name.is_empty() {
        "download".to_string()
    } else {
        name
    };
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c.to_string()
            } else {
                "_".repeat(c.len_utf16())
            }
        })
        .collect();
    let encoded: String = name
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    format!("attachment; filename=\"{safe}\"; filename*=UTF-8''{encoded}")
}

/// A CSV download's headers, cached by nobody (`Response.setNoCacheHeaders`).
fn csv_headers(file_name: &str, focus_version: bool) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if let Ok(value) = HeaderValue::from_str(&attachment(file_name)) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    if focus_version {
        headers.insert(
            "X-FOCUS-Version",
            HeaderValue::from_static(CLOUD_COST_FOCUS_VERSION),
        );
    }
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(header::EXPIRES, HeaderValue::from_static("0"));
    headers
}

/// Whether the request asks for CSV alone, as the CLI's `--csv` does.
fn accepts_csv_only(headers: &HeaderMap) -> bool {
    let accept = headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_lowercase();
    accept.contains("text/csv") && !accept.contains("json")
}

/// A request's body as an object: nothing for any other.
pub(crate) fn body_object(raw_body: &Value) -> Map<String, Value> {
    copy_safe_json_value(raw_body)
        .as_object()
        .cloned()
        .unwrap_or_default()
}

/// `POST /cloud-cost/breakdown`: the period's spend by service, Region,
/// account, resource, App Platforms environment or app, or a tag's value,
/// with the period before; `format: "csv"` answers the page's Download CSV.
pub(crate) async fn handle_cloud_cost_breakdown(
    State(state): State<Arc<AnalyticsApiState>>,
    request: RequestCaller,
    headers: HeaderMap,
    Json(raw_body): Json<Value>,
) -> Result<Response, RouteError> {
    let table = cloud_cost_table()?;
    let caller = request
        .caller_for(Some(&raw_body), table, OperationKind::Read)
        .await?;
    let (project_id, props) = cost_reader_project(&caller)?;
    let now = Utc::now();
    let breakdown = read_breakdown_body(&body_object(&raw_body), now, accepts_csv_only(&headers))?;
    let source = BreakdownSource {
        reader: CloudCostReader::new(&state.client, &caller),
        pool: state.pg_pool(),
        project_id: &project_id,
        props: &props,
    };
    let answer = answer_breakdown(&source, &breakdown, now).await?;
    if breakdown.is_csv {
        return Ok((
            StatusCode::OK,
            csv_headers(&answer.file_name(), false),
            answer.to_csv(),
        )
            .into_response());
    }
    Ok(Json(answer.to_json()).into_response())
}

/// `POST /cloud-cost/export`: every cost of the period as a FOCUS 1.2 file,
/// written as it is read.
pub(crate) async fn handle_cloud_cost_export(
    State(state): State<Arc<AnalyticsApiState>>,
    request: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, RouteError> {
    let table = cloud_cost_table()?;
    let caller = request
        .caller_for(Some(&raw_body), table, OperationKind::Read)
        .await?;
    let (project_id, props) = cost_reader_project(&caller)?;
    let export = read_export_body(&body_object(&raw_body), Utc::now())?;
    let pool = require_pool(state.pg_pool())?;
    let reader = CloudCostReader::new(&state.client, &caller);
    let file = start_focus_export(&reader, pool, &project_id, &props, &export).await?;
    Ok((
        StatusCode::OK,
        csv_headers(&export_file_name(&export.window), true),
        Body::from_stream(file),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caller(permissions: &[&str], user: bool) -> CallerContext {
        CallerContext {
            tenant_id: Some("11111111-1111-4111-8111-111111111111".to_string()),
            user_id: user.then(|| "22222222-2222-4222-8222-222222222222".to_string()),
            api_key: (!user).then(|| "33333333-3333-4333-8333-333333333333".to_string()),
            permissions: permissions.iter().map(ToString::to_string).collect(),
            ..CallerContext::default()
        }
    }

    #[test]
    fn who_may_read_the_costs() {
        assert!(cost_reader_project(&caller(&["CloudViewer"], true)).is_ok());
        assert!(cost_reader_project(&caller(&["ReadCloudResource"], false)).is_ok());
        let refused = cost_reader_project(&caller(&["ReadIncident"], true));
        assert_eq!(
            refused.err().map(|err| err.to_string()),
            Some(MAY_NOT_READ_COSTS.to_string())
        );
        let anonymous = cost_reader_project(&CallerContext::default());
        assert_eq!(
            anonymous.err().map(|err| err.to_string()),
            Some(AUTHENTICATION_REQUIRED.to_string())
        );
    }

    #[test]
    fn a_download_is_named_safely() {
        assert_eq!(
            attachment("cloud-costs-focus-1.2-2026-11-01-to-2026-11-30.csv"),
            "attachment; filename=\"cloud-costs-focus-1.2-2026-11-01-to-2026-11-30.csv\"; filename*=UTF-8''cloud-costs-focus-1.2-2026-11-01-to-2026-11-30.csv"
        );
        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT, HeaderValue::from_static("text/csv"));
        assert!(accepts_csv_only(&headers));
        headers.insert(
            header::ACCEPT,
            HeaderValue::from_static("application/json, text/csv"),
        );
        assert!(!accepts_csv_only(&headers));
        let csv = csv_headers("report.csv", false);
        assert_eq!(
            csv.get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
    }
}
