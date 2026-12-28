//! What a cost view allocates and what one of its groups is charged
//! (`CloudCostViewAPI.readAllocation` and `CloudCostGroupAPI.readSpend`), read as the caller
//! may read the view, its groups and the costs - a project API key included, so finance can
//! pull the month's chargeback from a script, the CLI or an AI agent:
//!
//! - `POST /cloud-cost-view/:viewId/allocation`
//! - `POST /cloud-cost-group/:groupId/spend`
//!
//! Both take `{ startDate, endDate, interval?, currency?, basis?, compareWithPrevious? }`, a
//! window of whole UTC days, both ends included; an allocation also `cloudAccountIds` and
//! `cloudCostGroupId`, one group whose tops it reads too.

use super::allocation::split::Interval;
use super::allocation::{AllocationReader, AllocationRequest, Extras};
use super::breakdown::{field, read_account_ids, read_body_date, read_id, require_pool};
use super::days::to_window;
use super::reader::{cloud_cost_table, Basis};
use super::routes::{body_object, cost_reader_project};
use crate::caller::RequestCaller;
use crate::scope::OperationKind;
use crate::{AnalyticsApiError, AnalyticsApiState, RouteError};
use axum::extract::{Path, State};
use axum::Json;
use chrono::{DateTime, Utc};
use ou_db_pg::InteractionProps;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// An allocation's request body, read (`readAllocationBody`): refused with what to fix.
pub fn read_allocation_body(
    body: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Result<AllocationRequest, AnalyticsApiError> {
    let interval = match field(body, "interval") {
        None => None,
        Some(value) => Some(value.as_str().and_then(Interval::parse).ok_or_else(|| {
            AnalyticsApiError::BadData("Send interval as day or month.".to_string())
        })?),
    };
    let basis = match field(body, "basis") {
        None => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(value) => Some(value.as_str().and_then(Basis::parse).ok_or_else(|| {
            AnalyticsApiError::BadData("Send basis as billed, amortized or net.".to_string())
        })?),
    };
    let start = read_body_date(field(body, "startDate"), "startDate")?;
    let end = read_body_date(field(body, "endDate"), "endDate")?;
    let window = to_window(start, end).map_err(AnalyticsApiError::BadData)?;
    let group_id = match field(body, "cloudCostGroupId").or_else(|| field(body, "groupId")) {
        None => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(value) => Some(read_id(value, "cloudCostGroupId")?),
    };
    Ok(AllocationRequest {
        interval,
        currency: field(body, "currency")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|currency| !currency.is_empty())
            .map(ToString::to_string),
        basis,
        cloud_account_ids: read_account_ids(body)?.unwrap_or_default(),
        group_id,
        compare_with_previous: field(body, "compareWithPrevious")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        ..AllocationRequest::of(window, now)
    })
}

/// Who asks, and the project whose costs they may read.
async fn reader_of(
    request: &RequestCaller,
    body: &Value,
) -> Result<(Uuid, InteractionProps), AnalyticsApiError> {
    let caller = request
        .caller_for(Some(body), cloud_cost_table()?, OperationKind::Read)
        .await?;
    let (project_id, props) = cost_reader_project(&caller)?;
    let project_id = Uuid::parse_str(&project_id)
        .map_err(|_| AnalyticsApiError::BadData("Project ID is required".to_string()))?;
    Ok((project_id, props))
}

fn read_path_id(id: &str, refusal: &str) -> Result<String, AnalyticsApiError> {
    Uuid::parse_str(id.trim())
        .map(|id| id.to_string())
        .map_err(|_| AnalyticsApiError::BadData(refusal.to_string()))
}

/// `POST /cloud-cost-view/:viewId/allocation`: what the view allocates in a window
/// (`CloudCostAllocationResult`).
pub(crate) async fn handle_allocation(
    State(state): State<Arc<AnalyticsApiState>>,
    request: RequestCaller,
    Path(id): Path<String>,
    Json(raw_body): Json<Value>,
) -> Result<Json<Value>, RouteError> {
    let (project_id, props) = reader_of(&request, &raw_body).await?;
    let asked = read_allocation_body(&body_object(&raw_body), Utc::now())?;
    let view_id = read_path_id(&id, "The cost view's ID is not valid.")?;
    let pool = require_pool(state.pg_pool())?;
    let allocation = AllocationReader::new(&state.client, pool, &props, project_id)
        .read(&view_id, &asked)
        .await?;
    Ok(Json(json!(allocation)))
}

/// `POST /cloud-cost-group/:groupId/spend`: one group's own figures, with the window's and the
/// currency's - not the view's other groups: a team member opening their group's page sees
/// only its spend.
pub(crate) async fn handle_group_spend(
    State(state): State<Arc<AnalyticsApiState>>,
    request: RequestCaller,
    Path(id): Path<String>,
    Json(raw_body): Json<Value>,
) -> Result<Json<Value>, RouteError> {
    let (project_id, props) = reader_of(&request, &raw_body).await?;
    let group_id = read_path_id(&id, "The cost group's ID is not valid.")?;
    let asked = AllocationRequest {
        cloud_account_ids: Vec::new(),
        extras: Extras::GROUP_PAGE,
        ..read_allocation_body(&body_object(&raw_body), Utc::now())?
    };
    let pool = require_pool(state.pg_pool())?;
    let (allocation, group) = AllocationReader::new(&state.client, pool, &props, project_id)
        .read_group(&group_id, &asked)
        .await?;
    Ok(Json(json!({
        "viewId": allocation.view_id,
        "viewName": allocation.view_name,
        "currency": allocation.currency,
        "basis": allocation.basis,
        "interval": allocation.interval,
        "start": allocation.start,
        "lastDay": allocation.last_day,
        "previousStart": allocation.previous_start,
        "previousLastDay": allocation.previous_last_day,
        "buckets": allocation.buckets,
        "readAt": allocation.read_at,
        "group": group,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(body: Value) -> Result<AllocationRequest, String> {
        read_allocation_body(&body.as_object().cloned().unwrap_or_default(), Utc::now())
            .map_err(|error| error.to_string())
    }

    #[test]
    fn a_body_is_read_or_refused_with_what_to_fix() {
        let group = "0b6f3f9e-4d6c-4f43-9a8e-3c2f1d0e9b7a";
        let asked = read(json!({
            "startDate": "2026-11-01", "endDate": "2026-11-30", "interval": "month",
            "currency": " eur ", "basis": "net", "groupId": {"_id": group},
            "compareWithPrevious": false,
        }));
        let asked = match asked {
            Ok(asked) => asked,
            Err(refusal) => {
                assert_eq!(refusal, "read");
                return;
            }
        };
        assert_eq!(asked.window.days(), 30);
        assert_eq!(asked.interval, Some(Interval::Month));
        assert_eq!(asked.currency.as_deref(), Some("eur"));
        assert_eq!(asked.basis, Some(Basis::Net));
        assert_eq!(asked.group_id.as_deref(), Some(group));
        assert!(!asked.compare_with_previous);

        let refused = |body: Value| read(body).err().unwrap_or_default();
        let days = |more: Value| {
            let mut body = json!({"startDate": "2026-11-01", "endDate": "2026-11-30"});
            if let (Some(body), Some(more)) = (body.as_object_mut(), more.as_object()) {
                body.extend(more.clone());
            }
            body
        };
        assert_eq!(
            refused(json!({"endDate": "2026-11-30"})),
            "Send startDate as a date, such as 2026-11-01."
        );
        assert_eq!(
            refused(json!({"startDate": "2026-12-01", "endDate": "2026-11-30"})),
            "The window ends before it starts. Choose an end date after the start date."
        );
        assert_eq!(
            refused(days(json!({"interval": "week"}))),
            "Send interval as day or month."
        );
        assert_eq!(
            refused(days(json!({"basis": "gross"}))),
            "Send basis as billed, amortized or net."
        );
        assert_eq!(
            refused(days(json!({"cloudCostGroupId": "payments"}))),
            "Send cloudCostGroupId as an ID."
        );
        assert_eq!(
            refused(days(json!({"cloudAccountIds": "all"}))),
            "Send cloudAccountIds as a list of IDs."
        );
    }
}
