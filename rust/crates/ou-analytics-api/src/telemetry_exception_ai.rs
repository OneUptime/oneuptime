//! The OneUptime AI buttons of an exception's page (`TelemetryExceptionAPI`), answered where
//! the exception is read as its reader may read it:
//!
//! - `GET /telemetry-exception/ai-fix-readiness/{telemetryExceptionId}`: whether OneUptime AI
//!   can fix the exception - an LLM provider it may use, a repository its code resolves to, a
//!   Runner online to work in it (`TelemetryExceptionService.getAIFixReadiness`, the checks of
//!   [`CodeFixReadiness`]);
//! - `POST /telemetry-exception/similar-ai-check/{telemetryExceptionId}`: OneUptime AI's
//!   verdict on each similar exception - a duplicate, related or different, and why
//!   (`ExceptionDuplicateChecker`). With none similar, no model is asked; asked again about the
//!   same exceptions with the same counts, the verdicts kept are answered and nothing is spent.
//!   The call goes through the project's [`ProjectLlm`]: Enable AI, its provider, AI credits,
//!   daily limits and the AI Log apply. A caller that accepts `application/x-ndjson` reads
//!   each step as it starts and ends ([`crate::telemetry_ai`]).

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{FromRef, Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{middleware, Json, Router};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_ai::ai_context::{read_project_ai_context, with_project_ai_context};
use ou_ai::code_task::readiness::CodeFixReadiness;
use ou_ai::telemetry_ai::{
    build_exception_duplicate_check_prompt, parse_exception_duplicate_check_response,
    read_duplicate_verdicts, DuplicateCheckException, DuplicateVerdict,
    EXCEPTION_DUPLICATE_CHECK_FEATURE, EXCEPTION_DUPLICATE_CHECK_SYSTEM_PROMPT,
};
use ou_ai::{AiLogRequest, LLMMessage, ProjectLlm, INTERACTIVE_AI_GENERATION_TIMEOUT_MS};
use ou_base_api::router::route_error_answer;
use ou_base_api::session_token::is_uuid_text;
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::DbError;
use ou_wire::WireErrorResponse;
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

use crate::base_api::schema_table;
use crate::caller::RequestCaller;
use crate::scope::{CallerContext, OperationKind};
use crate::telemetry_ai::{
    stream_answer, wants_stream, AnswerCache, Progress, ProgressStep, StepDetail, StepId,
    StepStatus, StreamFailure,
};
use crate::telemetry_api::authorize_guarded_reader;
use crate::telemetry_exception_api::{
    find_similar_with_evidence, require_pg_pool, service_allowed, ExceptionWithHeads,
    SimilarWithEvidence,
};
use crate::{
    attach_request_id, current_request_id, AnalyticsApiError, AnalyticsApiState, RouteError,
};

/// Where the duplicate check's verdicts are kept (`EXCEPTION_DUPLICATE_CHECK_CACHE_NAMESPACE`).
pub const EXCEPTION_DUPLICATE_CHECK_CACHE_NAMESPACE: &str = "exception-ai-duplicate-check";

/// For a week: whether two exceptions are the same bug does not change daily
/// (`EXCEPTION_DUPLICATE_CHECK_CACHE_SECONDS`).
pub const EXCEPTION_DUPLICATE_CHECK_CACHE_SECONDS: u64 = 7 * 24 * 60 * 60;

/// OneUptime AI answered with no verdicts it could read.
pub const AI_NO_ANSWER_MESSAGE: &str = "OneUptime AI did not return an answer. Please try again.";

/// An exception the reader may not read, or that is not there (`getAIFixReadinessAndRepository`).
pub const TELEMETRY_EXCEPTION_NOT_FOUND_MESSAGE: &str = "Telemetry Exception not found";

/// The table whose read permissions an exception's reader needs: the same as the
/// exceptions' own (`TelemetryException`'s read access).
const EXCEPTIONS_TABLE: &str = "ExceptionItemV3";

/// What the exception's AI routes read.
#[derive(Clone)]
pub struct TelemetryExceptionAiState {
    analytics: Arc<AnalyticsApiState>,
    llm: Arc<dyn ProjectLlm>,
    products: ServerProducts,
    readiness: Arc<CodeFixReadiness>,
    answers: AnswerCache,
}

impl TelemetryExceptionAiState {
    /// The routes' state: `analytics` tells callers apart and reads the exceptions, `llm` is
    /// how every AI call of a project reaches its provider, `products` says whether
    /// Exceptions is switched on, `readiness` reads the checks of a fix. The duplicate check's
    /// verdicts are kept in `analytics`' cache.
    pub fn new(
        analytics: Arc<AnalyticsApiState>,
        llm: Arc<dyn ProjectLlm>,
        products: ServerProducts,
        readiness: Arc<CodeFixReadiness>,
    ) -> Self {
        let answers = AnswerCache::new(Arc::clone(analytics.cache.backend()));
        Self {
            analytics,
            llm,
            products,
            readiness,
            answers,
        }
    }
}

/// Nothing of the stores is printed.
impl fmt::Debug for TelemetryExceptionAiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelemetryExceptionAiState")
            .field("products", &self.products)
            .field("readiness", &self.readiness)
            .finish_non_exhaustive()
    }
}

impl FromRef<TelemetryExceptionAiState> for Arc<AnalyticsApiState> {
    fn from_ref(state: &TelemetryExceptionAiState) -> Self {
        Arc::clone(&state.analytics)
    }
}

/// The exception's AI routes, to nest under `/api` beside [`crate::analytics_router`].
pub fn build_telemetry_exception_ai_router(state: TelemetryExceptionAiState) -> Router {
    Router::new()
        .route(
            "/telemetry-exception/ai-fix-readiness/{id}",
            get(ai_fix_readiness),
        )
        .route(
            "/telemetry-exception/similar-ai-check/{id}",
            post(similar_ai_check),
        )
        .with_state(state)
        .layer(middleware::from_fn(attach_request_id))
}

/// What a route refuses or fails with, in Node's words: its own refusals and its reads', or
/// the project's AI's and the server's products'.
#[derive(Debug)]
enum AiRouteError {
    Analytics(AnalyticsApiError),
    Db(DbError),
}

impl From<AnalyticsApiError> for AiRouteError {
    fn from(error: AnalyticsApiError) -> Self {
        Self::Analytics(error)
    }
}

impl From<DbError> for AiRouteError {
    fn from(error: DbError) -> Self {
        Self::Db(error)
    }
}

impl AiRouteError {
    /// The error handler's answer (`next(err)`): the reason in `error` - or in `message`, for
    /// `UserMiddleware`'s own refusals - at its status.
    fn into_answer(self) -> Response {
        match self {
            Self::Analytics(error) => RouteError::from(error).into_response(),
            Self::Db(error) => wire(route_error_answer(&error, current_request_id().as_deref())),
        }
    }

    /// The stream's last line (`describeStreamError`): a refusal in its own words and status,
    /// a failure as the unexplained-failure sentence, its detail kept in the log.
    fn into_stream_failure(self, request_id: Option<&str>) -> StreamFailure {
        let detail = match self {
            Self::Analytics(AnalyticsApiError::Internal(detail))
            | Self::Db(DbError::Database(detail)) => detail,
            Self::Analytics(error) => {
                return StreamFailure::refused(
                    error.exception_code(),
                    &error.to_string(),
                    request_id,
                )
            }
            Self::Db(error) => {
                return StreamFailure::refused(
                    error.exception_code(),
                    &error.to_string(),
                    request_id,
                )
            }
        };
        let failure = StreamFailure::unexplained(500, request_id);
        tracing::error!(
            error = %detail,
            reference = failure.reference.as_deref().unwrap_or(""),
            "Telemetry AI stream failed"
        );
        failure
    }
}

/// An answer in Node's error shape; `Retry-After` in whole seconds, when it says one.
fn wire(answer: WireErrorResponse) -> Response {
    let status = StatusCode::from_u16(answer.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let retry_after = answer
        .retry_after
        .as_deref()
        .and_then(|seconds| HeaderValue::from_str(seconds).ok());
    let mut response = (status, Json(Value::Object(answer.body))).into_response();
    if let Some(seconds) = retry_after {
        response
            .headers_mut()
            .insert(axum::http::header::RETRY_AFTER, seconds);
    }
    response
}

/// `TelemetryExceptionAPI.readExceptionId`: the path's id, a UUID as Node writes them.
fn read_exception_id(raw: &str) -> Result<Uuid, AnalyticsApiError> {
    if raw.is_empty() {
        return Err(AnalyticsApiError::BadData(
            "Telemetry Exception ID is required".to_string(),
        ));
    }
    Uuid::parse_str(raw)
        .ok()
        .filter(|_| is_uuid_text(raw))
        .ok_or_else(|| AnalyticsApiError::BadData("Invalid Telemetry Exception ID".to_string()))
}

/// The project a caller's read is held to, as an id.
fn project_uuid(project_id: &str) -> Result<Uuid, AnalyticsApiError> {
    Uuid::parse_str(project_id)
        .map_err(|_| AnalyticsApiError::BadData("Invalid Project ID".to_string()))
}

/// Who is asking, as `UserMiddleware` tells them apart - its own refusals are answered before
/// anything else, as Node's middleware answers them - with what they may read of the
/// exceptions.
async fn reader_of(caller: &RequestCaller) -> Result<CallerContext, AnalyticsApiError> {
    caller
        .caller_for(None, schema_table(EXCEPTIONS_TABLE)?, OperationKind::Read)
        .await
}

/// The reader, held to the exceptions they may read (`TelemetryExceptionService`'s read
/// permissions): the project, and the services, they may read them in.
fn authorize(
    reader: CallerContext,
) -> Result<(CallerContext, String, crate::scope::TelemetryReadScope), AnalyticsApiError> {
    authorize_guarded_reader(
        reader,
        schema_table(EXCEPTIONS_TABLE)?,
        "Invalid Project ID",
    )
}

// ============================================================================
// GET /telemetry-exception/ai-fix-readiness/{telemetryExceptionId}
// ============================================================================

async fn ai_fix_readiness(
    State(state): State<TelemetryExceptionAiState>,
    caller: RequestCaller,
    Path(id): Path<String>,
) -> Response {
    match fix_readiness(&state, &caller, &id).await {
        Ok(readiness) => (StatusCode::OK, Json(readiness)).into_response(),
        Err(error) => error.into_answer(),
    }
}

/// `TelemetryExceptionService.getAIFixReadiness`: the exception as its reader may read it,
/// then the checks, for its project, its stack trace and its service.
async fn fix_readiness(
    state: &TelemetryExceptionAiState,
    caller: &RequestCaller,
    id: &str,
) -> Result<Value, AiRouteError> {
    let reader = reader_of(caller).await?;
    let exception_id = read_exception_id(id)?;
    let (_reader, project_id, scope) = authorize(reader)?;
    let project = project_uuid(&project_id)?;
    let pool = require_pg_pool(&state.analytics)?;
    let row = sqlx::query(
        r#"SELECT "stackTrace", "primaryEntityId"
           FROM "TelemetryException"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(exception_id)
    .bind(project)
    .fetch_optional(pool)
    .await
    .map_err(|error| AnalyticsApiError::Internal(error.to_string()))?;
    let service_filter = scope.to_service_filter(None, None);
    let exception = row
        .map(|row| {
            Ok::<_, sqlx::Error>((
                row.try_get::<Option<String>, _>("stackTrace")?,
                row.try_get::<Uuid, _>("primaryEntityId")?,
            ))
        })
        .transpose()
        .map_err(|error| AnalyticsApiError::Internal(error.to_string()))?
        .filter(|(_, service)| service_allowed(&service_filter, &service.to_string()));
    let Some((stack_trace, service)) = exception else {
        return Err(
            AnalyticsApiError::BadData(TELEMETRY_EXCEPTION_NOT_FOUND_MESSAGE.to_string()).into(),
        );
    };
    let readiness = state
        .readiness
        .exception_readiness(project, stack_trace.as_deref(), Some(service))
        .await?;
    Ok(readiness.to_json())
}

// ============================================================================
// POST /telemetry-exception/similar-ai-check/{telemetryExceptionId}
// ============================================================================

async fn similar_ai_check(
    State(state): State<TelemetryExceptionAiState>,
    caller: RequestCaller,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let reader = match reader_of(&caller).await {
        Ok(reader) => reader,
        Err(error) => return AiRouteError::from(error).into_answer(),
    };
    // Refused before anything is read (`ServerProductRoutes.refuseWhileOff`).
    if let Err(error) = state
        .products
        .assert_product_is_on(ProductKey::Exceptions)
        .await
    {
        return AiRouteError::from(error).into_answer();
    }
    let exception_id = match read_exception_id(&id) {
        Ok(exception_id) => exception_id,
        Err(error) => return AiRouteError::from(error).into_answer(),
    };
    // From here on, what the run meets is the stream's last line (`runTelemetryAiStream`).
    if wants_stream(query.as_deref(), &headers) {
        let request_id = current_request_id();
        return stream_answer(move |progress| async move {
            check_duplicates(&state, reader, exception_id, &progress)
                .await
                .map_err(|error| error.into_stream_failure(request_id.as_deref()))
        });
    }
    match check_duplicates(&state, reader, exception_id, &Progress::none()).await {
        Ok(result) => (StatusCode::OK, Json(Value::Object(result))).into_response(),
        Err(error) => error.into_answer(),
    }
}

/// An exception as the prompt describes it (`toCheckException`).
fn to_check_exception(exception: &ExceptionWithHeads) -> DuplicateCheckException {
    DuplicateCheckException {
        telemetry_exception_id: exception.id.clone(),
        exception_type: exception.exception_type.clone(),
        message: exception.message.clone(),
        stack_trace: exception.stack_trace.clone(),
        occurrence_count: i64::from(exception.occurrence_count),
        is_resolved: exception.is_resolved,
        is_archived: exception.is_archived,
    }
}

/// What a check is written from (`ExceptionDuplicateChecker.getCacheKey`): the project, the
/// exception and each similar one, with their occurrence counts and states.
fn duplicate_check_cache_key(project_id: &str, found: &SimilarWithEvidence) -> String {
    let describe = |exception: &ExceptionWithHeads| {
        [
            exception.id.clone(),
            exception.occurrence_count.to_string(),
            if exception.is_resolved {
                "resolved"
            } else {
                ""
            }
            .to_string(),
            if exception.is_archived {
                "archived"
            } else {
                ""
            }
            .to_string(),
        ]
        .join("|")
    };
    let mut parts = vec![project_id.to_string(), describe(&found.target)];
    parts.extend(
        found
            .similar
            .iter()
            .map(|(_, exception)| describe(exception)),
    );
    AnswerCache::key(&parts)
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `{ similar, verdicts, generatedAt }`, as the Dashboard reads them.
fn duplicate_check_result(
    similar: Vec<Value>,
    verdicts: &[DuplicateVerdict],
    generated_at: DateTime<Utc>,
) -> Map<String, Value> {
    let mut result = Map::new();
    result.insert("similar".to_string(), Value::Array(similar));
    result.insert(
        "verdicts".to_string(),
        Value::Array(verdicts.iter().map(DuplicateVerdict::to_json).collect()),
    );
    result.insert("generatedAt".to_string(), json!(iso(generated_at)));
    result
}

/// `ExceptionDuplicateChecker.check`: the similar exceptions, found as the person asking, then
/// OneUptime AI's verdict on each - none asked for when none is similar, the kept ones when
/// the same exceptions were checked with the same counts.
async fn check_duplicates(
    state: &TelemetryExceptionAiState,
    reader: CallerContext,
    exception_id: Uuid,
    progress: &Progress,
) -> Result<Map<String, Value>, AiRouteError> {
    progress.report(ProgressStep::new(
        StepId::ReadSimilarExceptions,
        StepStatus::Running,
    ));
    let (reader, project_id, scope) = authorize(reader)?;
    let pool = require_pg_pool(&state.analytics)?;
    let found = find_similar_with_evidence(
        pool,
        &project_id,
        &exception_id.to_string(),
        &scope.to_service_filter(None, None),
    )
    .await?;
    let similar: Vec<Value> = found
        .similar
        .iter()
        .map(|(similar, _)| similar.clone())
        .collect();
    progress.report(
        ProgressStep::new(StepId::ReadSimilarExceptions, StepStatus::Done)
            .with_detail(StepDetail::count(similar.len())),
    );
    if similar.is_empty() {
        progress.report(ProgressStep::new(
            StepId::CompareExceptions,
            StepStatus::Skipped,
        ));
        return Ok(duplicate_check_result(similar, &[], Utc::now()));
    }

    let project = project_uuid(&project_id)?;
    // After the person's own reads.
    state.llm.assert_project_ai_enabled(project).await?;

    // The same exception and the same similar ones, with the same counts, as the last check:
    // the same verdicts, kept - checking again spends nothing until a new occurrence arrives.
    let cache_key = duplicate_check_cache_key(&project_id, &found);
    if let Some(cached) = state
        .answers
        .get(EXCEPTION_DUPLICATE_CHECK_CACHE_NAMESPACE, &cache_key)
        .await
    {
        let listed: HashSet<&str> = found
            .similar
            .iter()
            .map(|(_, exception)| exception.id.as_str())
            .collect();
        // Only about the exceptions listed now.
        let verdicts: Vec<DuplicateVerdict> = read_duplicate_verdicts(cached.get("verdicts"))
            .into_iter()
            .filter(|verdict| listed.contains(verdict.telemetry_exception_id.as_str()))
            .collect();
        progress.report(
            ProgressStep::new(StepId::CompareExceptions, StepStatus::Done).with_detail(
                StepDetail {
                    from_cache: Some(true),
                    ..StepDetail::count(verdicts.len())
                },
            ),
        );
        let generated_at = cached
            .get("generatedAt")
            .and_then(Value::as_str)
            .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
            .map_or_else(Utc::now, |at| at.with_timezone(&Utc));
        return Ok(duplicate_check_result(similar, &verdicts, generated_at));
    }

    progress.report(
        ProgressStep::new(StepId::CompareExceptions, StepStatus::Running)
            .with_detail(StepDetail::count(similar.len())),
    );
    let candidates: Vec<DuplicateCheckException> = found
        .similar
        .iter()
        .map(|(_, exception)| to_check_exception(exception))
        .collect();
    let ai_context = read_project_ai_context(pool, project).await;
    let mut request = AiLogRequest::new(
        project,
        EXCEPTION_DUPLICATE_CHECK_FEATURE,
        vec![
            LLMMessage::system(with_project_ai_context(
                EXCEPTION_DUPLICATE_CHECK_SYSTEM_PROMPT,
                ai_context.as_deref(),
            )),
            LLMMessage::user(build_exception_duplicate_check_prompt(
                &to_check_exception(&found.target),
                &candidates,
            )),
        ],
    );
    request.max_tokens = Some(1000);
    request.temperature = Some(0.1);
    request.request_timeout_in_ms = Some(INTERACTIVE_AI_GENERATION_TIMEOUT_MS);
    request.request_retries = Some(0);
    request.store_content_previews = false;
    request.user_id = reader
        .user_id
        .as_deref()
        .and_then(|user| Uuid::parse_str(user).ok());
    let response = state.llm.execute_with_logging(request).await?;
    let verdicts = parse_exception_duplicate_check_response(&response.content, &candidates)
        .ok_or_else(|| AnalyticsApiError::BadData(AI_NO_ANSWER_MESSAGE.to_string()))?;
    let generated_at = Utc::now();
    state
        .answers
        .set(
            EXCEPTION_DUPLICATE_CHECK_CACHE_NAMESPACE,
            &cache_key,
            &json!({
                "verdicts": verdicts.iter().map(DuplicateVerdict::to_json).collect::<Vec<_>>(),
                "generatedAt": iso(generated_at),
            }),
            Duration::from_secs(EXCEPTION_DUPLICATE_CHECK_CACHE_SECONDS),
        )
        .await;
    progress.report(
        ProgressStep::new(StepId::CompareExceptions, StepStatus::Done)
            .with_detail(StepDetail::count(verdicts.len())),
    );
    Ok(duplicate_check_result(similar, &verdicts, generated_at))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exception_id_is_a_uuid_as_node_writes_them() {
        assert!(read_exception_id("6f1c1d4e-1c1b-4c1a-9c1a-1c1b1c1d1e1f").is_ok());
        for refused in ["", "6f1c1d4e1c1b4c1a9c1a1c1b1c1d1e1f", "not-an-id"] {
            assert!(
                matches!(
                    read_exception_id(refused),
                    Err(AnalyticsApiError::BadData(_))
                ),
                "{refused}"
            );
        }
    }
}
