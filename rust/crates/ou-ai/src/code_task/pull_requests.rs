//! `GET /ai-agent-task-pull-request/outcome-stats` (`AIAgentTaskPullRequestService
//! .getOutcomeStats`): how the pull requests AI opened fared - merged or closed, green in CI,
//! and what production showed after each check - counting only those the caller may read.
//!
//! And `POST /ai-agent-task-pull-request/revert-pull-request`, which reverts a merged fix
//! production showed made things worse ([`super::revert`]), `/retry-regressed-fix`, which
//! fixes it again in a second round told what the first changed and what production showed
//! ([`super::round_two`]), and `/get-production-verdict`, where a pull request OneUptime follows
//! is on its way to a production verdict ([`super::external_watch`]).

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
use super::external_watch::get_pull_request_verdict;
use super::filter::{carried_records_sql, readable_runs_sql};
use super::present::PRODUCTION_CHECKS;
use super::reads::fetch;
use super::revert::create_revert_pull_request;
use super::round_two::trigger_manual_round_two_fix;
use super::{
    answer, body_of, caller, is_uuid, next_err, CodeTaskApiState, AUTHENTICATION_REQUIRED_MESSAGE,
};

/// `CommonAPI.assertAuthenticatedUser`'s refusal of a caller who is not a person.
const NOT_A_USER_MESSAGE: &str = "A logged-in user session is required.";

/// `CommonAPI.assertTenantScoped`'s refusal of a request with no project.
const TENANT_REQUIRED_MESSAGE: &str =
    "Project ID is required. Please pass the project ID in the 'tenantid' header.";

/// `AIAgentTaskPullRequestAPI.readPullRequestId`'s refusal.
const PULL_REQUEST_ID_REQUIRED_MESSAGE: &str = "A valid pullRequestId is required.";

/// What a follow-up of a merged fix is asked by and for.
struct FollowUp {
    project_id: Uuid,
    user_id: Uuid,
    pull_request_id: Uuid,
}

/// Node's checks of a follow-up (`assertAuthenticatedUser`, `assertTenantScoped`,
/// `readPullRequestId`): a person, in a project, naming a pull request.
fn follow_up_of(props: &InteractionProps, body: &Map<String, Value>) -> Result<FollowUp, DbError> {
    if props.is_anonymous() {
        return Err(DbError::NotAuthenticated(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
        ));
    }
    let user_id = props
        .user_id
        .as_deref()
        .and_then(|user| Uuid::parse_str(user.trim()).ok())
        .ok_or_else(|| DbError::NotAuthorized(NOT_A_USER_MESSAGE.to_string()))?;
    let project_id = props
        .normalized_tenant_id()
        .and_then(|tenant| Uuid::parse_str(&tenant).ok())
        .ok_or_else(|| DbError::BadData(TENANT_REQUIRED_MESSAGE.to_string()))?;
    let pull_request_id = body
        .get("pullRequestId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| is_uuid(id))
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| DbError::BadData(PULL_REQUEST_ID_REQUIRED_MESSAGE.to_string()))?;
    Ok(FollowUp {
        project_id,
        user_id,
        pull_request_id,
    })
}

/// What registering an outside pull request answers past Node's checks
/// (`ExternalPullRequestWatch.watchPullRequest`, #14464): this server does not register one yet.
pub const EXTERNAL_PULL_REQUEST_WATCH_NOT_SERVED_MESSAGE: &str = "Registering an outside pull request to be followed through its deploy to a production verdict is not served by this OneUptime server yet.";

/// What a body that is not a JSON object is refused with (`readBodyObject`).
const BODY_NOT_AN_OBJECT_MESSAGE: &str = "Request body must be a JSON object.";

/// `CommonAPI.assertTenantScoped`: the project of a caller who brought credentials.
fn assert_tenant_scoped(props: &InteractionProps) -> Result<Uuid, DbError> {
    if props.is_anonymous() {
        return Err(DbError::NotAuthenticated(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
        ));
    }
    props
        .normalized_tenant_id()
        .and_then(|tenant| Uuid::parse_str(&tenant).ok())
        .ok_or_else(|| DbError::BadData(TENANT_REQUIRED_MESSAGE.to_string()))
}

/// `AIAgentTaskPullRequestAPI.readBodyObject`: the JSON object asked; none, or `null`, is an
/// empty one.
fn read_body_object(raw: &[u8]) -> Result<Map<String, Value>, DbError> {
    if raw.iter().all(u8::is_ascii_whitespace) {
        return Ok(Map::new());
    }
    match serde_json::from_slice(raw) {
        Ok(Value::Object(body)) => Ok(body),
        Ok(Value::Null) => Ok(Map::new()),
        _ => Err(DbError::BadData(BODY_NOT_AN_OBJECT_MESSAGE.to_string())),
    }
}

/// `POST /ai-agent-task-pull-request/get-production-verdict` (`ExternalPullRequestWatch
/// .getPullRequestVerdict`): where a pull request OneUptime follows is on its way to a
/// production verdict, and the verdict once there is one - for a person, or a project's API key.
pub(crate) async fn production_verdict(
    State(state): State<Arc<CodeTaskApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let body = body_of(&raw);
    let props = match caller(&state, headers, HashMap::new(), &body).await {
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
    let result: Result<Value, DbError> = async {
        let project_id = assert_tenant_scoped(&props)?;
        let asked = read_body_object(&raw)?;
        get_pull_request_verdict(&state, &props, project_id, &asked).await
    }
    .await;
    answer(result, &props)
}

/// `POST /ai-agent-task-pull-request/watch-pull-request` (`ExternalPullRequestWatch
/// .watchPullRequest`): a pull request OneUptime AI did not open - a person's, or an outside
/// agent's - registered to be followed through its merge and deploy to a production verdict.
/// This server does not register one yet: past Node's checks - a caller of a project, Code on, a
/// JSON object asked - it says so.
pub(crate) async fn external_pull_request_watch(
    State(state): State<Arc<CodeTaskApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let body = body_of(&raw);
    let props = match caller(&state, headers, HashMap::new(), &body).await {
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
    let result: Result<Value, DbError> = async {
        assert_tenant_scoped(&props)?;
        read_body_object(&raw)?;
        Err(DbError::BadData(
            EXTERNAL_PULL_REQUEST_WATCH_NOT_SERVED_MESSAGE.to_string(),
        ))
    }
    .await;
    answer(result, &props)
}

/// `POST /ai-agent-task-pull-request/revert-pull-request` (`GitRevertPullRequest
/// .createRevertPullRequest`): the revert of a merged fix that regressed, made or found made.
pub(crate) async fn revert_pull_request(
    State(state): State<Arc<CodeTaskApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let body = body_of(&raw);
    let props = match caller(&state, headers, HashMap::new(), &body).await {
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
    let result = async {
        let asked = follow_up_of(&props, &body)?;
        let reverted = create_revert_pull_request(
            &state,
            &props,
            asked.project_id,
            asked.user_id,
            asked.pull_request_id,
        )
        .await?;
        Ok(reverted.to_json())
    }
    .await;
    answer(result, &props)
}

/// `POST /ai-agent-task-pull-request/retry-regressed-fix` (`FixRegressionFollowUp
/// .triggerManualRound2Fix`): the second round of a merged fix that regressed, started or found
/// started - `{ runId, alreadyExisted }`.
pub(crate) async fn retry_regressed_fix(
    State(state): State<Arc<CodeTaskApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let body = body_of(&raw);
    let props = match caller(&state, headers, HashMap::new(), &body).await {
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
    let result = async {
        let asked = follow_up_of(&props, &body)?;
        let started = trigger_manual_round_two_fix(
            &state,
            &props,
            asked.project_id,
            asked.user_id,
            asked.pull_request_id,
        )
        .await?;
        Ok(started.to_json())
    }
    .await;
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
