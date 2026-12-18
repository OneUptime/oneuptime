//! `GET /ai-agent-task-pull-request/outcome-stats` (`AIAgentTaskPullRequestService
//! .getOutcomeStats`): how the pull requests AI opened fared - merged or closed, green in CI,
//! and what production showed after each check - counting only those the caller may read.
//!
//! And `POST /ai-agent-task-pull-request/revert-pull-request` and `/retry-regressed-fix`, which
//! revert a merged fix production showed made things worse, or fix it again: this server does
//! not check fixes in production yet, so past Node's checks they say so (#14464).

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{DbError, InteractionProps, ParamBinder, SqlParam};
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

use super::access::table;
use super::filter::{carried_records_sql, readable_runs_sql};
use super::present::PRODUCTION_CHECKS;
use super::reads::fetch;
use super::{
    answer, body_of, caller, is_uuid, next_err, CodeTaskApiState, AUTHENTICATION_REQUIRED_MESSAGE,
};

/// What reverting a merged fix production showed did not work, or fixing it again, is answered
/// with while this server does not check fixes in production (#14464).
pub const FIX_FOLLOW_UPS_NOT_SERVED_MESSAGE: &str =
    "Reverting or retrying a fix that did not work in production is not served by this OneUptime server yet.";

/// `CommonAPI.assertAuthenticatedUser`'s refusal of a caller who is not a person.
const NOT_A_USER_MESSAGE: &str = "A logged-in user session is required.";

/// `CommonAPI.assertTenantScoped`'s refusal of a request with no project.
const TENANT_REQUIRED_MESSAGE: &str =
    "Project ID is required. Please pass the project ID in the 'tenantid' header.";

/// `AIAgentTaskPullRequestAPI.readPullRequestId`'s refusal.
const PULL_REQUEST_ID_REQUIRED_MESSAGE: &str = "A valid pullRequestId is required.";

/// `POST /ai-agent-task-pull-request/revert-pull-request` (`GitRevertPullRequest
/// .createRevertPullRequest`).
pub(crate) async fn revert_pull_request(
    State(state): State<Arc<CodeTaskApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    fix_follow_up(&state, headers, &raw).await
}

/// `POST /ai-agent-task-pull-request/retry-regressed-fix` (`FixRegressionFollowUp
/// .triggerManualRound2Fix`).
pub(crate) async fn retry_regressed_fix(
    State(state): State<Arc<CodeTaskApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    fix_follow_up(&state, headers, &raw).await
}

/// A follow-up of a merged fix, past Node's checks - a person, while Code is on, in a project,
/// naming a pull request - refused: this server does not check fixes in production yet.
async fn fix_follow_up(state: &CodeTaskApiState, headers: HeaderMap, raw: &Bytes) -> Response {
    let body = body_of(raw);
    let props = match caller(state, headers, HashMap::new(), &body).await {
        Ok(props) => props,
        Err(refusal) => return refusal,
    };
    if let Err(error) = state
        .server_products
        .assert_product_is_on(ProductKey::Code)
        .await
    {
        return next_err(&error, &props);
    }
    let result: Result<Value, DbError> = (|| {
        if props.is_anonymous() {
            return Err(DbError::NotAuthenticated(
                AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
            ));
        }
        if props.user_id.is_none() {
            return Err(DbError::NotAuthorized(NOT_A_USER_MESSAGE.to_string()));
        }
        if props.normalized_tenant_id().is_none() {
            return Err(DbError::BadData(TENANT_REQUIRED_MESSAGE.to_string()));
        }
        let names_pull_request = body
            .get("pullRequestId")
            .and_then(Value::as_str)
            .map(str::trim)
            .is_some_and(is_uuid);
        if !names_pull_request {
            return Err(DbError::BadData(
                PULL_REQUEST_ID_REQUIRED_MESSAGE.to_string(),
            ));
        }
        Err(DbError::BadData(
            FIX_FOLLOW_UPS_NOT_SERVED_MESSAGE.to_string(),
        ))
    })();
    answer(result, &props)
}

/// The production statuses a check decides (`DECIDED_STATUSES`), in the order counted.
const DECIDED_STATUSES: [&str; 3] = ["Verified", "Regressed", "Unverifiable"];

/// How a pull request's counts are grouped.
#[derive(Debug, Default)]
struct Counts {
    by_state: HashMap<String, i64>,
    merged_green: i64,
    merged_expected_failure: i64,
    /// Merged pull requests by production status, then by check as stored.
    production: HashMap<(String, Option<String>), i64>,
}

/// `GET /ai-agent-task-pull-request/outcome-stats`.
pub(crate) async fn outcome_stats(
    State(state): State<Arc<CodeTaskApiState>>,
    headers: HeaderMap,
) -> Response {
    let props = match caller(&state, headers, HashMap::new(), &Map::new()).await {
        Ok(props) => props,
        Err(refusal) => return refusal,
    };
    let result = stats(&state, &props).await;
    answer(result, &props)
}

/// The figures of `getOutcomeStats` for the caller's project, as the caller may read them.
pub(crate) async fn stats(
    state: &CodeTaskApiState,
    props: &InteractionProps,
) -> Result<Value, DbError> {
    let project_id = props
        .normalized_tenant_id()
        .and_then(|tenant| Uuid::parse_str(&tenant).ok())
        .ok_or_else(|| DbError::BadData("Project ID is required".to_string()))?;
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    state
        .db
        .count_by(
            table("AIAgentTaskPullRequest")?,
            query,
            Some(1),
            props,
            false,
        )
        .await?;
    let counts = read_counts(state, project_id, props).await?;
    Ok(to_json(&counts))
}

/// The project's pull requests the caller may read, counted by what the figures need.
async fn read_counts(
    state: &CodeTaskApiState,
    project_id: Uuid,
    props: &InteractionProps,
) -> Result<Counts, DbError> {
    let mut binder = ParamBinder::new();
    let project = binder.push(SqlParam::Uuid(project_id));
    let mut readable = String::new();
    if let Some(runs) = readable_runs_sql("\"pullRequest\".\"aiRunId\"", props, &mut binder)? {
        readable.push_str(&format!(" AND {runs}"));
    }
    if let Some(carried) = carried_records_sql("\"pullRequest\"", props, &mut binder)? {
        readable.push_str(&format!(" AND {carried}"));
    }
    let sql = format!(
        "SELECT \"pullRequestState\", \"ciStatus\", \"productionStatus\", \"productionCheck\", \
         COUNT(*)::bigint AS \"count\" FROM \"AIAgentTaskPullRequest\" AS \"pullRequest\" WHERE \
         \"pullRequest\".\"projectId\" = {project} AND \"pullRequest\".\"deletedAt\" IS NULL\
         {readable} GROUP BY \"pullRequestState\", \"ciStatus\", \"productionStatus\", \
         \"productionCheck\""
    );
    let rows = fetch(&state.pool, sql, binder.into_params()).await?;
    let mut counts = Counts::default();
    for row in &rows {
        let state: Option<String> = row.try_get("pullRequestState").ok().flatten();
        let ci: Option<String> = row.try_get("ciStatus").ok().flatten();
        let production: Option<String> = row.try_get("productionStatus").ok().flatten();
        let check: Option<String> = row.try_get("productionCheck").ok().flatten();
        let count: i64 = row
            .try_get::<Option<i64>, _>("count")
            .ok()
            .flatten()
            .unwrap_or(0);
        let Some(state) = state else {
            continue;
        };
        *counts.by_state.entry(state.clone()).or_insert(0) += count;
        if state != "merged" {
            continue;
        }
        match ci.as_deref() {
            Some("Green") => counts.merged_green += count,
            Some("ExpectedFailureObserved") => counts.merged_expected_failure += count,
            _ => {}
        }
        if let Some(production) = production {
            *counts.production.entry((production, check)).or_insert(0) += count;
        }
    }
    Ok(counts)
}

/// Node's figures from the counts: the Exception check is what no named check counts.
fn to_json(counts: &Counts) -> Value {
    let of_state = |state: &str| counts.by_state.get(state).copied().unwrap_or(0);
    let open = of_state("open");
    let merged = of_state("merged");
    let closed = of_state("closed");
    let terminal = merged + closed;
    let verified_green = counts.merged_green + counts.merged_expected_failure;
    let decided = |status: &str, check: Option<&str>| -> i64 {
        counts
            .production
            .iter()
            .filter(|((production, stored), _)| {
                production == status && check.is_none_or(|check| stored.as_deref() == Some(check))
            })
            .map(|(_, count)| *count)
            .sum()
    };
    let named: Vec<&str> = PRODUCTION_CHECKS
        .iter()
        .copied()
        .filter(|check| *check != "Exception")
        .collect();
    let mut by_check = Map::new();
    let mut verified = 0;
    let mut regressed = 0;
    for check in PRODUCTION_CHECKS {
        let outcome: Vec<i64> = DECIDED_STATUSES
            .iter()
            .map(|status| {
                if check == "Exception" {
                    let rest = decided(status, None)
                        - named
                            .iter()
                            .map(|named| decided(status, Some(named)))
                            .sum::<i64>();
                    rest.max(0)
                } else {
                    decided(status, Some(check))
                }
            })
            .collect();
        verified += outcome[0];
        regressed += outcome[1];
        by_check.insert(
            check.to_string(),
            json!({ "verified": outcome[0], "regressed": outcome[1], "unverifiable": outcome[2] }),
        );
    }
    let percent = |part: i64, whole: i64| -> Value {
        if whole == 0 {
            Value::Null
        } else {
            json!(((part as f64 / whole as f64) * 100.0).round() as i64)
        }
    };
    json!({
        "total": open + terminal,
        "open": open,
        "merged": merged,
        "closedUnmerged": closed,
        "acceptanceRatePercent": percent(merged, terminal),
        "verifiedGreen": verified_green,
        "verifiedGreenRatePercent": percent(verified_green, merged),
        "verifiedInProduction": verified,
        "regressedInProduction": regressed,
        "productionByCheck": Value::Object(by_check),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_exception_check_counts_what_no_named_check_does() {
        let mut counts = Counts::default();
        counts.by_state.insert("merged".to_string(), 4);
        counts.by_state.insert("closed".to_string(), 1);
        counts.by_state.insert("open".to_string(), 2);
        counts.merged_green = 2;
        counts.production.insert(("Verified".to_string(), None), 1);
        counts
            .production
            .insert(("Verified".to_string(), Some("Performance".to_string())), 2);
        counts
            .production
            .insert(("Regressed".to_string(), Some("Exception".to_string())), 1);
        let json = to_json(&counts);
        assert_eq!(json["total"], json!(7));
        assert_eq!(json["acceptanceRatePercent"], json!(80));
        assert_eq!(json["verifiedGreenRatePercent"], json!(50));
        assert_eq!(json["productionByCheck"]["Exception"]["verified"], json!(1));
        assert_eq!(
            json["productionByCheck"]["Exception"]["regressed"],
            json!(1)
        );
        assert_eq!(
            json["productionByCheck"]["Performance"]["verified"],
            json!(2)
        );
        assert_eq!(json["verifiedInProduction"], json!(3));
        assert_eq!(json["regressedInProduction"], json!(1));
    }
}
