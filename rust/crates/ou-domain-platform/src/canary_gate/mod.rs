//! The canary release gate (`CanaryGateAPI.ts`): whether the new version of a service may go on
//! rolling out, by how its requests fare beside the old version's in the same window.
//!
//! `POST /canary-gate/evaluate` is asked by Argo Rollouts and by pipelines, and answers in its
//! body. `POST /canary-gate/flagger` is Flagger's webhook, which goes on after a 2xx and after
//! nothing else, so it answers one for a promotion alone. Both only read: whoever may read a
//! service may ask, signed in or with a project's API key.
//!
//! A gate that cannot read the telemetry answers with an error, never with a decision.

mod analyzer;
mod answer;
mod evaluation;
mod payload;
mod statistics;
#[cfg(test)]
mod tests;

use crate::caller_guard::{CallerGuard, Check};
use crate::security_data_hooks::common::{select, table};
use crate::served_route::{failed, Call};
use crate::service_map_details::{request_id_of, server_failure, thrown, wire_answer};
use crate::service_window::{ServiceWindow, Unread};
use crate::state::PlatformDomainState;
use crate::RequestHeaders;
use analyzer::{MetricStatus, Thresholds, Verdict};
use answer::Gate;
use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use evaluation::{Comparison, Telemetry};
use ou_db_ch::{ClickHouseClient, ClickHouseError};
use ou_db_pg::{DbError, InteractionProps};
use ou_wire::{build_error_response, ErrorField, ExceptionCode};
use ou_workflow::{ComparedVersions, ReleaseComparison, ReleaseVerdict, WorseMetric};
pub(crate) use payload::{read_body, read_query};
use payload::{Fields, GateRequest, Rollout};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// Who may ask: a member of the project, or one of its keys, that may read its services.
static CALLER: CallerGuard = CallerGuard::thrown(&[
    Check::Principal,
    Check::CanRead(
        "Service",
        "Evaluating a canary release gate requires permission to read Services in this project.",
    ),
]);

/// What the gate answers of a service there is none of, and of one its caller may not read
/// (`CANARY_GATE_SERVICE_NOT_FOUND_MESSAGE`).
const SERVICE_NOT_FOUND: &str = "Service not found. Check the serviceId and verify that your user or API key has access to this service in the project.";

/// What a server without a telemetry database answers.
const NO_TELEMETRY: &str =
    "This server is not connected to a ClickHouse database, so it cannot read the canary's telemetry.";

/// The gate's routes.
pub(crate) fn routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        .route("/canary-gate/evaluate", post(evaluate))
        .route("/canary-gate/flagger", post(flagger))
}

/// `POST /canary-gate/evaluate`.
async fn evaluate(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Response {
    ask(Asker::ArgoRollouts, &state, &headers, query, &body).await
}

/// `POST /canary-gate/flagger`.
async fn flagger(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Response {
    ask(Asker::Flagger, &state, &headers, query, &body).await
}

/// Whose names a request uses, and whose answer it wants.
#[derive(Debug, Clone, Copy)]
enum Asker {
    ArgoRollouts,
    Flagger,
}

/// What the gate is asked, once read.
struct Question {
    request: GateRequest,
    /// The canary Flagger's webhook says it asks of.
    flagger: Option<Rollout>,
}

impl Question {
    /// The question in `query` and `body` at `now`, or what to send instead.
    fn read(asker: Asker, query: &str, body: Fields, now: DateTime<Utc>) -> Result<Self, DbError> {
        let query = payload::read_query(query);
        let (flagger, fields) = match asker {
            Asker::ArgoRollouts => (None, payload::argo_rollouts_fields(query, body)),
            Asker::Flagger => {
                let (rollout, fields) = payload::flagger_fields(query, body);
                (Some(rollout), fields)
            }
        };
        let request = GateRequest::read(&fields, now).map_err(DbError::BadData)?;
        Ok(Self { request, flagger })
    }

    /// The comparison it asks for of the service called `service_id` in its caller's project.
    fn comparison(&self, project_id: Uuid, service_id: Uuid) -> Result<Comparison, DbError> {
        Comparison::of(&self.request, project_id, service_id).map_err(DbError::BadData)
    }

    /// Refuses a question about another project than its caller's.
    fn check_project(&self, project_id: Uuid) -> Result<(), DbError> {
        match &self.request.project_id {
            Some(id) if id.to_lowercase() != project_id.to_string() => Err(DbError::NotAuthorized(
                "You are not authorized to evaluate canary telemetry for another project."
                    .to_string(),
            )),
            _ => Ok(()),
        }
    }

    /// The gate's answer, by what `comparison`'s reads answered.
    fn answer(
        &self,
        comparison: &Comparison,
        telemetry: &Telemetry,
        now: DateTime<Utc>,
    ) -> (StatusCode, Map<String, Value>) {
        let request = &self.request;
        let analysis = analyzer::weigh(&comparison.metrics(telemetry), &request.thresholds);
        let gate = Gate::of(request, comparison, &analysis, now);
        match &self.flagger {
            Some(rollout) => gate.into_flagger_answer(rollout),
            None => gate.into_answer(request),
        }
    }
}

/// Why the gate has no answer.
enum Failure {
    /// What was asked, by whom, or of what service.
    Refused(DbError),
    /// The telemetry could not be read.
    Unread(ClickHouseError),
    /// There is no telemetry to read.
    NoTelemetry,
}

impl From<DbError> for Failure {
    fn from(error: DbError) -> Self {
        Self::Refused(error)
    }
}

impl Failure {
    fn answer(self, headers: &RequestHeaders) -> Response {
        match self {
            Self::Refused(error) => failed(error, request_id_of(headers)),
            Self::Unread(error) => unread(&error, request_id_of(headers)),
            Self::NoTelemetry => server_failure(NO_TELEMETRY, headers),
        }
    }
}

async fn ask(
    asker: Asker,
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    query: Option<String>,
    body: &Bytes,
) -> Response {
    let body = match payload::read_body(headers, body) {
        Ok(body) => body,
        Err(refusal) => return thrown(ExceptionCode::BadDataException, refusal),
    };
    let begun = Call::begin(&CALLER, state, headers, &HashMap::new(), &Bytes::new()).await;
    let call = match begun {
        Ok(call) => call,
        Err(refused) => return refused,
    };
    match decide(asker, &call, &query.unwrap_or_default(), body).await {
        Ok((status, answer)) => (status, Json(answer)).into_response(),
        Err(failure) => failure.answer(headers),
    }
}

async fn decide(
    asker: Asker,
    call: &Call,
    query: &str,
    body: Fields,
) -> Result<(StatusCode, Map<String, Value>), Failure> {
    let question = Question::read(asker, query, body, call.now)?;
    question.check_project(call.project_id)?;
    let service_id = readable_service(call, &question.request.service_id).await?;
    let comparison = question.comparison(call.project_id, service_id)?;
    let clickhouse = call.clickhouse.as_ref().ok_or(Failure::NoTelemetry)?;
    let telemetry = comparison.read(clickhouse).await.map_err(Failure::Unread)?;
    Ok(question.answer(&comparison, &telemetry, call.now))
}

/// The service called `id` in the call's project, read as the caller (`verifyServiceAccess`).
async fn readable_service(call: &Call, id: &str) -> Result<Uuid, DbError> {
    let not_found = || DbError::NotFound(SERVICE_NOT_FOUND.to_string());
    let id = Uuid::parse_str(id).map_err(|_| not_found())?;
    let props = InteractionProps {
        is_multi_tenant_request: false,
        ..call.props.clone()
    };
    call.service
        .find_one_by_id(table("Service")?, id, Some(&select(&["_id"])), &props)
        .await?
        .map(|_| id)
        .ok_or_else(not_found)
}

/// How the new release of a service fared beside the old one in `window`, by the gate's own
/// scorecard, for a caller that may read the service.
pub(crate) async fn compare(
    clickhouse: &ClickHouseClient,
    window: ServiceWindow,
    versions: &ComparedVersions,
) -> Result<ReleaseComparison, ClickHouseError> {
    let comparison = Comparison::between(window, versions);
    let telemetry = comparison.read(clickhouse).await?;
    let thresholds = Thresholds::default();
    let analysis = analyzer::weigh(&comparison.metrics(&telemetry), &thresholds);
    let [baseline, canary] = comparison.traffic(&telemetry);
    let names = |ids: Vec<&str>| -> Vec<String> { ids.into_iter().map(str::to_string).collect() };
    Ok(ReleaseComparison {
        verdict: match analysis.verdict {
            Verdict::Pass => ReleaseVerdict::Pass,
            Verdict::Marginal => ReleaseVerdict::Marginal,
            Verdict::Fail => ReleaseVerdict::Fail,
            Verdict::InsufficientData => ReleaseVerdict::InsufficientData,
        },
        score: analysis.score,
        pass_threshold: thresholds.pass,
        critical_failures: names(analysis.critical_failures),
        critical_without_data: names(analysis.critical_without_data),
        worse: analysis
            .findings
            .into_iter()
            .filter(|finding| finding.status == MetricStatus::Degraded)
            .map(|finding| WorseMetric {
                id: finding.id.to_string(),
                explanation: finding.explanation,
            })
            .collect(),
        baseline,
        canary,
        summary: analysis.summary,
    })
}

/// A read of the telemetry that failed, with why where the server knows it; anything else is kept
/// in its log.
fn unread(error: &ClickHouseError, request_id: Option<&str>) -> Response {
    let why = Unread::of(error).unwrap_or(Unread {
        code: ExceptionCode::ServerException,
        message: String::new(),
        retry_after: None,
    });
    tracing::error!(
        request_id = request_id.unwrap_or(""),
        error = %error,
        "a canary's telemetry could not be read"
    );
    wire_answer(build_error_response(
        why.code,
        &why.message,
        ErrorField::Error,
        None,
        request_id,
        why.retry_after,
    ))
}
