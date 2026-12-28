//! The OneUptime AI buttons of an exception's page (`TelemetryExceptionAPI`), answered where
//! the exception is read as its reader may read it:
//!
//! - `GET /telemetry-exception/ai-fix-readiness/{telemetryExceptionId}`: whether OneUptime AI
//!   can fix the exception - an LLM provider it may use, a repository its code resolves to, a
//!   Runner online to work in it (`TelemetryExceptionService.getAIFixReadiness`, the checks of
//!   [`CodeFixReadiness`]);
//! - `POST /telemetry-exception/create-ai-agent-task/{telemetryExceptionId}`: OneUptime AI put
//!   to work on it - a fix, a regression test or better handling ([`ExceptionFixes::start`]);
//! - `GET /telemetry-exception/get-ai-agent-task/{telemetryExceptionId}`: how the latest task
//!   of each kind stands ([`ExceptionFixes::latest_tasks`]);
//! - `POST /telemetry-exception/similar-ai-check/{telemetryExceptionId}`: OneUptime AI's
//!   verdict on each similar exception - a duplicate, related or different, and why
//!   (`ExceptionDuplicateChecker`). With none similar, no model is asked; asked again about the
//!   same exceptions with the same counts, the verdicts kept are answered and nothing is spent.
//!   daily limits and the AI Log apply.
//! - `POST /telemetry-exception/ai-explanation/{telemetryExceptionId}`: OneUptime AI's
//!   explanation of the exception - what happened, the likely root cause and a fix - written
//!   from the exception, its latest occurrence, the trace and the logs around it and the
//!   deploys of its service, each read as the person asking may read it, and kept on the
//!   exception (`ExceptionExplainer`).
//! - `POST /telemetry-exception/ai-digest`: what is new or came back in the last day, summed
//!   up for the Exceptions page (`ExceptionDigester`); with nothing new, no model is asked.
//!
//! Every model call goes through the project's [`ProjectLlm`]: Enable AI, its provider, AI
//! credits, daily limits and the AI Log apply. A caller that accepts `application/x-ndjson`
//! reads each step as it starts and ends ([`crate::telemetry_ai`]).

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{FromRef, Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{middleware, Json, Router};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_ai::ai_context::{read_project_ai_context, with_project_ai_context};
use ou_ai::code_fix::exception_fix::{read_task_type, ExceptionFixes, ExceptionToFix};
use ou_ai::code_task::readiness::{CodeFixReadiness, ExceptionTrace};
use ou_ai::code_task::FileOwners;
use ou_ai::stack_frame_enricher::{enrich, EnrichInput};
use ou_ai::telemetry_ai::digest::{
    build_exception_digest_prompt, parse_exception_digest_response, read_exception_ai_digest,
    DigestException, DigestKind, ExceptionDigest, EXCEPTION_DIGEST_CACHE_NAMESPACE,
    EXCEPTION_DIGEST_FEATURE, EXCEPTION_DIGEST_SYSTEM_PROMPT, EXCEPTION_DIGEST_WINDOW_HOURS,
    MAX_DIGEST_EXCEPTIONS,
};
use ou_ai::telemetry_ai::explanation::{
    build_exception_explanation_prompt, parse_exception_explanation_response,
    pick_explanation_span_attributes, read_change_version_and_commit, ExceptionExplanationEvidence,
    ExplanationChange, ExplanationLog, ExplanationOccurrence, ExplanationSpan,
    EXCEPTION_EXPLANATION_FEATURE, EXCEPTION_EXPLANATION_SYSTEM_PROMPT, MAX_PROMPT_CHANGES,
    MAX_PROMPT_LOGS, MAX_PROMPT_LOG_LENGTH, MAX_PROMPT_SPANS,
};
use ou_ai::telemetry_ai::{
    build_exception_duplicate_check_prompt, parse_exception_duplicate_check_response,
    read_duplicate_verdicts, DuplicateCheckException, DuplicateVerdict,
    EXCEPTION_DUPLICATE_CHECK_FEATURE, EXCEPTION_DUPLICATE_CHECK_SYSTEM_PROMPT,
};
use ou_ai::{AiLogRequest, LLMMessage, ProjectLlm, INTERACTIVE_AI_GENERATION_TIMEOUT_MS};
use ou_base_api::router::route_error_answer;
use ou_base_api::session_token::is_uuid_text;
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_db_ch::SortOrder;
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::{DbError, InteractionProps, PgService};
use ou_wire::WireErrorResponse;
use serde_json::{json, Map, Value};
use sqlx::{Postgres, QueryBuilder, Row};
use uuid::Uuid;

use crate::audit_log_access::interaction_props_for_caller;
use crate::base_api::{find_as_caller, schema_table};
use crate::caller::RequestCaller;
use crate::scope::{CallerContext, OperationKind, TelemetryServiceFilter};
use crate::telemetry_ai::{
    stream_answer, wants_stream, AnswerCache, Progress, ProgressStep, StepDetail, StepId,
    StepStatus, StreamFailure,
};
use crate::telemetry_api::authorize_guarded_reader;
use crate::telemetry_exception_api::{
    find_similar_with_evidence, group_fingerprints_of, push_pg_service_filter, require_pg_pool,
    service_allowed, ExceptionWithHeads, SimilarWithEvidence, SIMILAR_EXCEPTION_NOT_FOUND_MESSAGE,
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

/// The same, of the exception whose tasks are asked for.
pub const TELEMETRY_EXCEPTION_NOT_FOUND_OR_NO_ACCESS_MESSAGE: &str =
    "Telemetry Exception not found (or you do not have access to it).";

/// A server that starts no AI fixes.
const NO_FIXES_MESSAGE: &str = "This OneUptime server starts no AI fixes of exceptions.";

/// The table whose read permissions an exception's reader needs: the same as the
/// exceptions' own (`TelemetryException`'s read access).
const EXCEPTIONS_TABLE: &str = "ExceptionItemV3";

/// What the exception's AI routes read.
#[derive(Clone)]
pub struct TelemetryExceptionAiState {
    analytics: Arc<AnalyticsApiState>,
    db: Arc<PgService>,
    llm: Arc<dyn ProjectLlm>,
    products: ServerProducts,
    readiness: Arc<CodeFixReadiness>,
    answers: AnswerCache,
    fixes: Option<ExceptionFixes>,
}

impl TelemetryExceptionAiState {
    /// The routes' state: `analytics` tells callers apart and reads the exceptions and their
    /// telemetry, `db` reads services as the person asking may read them and keeps an
    /// explanation on its exception, `llm` is how every AI call of a project reaches its
    /// provider, `products` says whether Exceptions is switched on, `readiness` reads the
    /// checks of a fix. The verdicts and digests written are kept in `analytics`' cache.
    pub fn new(
        analytics: Arc<AnalyticsApiState>,
        db: Arc<PgService>,
        llm: Arc<dyn ProjectLlm>,
        products: ServerProducts,
        readiness: Arc<CodeFixReadiness>,
    ) -> Self {
        let answers = AnswerCache::new(Arc::clone(analytics.cache.backend()));
        Self {
            analytics,
            db,
            llm,
            products,
            readiness,
            answers,
            fixes: None,
        }
    }

    /// Puts OneUptime AI to work on an exception with `fixes`, and reads how its tasks stand.
    #[must_use]
    pub fn with_fixes(mut self, fixes: ExceptionFixes) -> Self {
        self.fixes = Some(fixes);
        self
    }

    fn fixes(&self) -> Result<&ExceptionFixes, AiRouteError> {
        self.fixes
            .as_ref()
            .ok_or_else(|| AnalyticsApiError::BadData(NO_FIXES_MESSAGE.to_string()).into())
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
            "/telemetry-exception/create-ai-agent-task/{id}",
            post(create_ai_agent_task),
        )
        .route(
            "/telemetry-exception/get-ai-agent-task/{id}",
            get(get_ai_agent_task),
        )
        .route(
            "/telemetry-exception/similar-ai-check/{id}",
            post(similar_ai_check),
        )
        .route(
            "/telemetry-exception/ai-explanation/{id}",
            post(ai_explanation),
        )
        .route("/telemetry-exception/ai-digest", post(ai_digest))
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
pub(crate) fn wire(answer: WireErrorResponse) -> Response {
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

/// A run's answer: to a caller that reads the stream, each step as it starts and ends, then
/// the result or the refusal as the last line (`runTelemetryAiStream`); to any other, the
/// result, or the refusal at its status.
async fn answered<F, Fut>(query: Option<&str>, headers: &HeaderMap, run: F) -> Response
where
    F: FnOnce(Progress) -> Fut,
    Fut: Future<Output = Result<Map<String, Value>, AiRouteError>> + Send + 'static,
{
    if wants_stream(query, headers) {
        let request_id = current_request_id();
        return stream_answer(move |progress| {
            let running = run(progress);
            async move {
                running
                    .await
                    .map_err(|error| error.into_stream_failure(request_id.as_deref()))
            }
        });
    }
    match run(Progress::none()).await {
        Ok(result) => (StatusCode::OK, Json(Value::Object(result))).into_response(),
        Err(error) => error.into_answer(),
    }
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

/// The reader who asks AI for something about the exceptions: refused, before anything is read,
/// while Exceptions is switched off on this server (`ServerProductRoutes.refuseWhileOff`).
async fn asker_of(
    state: &TelemetryExceptionAiState,
    caller: &RequestCaller,
) -> Result<CallerContext, AiRouteError> {
    let reader = reader_of(caller).await?;
    let exceptions = ProductKey::Exceptions;
    state.products.assert_product_is_on(exceptions).await?;
    Ok(reader)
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
    let (_, exception) =
        read_exception(state, reader, id, TELEMETRY_EXCEPTION_NOT_FOUND_MESSAGE).await?;
    let readiness = state
        .readiness
        .exception_readiness(exception.project_id, exception.trace())
        .await?;
    Ok(readiness.to_json())
}

/// The exception `id` as `reader` may read it, and what they may do; `missing` for one that is
/// not there, or that they may not read.
async fn read_exception(
    state: &TelemetryExceptionAiState,
    reader: CallerContext,
    id: &str,
    missing: &str,
) -> Result<(InteractionProps, ExceptionToFix), AiRouteError> {
    let exception_id = read_exception_id(id)?;
    let (reader, project_id, scope) = authorize(reader)?;
    let project = project_uuid(&project_id)?;
    let pool = require_pg_pool(&state.analytics)?;
    let internal = |error: sqlx::Error| AnalyticsApiError::Internal(error.to_string());
    let row = sqlx::query(
        r#"SELECT "stackTrace", "primaryEntityId", "message", "exceptionType", "isResolved",
                  "isArchived", "aiFixDeclinedAt" IS NOT NULL AS "isFixDeclined",
                  "firstSeenInRelease", "lastSeenInRelease"
           FROM "TelemetryException"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(exception_id)
    .bind(project)
    .fetch_optional(pool)
    .await
    .map_err(internal)?;
    let service_filter = scope.to_service_filter(None, None);
    let exception = row
        .map(|row| {
            let text = |column: &str| {
                row.try_get::<Option<String>, _>(column)
                    .map(Option::unwrap_or_default)
            };
            let is_set = |column: &str| {
                row.try_get::<Option<bool>, _>(column)
                    .map(Option::unwrap_or_default)
            };
            Ok::<_, sqlx::Error>(ExceptionToFix {
                id: exception_id,
                project_id: project,
                message: text("message")?,
                exception_type: text("exceptionType")?,
                stack_trace: row.try_get("stackTrace")?,
                service_id: Some(row.try_get("primaryEntityId")?),
                first_seen_in_release: row.try_get("firstSeenInRelease")?,
                last_seen_in_release: row.try_get("lastSeenInRelease")?,
                is_resolved: is_set("isResolved")?,
                is_archived: is_set("isArchived")?,
                is_fix_declined: is_set("isFixDeclined")?,
            })
        })
        .transpose()
        .map_err(internal)?
        .filter(|exception| {
            exception
                .service_id
                .is_some_and(|service| service_allowed(&service_filter, &service.to_string()))
        })
        .ok_or_else(|| AnalyticsApiError::BadData(missing.to_string()))?;
    // Who may ask AI to work in a repository is read off the person's own permissions.
    let props = reader.interaction_props.ok_or_else(|| {
        AnalyticsApiError::Internal("the reader of an exception has no permissions".to_string())
    })?;
    Ok((props, exception))
}

// ============================================================================
// POST /telemetry-exception/create-ai-agent-task/{telemetryExceptionId}
// GET /telemetry-exception/get-ai-agent-task/{telemetryExceptionId}
// ============================================================================

/// `createAIAgentTask`: `{ taskType? }` in, the task's id out - as `aiAgentTaskId`, the name the
/// Dashboard opens it by, and as `aiRunId`.
async fn create_ai_agent_task(
    State(state): State<TelemetryExceptionAiState>,
    caller: RequestCaller,
    Path(id): Path<String>,
    body: Option<Json<Value>>,
) -> Response {
    let created = async {
        let asker = asker_of(&state, &caller).await?;
        let (props, exception) =
            read_exception(&state, asker, &id, TELEMETRY_EXCEPTION_NOT_FOUND_MESSAGE).await?;
        let task_type = read_task_type(body.as_ref().and_then(|body| body.get("taskType")))?;
        let run_id = state.fixes()?.start(&props, &exception, task_type).await?;
        Ok::<_, AiRouteError>(json!({
            "aiAgentTaskId": run_id,
            "aiRunId": run_id,
            "taskType": task_type.as_str(),
        }))
    }
    .await;
    match created {
        Ok(created) => (StatusCode::OK, Json(created)).into_response(),
        Err(error) => error.into_answer(),
    }
}

/// `getAIAgentTaskForException`.
async fn get_ai_agent_task(
    State(state): State<TelemetryExceptionAiState>,
    caller: RequestCaller,
    Path(id): Path<String>,
) -> Response {
    let tasks = async {
        let reader = reader_of(&caller).await?;
        let missing = TELEMETRY_EXCEPTION_NOT_FOUND_OR_NO_ACCESS_MESSAGE;
        let (props, exception) = read_exception(&state, reader, &id, missing).await?;
        let tasks = state
            .fixes()?
            .latest_tasks(&props, exception.project_id, exception.id)
            .await?;
        Ok::<_, AiRouteError>(tasks)
    }
    .await;
    match tasks {
        Ok(tasks) => (StatusCode::OK, Json(tasks)).into_response(),
        Err(error) => error.into_answer(),
    }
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
    let reader = match asker_of(&state, &caller).await {
        Ok(reader) => reader,
        Err(error) => return error.into_answer(),
    };
    let exception_id = match read_exception_id(&id) {
        Ok(exception_id) => exception_id,
        Err(error) => return AiRouteError::from(error).into_answer(),
    };
    // From here on, what the run meets is the stream's last line (`runTelemetryAiStream`).
    answered(query.as_deref(), &headers, move |progress| async move {
        check_duplicates(&state, reader, exception_id, &progress).await
    })
    .await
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

// ============================================================================
// POST /telemetry-exception/ai-explanation/{telemetryExceptionId}
// ============================================================================

/// OneUptime AI wrote no explanation it could read.
pub const AI_NO_EXPLANATION_MESSAGE: &str =
    "OneUptime AI did not return an explanation. Please try again.";

/// The lock that keeps one explanation of an exception written at a time, so a double click
/// writes one (`Semaphore.lock`'s namespace; its key is the exception's id).
const EXPLANATION_LOCK_NAMESPACE: &str = "ExceptionExplainer.explain";

/// How long before the exception was first seen a deploy may have caused it
/// (`CHANGE_LOOKBACK_MS`).
const CHANGE_LOOKBACK_DAYS: i64 = 3;

/// The telemetry an explanation reads besides the occurrences, as `ou-schema-ir` names it.
const SPANS_TABLE: &str = "SpanItemV3";
const LOGS_TABLE: &str = "LogItemV3";
const CHANGES_TABLE: &str = "ChangeEventV1";

/// `ServiceType.OpenTelemetry`: an exception's entity that is a service.
const OPEN_TELEMETRY_SERVICE: &str = "OpenTelemetry";

/// Whether an entity of `kind` is a service: an OpenTelemetry one, or one of no type.
fn is_service_type(kind: Option<&str>) -> bool {
    kind.is_none_or(|kind| kind.is_empty() || kind == OPEN_TELEMETRY_SERVICE)
}

/// `value` when it holds any text (`value || undefined`).
fn filled(value: Option<&str>) -> Option<String> {
    value
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

async fn ai_explanation(
    State(state): State<TelemetryExceptionAiState>,
    caller: RequestCaller,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let reader = match asker_of(&state, &caller).await {
        Ok(reader) => reader,
        Err(error) => return error.into_answer(),
    };
    let exception_id = match read_exception_id(&id) {
        Ok(exception_id) => exception_id,
        Err(error) => return AiRouteError::from(error).into_answer(),
    };
    answered(query.as_deref(), &headers, move |progress| async move {
        explain(&state, &caller, reader, exception_id, &progress).await
    })
    .await
}

/// What `ExceptionExplainer.explain` reads of the exception.
#[derive(Debug, Clone)]
struct ExplainedException {
    id: Uuid,
    project_id: Uuid,
    primary_entity_id: Uuid,
    primary_entity_type: Option<String>,
    fingerprint: Option<String>,
    exception_type: Option<String>,
    message: Option<String>,
    stack_trace: Option<String>,
    environment: Option<String>,
    occurrence_count: i32,
    first_seen_at: Option<DateTime<Utc>>,
    last_seen_at: Option<DateTime<Utc>>,
    first_seen_in_release: Option<String>,
    last_seen_in_release: Option<String>,
    unhandled: bool,
    error_class: Option<String>,
    is_resolved: bool,
    regressed_at: Option<DateTime<Utc>>,
}

/// The exception `exception_id` of `project`, when the reader may read it in its service.
async fn read_explained_exception(
    pool: &sqlx::PgPool,
    project: Uuid,
    exception_id: Uuid,
    service_filter: &TelemetryServiceFilter,
) -> Result<Option<ExplainedException>, AnalyticsApiError> {
    let row = sqlx::query(
        r#"SELECT "_id", "projectId", "primaryEntityId", "primaryEntityType", "fingerprint",
                  "exceptionType", "message", "stackTrace", "environment", "occuranceCount",
                  "firstSeenAt", "lastSeenAt", "firstSeenInRelease", "lastSeenInRelease",
                  "unhandled", "errorClass", "isResolved", "regressedAt"
           FROM "TelemetryException"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(exception_id)
    .bind(project)
    .fetch_optional(pool)
    .await
    .map_err(|error| AnalyticsApiError::Internal(error.to_string()))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let exception = explained_exception(&row)
        .map_err(|error| AnalyticsApiError::Internal(error.to_string()))?;
    Ok(
        service_allowed(service_filter, &exception.primary_entity_id.to_string())
            .then_some(exception),
    )
}

fn explained_exception(row: &sqlx::postgres::PgRow) -> Result<ExplainedException, sqlx::Error> {
    Ok(ExplainedException {
        id: row.try_get("_id")?,
        project_id: row.try_get("projectId")?,
        primary_entity_id: row.try_get("primaryEntityId")?,
        primary_entity_type: row.try_get("primaryEntityType")?,
        fingerprint: row.try_get("fingerprint")?,
        exception_type: row.try_get("exceptionType")?,
        message: row.try_get("message")?,
        stack_trace: row.try_get("stackTrace")?,
        environment: row.try_get("environment")?,
        occurrence_count: row.try_get("occuranceCount")?,
        first_seen_at: row.try_get("firstSeenAt")?,
        last_seen_at: row.try_get("lastSeenAt")?,
        first_seen_in_release: row.try_get("firstSeenInRelease")?,
        last_seen_in_release: row.try_get("lastSeenInRelease")?,
        unhandled: row.try_get("unhandled")?,
        error_class: row.try_get("errorClass")?,
        is_resolved: row.try_get("isResolved")?,
        regressed_at: row.try_get("regressedAt")?,
    })
}

/// `ExceptionExplainer.explain`: the exception as the person asking may read it, then
/// OneUptime AI's explanation of it - what happened, why, and what to change - written from
/// what OneUptime holds about it, kept on the exception for the next person, and answered.
async fn explain(
    state: &TelemetryExceptionAiState,
    caller: &RequestCaller,
    reader: CallerContext,
    exception_id: Uuid,
    progress: &Progress,
) -> Result<Map<String, Value>, AiRouteError> {
    progress.report(ProgressStep::new(
        StepId::ReadException,
        StepStatus::Running,
    ));
    let (reader, project_id, scope) = authorize(reader)?;
    let project = project_uuid(&project_id)?;
    let mut update_props = interaction_props_for_caller(&reader);
    update_props.tenant_id = Some(project_id.clone());
    update_props.is_multi_tenant_request = false;
    update_props.is_read_only_credential |= !reader.can_write;
    let pg_table = ou_db_pg::find_table("TelemetryException").ok_or_else(|| {
        AnalyticsApiError::Internal("TelemetryException missing from Schema-IR".to_string())
    })?;
    let id_select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    if state
        .db
        .find_one_updatable_by_id(pg_table, exception_id, &id_select, &update_props)
        .await?
        .is_none()
    {
        return Err(
            AnalyticsApiError::NotFound(SIMILAR_EXCEPTION_NOT_FOUND_MESSAGE.to_string()).into(),
        );
    }
    let pool = require_pg_pool(&state.analytics)?;
    let exception = read_explained_exception(
        pool,
        project,
        exception_id,
        &scope.to_service_filter(None, None),
    )
    .await?
    .ok_or_else(|| AnalyticsApiError::NotFound(SIMILAR_EXCEPTION_NOT_FOUND_MESSAGE.to_string()))?;
    // Before any evidence is read or a token is spent.
    state.llm.assert_project_ai_enabled(project).await?;
    progress.report(ProgressStep::new(StepId::ReadException, StepStatus::Done));

    // One explanation at a time per exception: a double click writes one.
    let semaphore = Semaphore::from_backend(state.analytics.cache.backend().as_valkey());
    let lock = match semaphore
        .lock(LockRequest {
            lock_timeout: Some(Duration::from_millis(INTERACTIVE_AI_GENERATION_TIMEOUT_MS)),
            ..LockRequest::new(EXPLANATION_LOCK_NAMESPACE, exception_id.to_string())
        })
        .await
    {
        Ok(lock) => Some(lock),
        Err(error) => {
            tracing::debug!(
                "Could not take the explanation lock for exception {exception_id}; writing it anyway: {error}"
            );
            None
        }
    };
    let explained = write_explanation(state, caller, &reader, &exception, progress).await;
    if let Some(lock) = lock {
        if let Err(error) = semaphore.release(&lock).await {
            tracing::debug!("Could not release the explanation lock: {error}");
        }
    }
    explained
}

/// The explanation, asked of the project's AI, checked, kept on the exception and answered.
async fn write_explanation(
    state: &TelemetryExceptionAiState,
    caller: &RequestCaller,
    reader: &CallerContext,
    exception: &ExplainedException,
    progress: &Progress,
) -> Result<Map<String, Value>, AiRouteError> {
    let evidence = gather_evidence(state, caller, reader, exception, progress).await;
    let uses_restricted_evidence = !evidence.spans.is_empty()
        || !evidence.logs.is_empty()
        || !evidence.changes.is_empty()
        || evidence.code_owners.is_some();
    progress.report(ProgressStep::new(
        StepId::WriteExplanation,
        StepStatus::Running,
    ));
    let pool = require_pg_pool(&state.analytics)?;
    let ai_context = read_project_ai_context(pool, exception.project_id).await;
    let mut request = AiLogRequest::new(
        exception.project_id,
        EXCEPTION_EXPLANATION_FEATURE,
        vec![
            LLMMessage::system(with_project_ai_context(
                EXCEPTION_EXPLANATION_SYSTEM_PROMPT,
                ai_context.as_deref(),
            )),
            LLMMessage::user(build_exception_explanation_prompt(&evidence)),
        ],
    );
    request.max_tokens = Some(1800);
    request.temperature = Some(0.2);
    // The browser waits on this request: one attempt, bounded below the proxy's budget.
    request.request_timeout_in_ms = Some(INTERACTIVE_AI_GENERATION_TIMEOUT_MS);
    request.request_retries = Some(0);
    // The prompt holds telemetry whose read scope is narrower than the AI log's readers'.
    request.store_content_previews = false;
    request.user_id = reader
        .user_id
        .as_deref()
        .and_then(|user| Uuid::parse_str(user).ok());
    let response = state.llm.execute_with_logging(request).await?;
    let mut explanation =
        parse_exception_explanation_response(&response.content, &evidence.stack_trace)
            .ok_or_else(|| AnalyticsApiError::BadData(AI_NO_EXPLANATION_MESSAGE.to_string()))?;
    explanation.code_owners = evidence.code_owners;
    let generated_at = Utc::now();
    let kept = explanation.to_json();
    // Only persist explanations built strictly from exception-scoped evidence so traces,
    // logs, deploys, or repository CODEOWNERS never leak through the shared row to
    // narrower ReadTelemetryException viewers.
    if !uses_restricted_evidence {
        let table = ou_db_pg::find_table("TelemetryException").ok_or_else(|| {
            AnalyticsApiError::Internal("TelemetryException missing from Schema-IR".to_string())
        })?;
        let mut data = Map::new();
        data.insert("aiExplanation".to_string(), kept.clone());
        data.insert(
            "aiExplanationGeneratedAt".to_string(),
            json!(iso(generated_at)),
        );
        state
            .db
            .update_one_by_id(table, exception.id, data, None, &InteractionProps::root())
            .await?;
    }
    progress.report(ProgressStep::new(
        StepId::WriteExplanation,
        StepStatus::Done,
    ));
    let mut result = Map::new();
    result.insert("explanation".to_string(), kept);
    result.insert("generatedAt".to_string(), json!(iso(generated_at)));
    Ok(result)
}

/// The latest occurrence of an exception, as an explanation reads it.
#[derive(Debug, Clone, Default)]
struct LatestOccurrence {
    time: Option<DateTime<Utc>>,
    trace_id: String,
    span_id: String,
    span_name: Option<String>,
    release: Option<String>,
    environment: Option<String>,
}

/// The spans of the trace an occurrence happened in, and the attributes of the span that
/// threw.
#[derive(Debug, Default)]
struct ExplanationTrace {
    spans: Vec<ExplanationSpan>,
    exception_span_attributes: HashMap<String, String>,
}

/// `ExceptionExplainer.gatherEvidence`: what the explanation is written from, each source
/// read as the person asking and best effort - one they may not read, or that fails, is left
/// out, so an explanation is still written from the stack trace alone.
async fn gather_evidence(
    state: &TelemetryExceptionAiState,
    caller: &RequestCaller,
    reader: &CallerContext,
    exception: &ExplainedException,
    progress: &Progress,
) -> ExceptionExplanationEvidence {
    progress.report(ProgressStep::new(
        StepId::ReadLatestOccurrence,
        StepStatus::Running,
    ));
    progress.report(ProgressStep::new(StepId::ReadDeploys, StepStatus::Running));
    let occurrence = async {
        let (latest, resource_name) = tokio::join!(
            read_latest_occurrence(state, caller, exception),
            read_resource_name(state, reader, exception),
        );
        let release = latest
            .as_ref()
            .and_then(|latest| latest.release.clone())
            .or_else(|| filled(exception.last_seen_in_release.as_deref()));
        progress.report(
            ProgressStep::new(StepId::ReadLatestOccurrence, StepStatus::Done).with_detail(
                StepDetail {
                    service_name: resource_name.clone(),
                    release,
                    has_trace: Some(
                        latest
                            .as_ref()
                            .is_some_and(|latest| !latest.trace_id.is_empty()),
                    ),
                    ..StepDetail::default()
                },
            ),
        );
        (latest, resource_name)
    };
    let changes = async {
        let changes = read_changes(state, caller, exception).await;
        progress.report(
            ProgressStep::new(StepId::ReadDeploys, StepStatus::Done)
                .with_detail(StepDetail::count(changes.len())),
        );
        changes
    };
    let ((latest, resource_name), changes) = tokio::join!(occurrence, changes);

    let telemetry = read_trace_and_logs(state, caller, exception, latest.as_ref(), progress);
    // Beside the trace and its logs, so nobody waits for the code hosts alone.
    let owners = read_code_owners(
        state,
        reader,
        exception,
        latest.as_ref().and_then(|latest| latest.release.as_deref()),
        resource_name.as_deref(),
    );
    let ((trace, logs), code_owners) = tokio::join!(telemetry, owners);

    let stack_trace = resolved_stack_trace(state, exception, latest.as_ref()).await;
    let ExplanationTrace {
        spans,
        exception_span_attributes,
    } = trace;
    ExceptionExplanationEvidence {
        exception_type: exception.exception_type.clone().unwrap_or_default(),
        message: exception.message.clone().unwrap_or_default(),
        stack_trace,
        resource_name,
        resource_type: filled(exception.primary_entity_type.as_deref()),
        environment: filled(exception.environment.as_deref()),
        occurrence_count: i64::from(exception.occurrence_count),
        first_seen_at: exception.first_seen_at,
        last_seen_at: exception.last_seen_at,
        first_seen_in_release: filled(exception.first_seen_in_release.as_deref()),
        last_seen_in_release: filled(exception.last_seen_in_release.as_deref()),
        unhandled: exception.unhandled,
        error_class: filled(exception.error_class.as_deref()),
        is_resolved: exception.is_resolved,
        regressed_at: exception.regressed_at,
        latest_occurrence: latest.map(|latest| ExplanationOccurrence {
            time: latest.time,
            release: latest.release,
            environment: latest.environment,
            span_name: latest.span_name,
            span_attributes: exception_span_attributes,
        }),
        spans,
        logs,
        changes,
        code_owners,
    }
}

/// The stack trace the explanation is written from, and the frames it names are held to: its
/// lines as the source maps of the release name them - the release of the latest occurrence, else
/// the one the exception was last seen in, else the one it was first seen in. As it was sent when
/// none of them resolves a line, or when resolving takes too long.
async fn resolved_stack_trace(
    state: &TelemetryExceptionAiState,
    exception: &ExplainedException,
    latest: Option<&LatestOccurrence>,
) -> String {
    let sent = exception.stack_trace.as_deref().unwrap_or_default();
    let service_id = exception.primary_entity_id.to_string();
    let releases = [
        latest.and_then(|latest| latest.release.as_deref()),
        exception.last_seen_in_release.as_deref(),
        exception.first_seen_in_release.as_deref(),
    ];
    let mut tried: Vec<&str> = Vec::new();
    for release in releases.into_iter().flatten().map(str::trim) {
        if release.is_empty() || tried.contains(&release) {
            continue;
        }
        tried.push(release);
        let told = enrich(
            state.analytics.pg_pool(),
            EnrichInput {
                project_id: exception.project_id,
                service_id: Some(&service_id),
                service_version: Some(release),
                fallback_service_version: None,
                stack_trace: sent,
                include_snippets: false,
            },
            state.analytics.source_map_max_bytes(),
        )
        .await;
        if told.is_resolved() {
            return told.enriched_stack_trace;
        }
        if told.timed_out {
            break;
        }
    }
    sent.to_string()
}

/// The trace of the latest occurrence and the logs written in it; neither when it happened in
/// no trace.
async fn read_trace_and_logs(
    state: &TelemetryExceptionAiState,
    caller: &RequestCaller,
    exception: &ExplainedException,
    latest: Option<&LatestOccurrence>,
    progress: &Progress,
) -> (ExplanationTrace, Vec<ExplanationLog>) {
    let Some(latest) = latest.filter(|latest| !latest.trace_id.is_empty()) else {
        for step in [StepId::ReadTrace, StepId::ReadLogs] {
            progress.report(
                ProgressStep::new(step, StepStatus::Skipped).with_detail(StepDetail {
                    has_trace: Some(false),
                    ..StepDetail::default()
                }),
            );
        }
        return (ExplanationTrace::default(), Vec::new());
    };
    progress.report(ProgressStep::new(StepId::ReadTrace, StepStatus::Running));
    progress.report(ProgressStep::new(StepId::ReadLogs, StepStatus::Running));
    let project_id = exception.project_id;
    let service_id = is_service_type(exception.primary_entity_type.as_deref())
        .then_some(exception.primary_entity_id);
    let spans = async {
        let trace = read_spans(
            state,
            caller,
            project_id,
            service_id,
            &latest.trace_id,
            &latest.span_id,
        )
        .await;
        let error_spans = trace
            .spans
            .iter()
            .filter(|span| span.status_code == Some(2))
            .count();
        progress.report(
            ProgressStep::new(StepId::ReadTrace, StepStatus::Done).with_detail(StepDetail {
                error_span_count: (error_spans > 0)
                    .then(|| u64::try_from(error_spans).unwrap_or(u64::MAX)),
                ..StepDetail::count(trace.spans.len())
            }),
        );
        trace
    };
    let logs = async {
        let logs = read_logs(state, caller, project_id, service_id, &latest.trace_id).await;
        progress.report(
            ProgressStep::new(StepId::ReadLogs, StepStatus::Done)
                .with_detail(StepDetail::count(logs.len())),
        );
        logs
    };
    tokio::join!(spans, logs)
}

/// Who owns the files the stack trace names (`readCodeOwners`), by the repositories the person
/// asking may read: in the release of the latest occurrence, else the last one it was seen in.
async fn read_code_owners(
    state: &TelemetryExceptionAiState,
    reader: &CallerContext,
    exception: &ExplainedException,
    release: Option<&str>,
    service_name: Option<&str>,
) -> Option<FileOwners> {
    let trace = ExceptionTrace {
        stack_trace: exception.stack_trace.as_deref(),
        service_id: Some(exception.primary_entity_id),
        last_seen_in_release: release.or(exception.last_seen_in_release.as_deref()),
        first_seen_in_release: exception.first_seen_in_release.as_deref(),
    };
    let props = interaction_props_for_caller(reader);
    state
        .readiness
        .owners_of_trace(exception.project_id, trace, service_name, &props)
        .await
}

/// One of an explanation's reads of `table`, as the person asking may read it: the reader
/// narrowed to the table, then its rows (`findBy` with their props).
async fn read_as(
    state: &TelemetryExceptionAiState,
    caller: &RequestCaller,
    table: &str,
    query: Map<String, Value>,
    select: &[&str],
    sort: &[(&str, SortOrder)],
    limit: usize,
) -> Result<Vec<Map<String, Value>>, AnalyticsApiError> {
    let table = schema_table(table)?;
    let reader = caller.caller_for(None, table, OperationKind::Read).await?;
    let rows = find_as_caller(
        &state.analytics,
        &reader,
        table,
        query,
        select.iter().map(ToString::to_string).collect(),
        sort.iter()
            .map(|(column, order)| ((*column).to_string(), *order))
            .collect(),
        u32::try_from(limit).unwrap_or(u32::MAX),
    )
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| match row {
            Value::Object(row) => Some(row),
            _ => None,
        })
        .collect())
}

/// A text column of a row, when it holds any text.
fn text_of(row: &Map<String, Value>, column: &str) -> Option<String> {
    row.get(column)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(ToString::to_string)
}

/// A time column of a row.
fn time_of(row: &Map<String, Value>, column: &str) -> Option<DateTime<Utc>> {
    row.get(column)
        .and_then(|time| ou_db_ch::parse_datetime_value(time).ok())
}

/// A number column of a row, as JavaScript's `Number` reads it: ClickHouse writes its wide
/// integers as text.
fn number_of(row: &Map<String, Value>, column: &str) -> Option<f64> {
    match row.get(column)? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|number| number.is_finite())
}

/// The fingerprint an occurrence of a group carries (`getOccurrenceFingerprintQuery`): one
/// fingerprint as itself, more as any of them.
fn occurrence_fingerprint_query(fingerprints: &[String]) -> Value {
    match fingerprints {
        [only] => json!(only),
        all => json!({"_type": "Includes", "value": all}),
    }
}

/// The latest of its occurrences and of those of the exceptions merged into it, which count
/// on it, as its page shows the latest (`readLatestOccurrence`).
async fn read_latest_occurrence(
    state: &TelemetryExceptionAiState,
    caller: &RequestCaller,
    exception: &ExplainedException,
) -> Option<LatestOccurrence> {
    let fingerprint = exception
        .fingerprint
        .as_deref()
        .filter(|fingerprint| !fingerprint.is_empty())?;
    let read = async {
        let pool = require_pg_pool(&state.analytics)?;
        let fingerprints = group_fingerprints_of(
            pool,
            &exception.project_id.to_string(),
            &exception.id.to_string(),
            fingerprint,
        )
        .await;
        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            json!(exception.project_id.to_string()),
        );
        query.insert(
            "fingerprint".to_string(),
            occurrence_fingerprint_query(&fingerprints),
        );
        query.insert(
            "primaryEntityId".to_string(),
            json!(exception.primary_entity_id.to_string()),
        );
        read_as(
            state,
            caller,
            EXCEPTIONS_TABLE,
            query,
            &[
                "time",
                "traceId",
                "spanId",
                "spanName",
                "release",
                "environment",
            ],
            &[("time", SortOrder::Desc)],
            1,
        )
        .await
    };
    match read.await {
        Ok(rows) => rows.first().map(|row| LatestOccurrence {
            time: time_of(row, "time"),
            trace_id: text_of(row, "traceId").unwrap_or_default(),
            span_id: text_of(row, "spanId").unwrap_or_default(),
            span_name: text_of(row, "spanName"),
            release: text_of(row, "release"),
            environment: text_of(row, "environment"),
        }),
        Err(error) => {
            tracing::debug!("Explanation: could not read the latest occurrence: {error}");
            None
        }
    }
}

/// The name of the service the exception happened in, as the person asking may read it
/// (`readResourceName`): none for an entity that is not a service.
async fn read_resource_name(
    state: &TelemetryExceptionAiState,
    reader: &CallerContext,
    exception: &ExplainedException,
) -> Option<String> {
    if !is_service_type(exception.primary_entity_type.as_deref()) {
        return None;
    }
    let id = exception.primary_entity_id.to_string();
    match service_names_as(&state.db, reader, std::slice::from_ref(&id)).await {
        Ok(mut names) => names.remove(&id),
        Err(error) => {
            tracing::debug!("Explanation: could not read the service: {error}");
            None
        }
    }
}

/// The names of the services `ids`, as `reader` may read them (`ServiceService.findBy` with
/// their props): by each service's id in lower case.
async fn service_names_as(
    db: &PgService,
    reader: &CallerContext,
    ids: &[String],
) -> Result<HashMap<String, String>, DbError> {
    let table = ou_db_pg::find_table("Service")
        .ok_or_else(|| DbError::Database("Service missing from Schema-IR".to_string()))?;
    let mut query = Map::new();
    query.insert(
        "_id".to_string(),
        json!({"_type": "Includes", "value": ids}),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), json!(true));
    select.insert("name".to_string(), json!(true));
    let found = db
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            u32::try_from(ids.len()).unwrap_or(u32::MAX),
            &interaction_props_for_caller(reader),
            false,
        )
        .await?;
    Ok(found
        .rows
        .iter()
        .filter_map(|row| {
            let id = match row.get("_id")? {
                Value::String(id) => id.clone(),
                Value::Object(id) => id.get("value")?.as_str()?.to_string(),
                _ => return None,
            };
            let name = row.get("name")?.as_str().filter(|name| !name.is_empty())?;
            Some((id.to_ascii_lowercase(), name.to_string()))
        })
        .collect())
}

/// The spans of the trace, oldest first, and the attributes of the span that threw
/// (`readSpans`); none when they cannot be read.
async fn read_spans(
    state: &TelemetryExceptionAiState,
    caller: &RequestCaller,
    project_id: Uuid,
    service_id: Option<Uuid>,
    trace_id: &str,
    exception_span_id: &str,
) -> ExplanationTrace {
    let read = async {
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(project_id.to_string()));
        query.insert("traceId".to_string(), json!(trace_id));
        if let Some(svc) = service_id {
            query.insert("primaryEntityId".to_string(), json!(svc.to_string()));
        }
        let rows = read_as(
            state,
            caller,
            SPANS_TABLE,
            query.clone(),
            &[
                "spanId",
                "name",
                "kind",
                "statusCode",
                "durationUnixNano",
                "startTime",
            ],
            &[("startTime", SortOrder::Asc)],
            MAX_PROMPT_SPANS,
        )
        .await?;
        let mut exception_span_attributes = HashMap::new();
        if !exception_span_id.is_empty() {
            query.insert("spanId".to_string(), json!(exception_span_id));
            let found = read_as(state, caller, SPANS_TABLE, query, &["attributes"], &[], 1).await?;
            if let Some(attributes) = found
                .first()
                .and_then(|row| row.get("attributes"))
                .and_then(Value::as_object)
            {
                exception_span_attributes = pick_explanation_span_attributes(attributes);
            }
        }
        let spans = rows
            .iter()
            .map(|row| ExplanationSpan {
                name: text_of(row, "name").unwrap_or_default(),
                kind: text_of(row, "kind").unwrap_or_default(),
                status_code: number_of(row, "statusCode").map(|code| code as i64),
                duration_ms: number_of(row, "durationUnixNano")
                    .map(|duration| duration / 1_000_000.0),
                is_exception_span: !exception_span_id.is_empty()
                    && text_of(row, "spanId").as_deref() == Some(exception_span_id),
            })
            .collect();
        Ok::<_, AnalyticsApiError>(ExplanationTrace {
            spans,
            exception_span_attributes,
        })
    };
    read.await.unwrap_or_else(|error| {
        tracing::debug!("Explanation: could not read the trace: {error}");
        ExplanationTrace::default()
    })
}

/// The logs written in the trace, oldest first, each body cut already - a log body can be
/// megabytes on one line (`readLogs`); none when they cannot be read.
async fn read_logs(
    state: &TelemetryExceptionAiState,
    caller: &RequestCaller,
    project_id: Uuid,
    service_id: Option<Uuid>,
    trace_id: &str,
) -> Vec<ExplanationLog> {
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    query.insert("traceId".to_string(), json!(trace_id));
    if let Some(svc) = service_id {
        query.insert("primaryEntityId".to_string(), json!(svc.to_string()));
    }
    let read = read_as(
        state,
        caller,
        LOGS_TABLE,
        query,
        &["time", "severityText", "body"],
        &[("time", SortOrder::Asc)],
        MAX_PROMPT_LOGS,
    )
    .await;
    match read {
        Ok(rows) => rows
            .iter()
            .map(|row| ExplanationLog {
                time: time_of(row, "time"),
                severity: text_of(row, "severityText").unwrap_or_default(),
                body: row
                    .get("body")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .chars()
                    .take(MAX_PROMPT_LOG_LENGTH)
                    .collect(),
            })
            .collect(),
        Err(error) => {
            tracing::debug!("Explanation: could not read the logs: {error}");
            Vec::new()
        }
    }
}

/// The deploys and changes of its service from three days before it was first seen until
/// now, oldest first (`readChanges`); none when they cannot be read.
async fn read_changes(
    state: &TelemetryExceptionAiState,
    caller: &RequestCaller,
    exception: &ExplainedException,
) -> Vec<ExplanationChange> {
    let now = Utc::now();
    let first_seen = exception.first_seen_at.unwrap_or(now);
    let mut query = Map::new();
    query.insert(
        "projectId".to_string(),
        json!(exception.project_id.to_string()),
    );
    query.insert(
        "time".to_string(),
        json!({
            "_type": "InBetween",
            "startValue": iso(first_seen - chrono::Duration::days(CHANGE_LOOKBACK_DAYS)),
            "endValue": iso(now),
        }),
    );
    if is_service_type(exception.primary_entity_type.as_deref()) {
        query.insert(
            "primaryEntityId".to_string(),
            json!(exception.primary_entity_id.to_string()),
        );
    }
    let read = read_as(
        state,
        caller,
        CHANGES_TABLE,
        query,
        &["time", "eventType", "title", "attributes"],
        &[("time", SortOrder::Desc)],
        MAX_PROMPT_CHANGES,
    )
    .await;
    match read {
        Ok(rows) => {
            let mut changes: Vec<ExplanationChange> = rows
                .iter()
                .filter_map(|row| {
                    let attributes = row
                        .get("attributes")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    let (version, commit_sha) = read_change_version_and_commit(&attributes);
                    Some(ExplanationChange {
                        time: time_of(row, "time")?,
                        event_type: text_of(row, "eventType").unwrap_or_default(),
                        title: text_of(row, "title").unwrap_or_default(),
                        version,
                        commit_sha,
                    })
                })
                .collect();
            changes.sort_by_key(|change| change.time);
            changes
        }
        Err(error) => {
            tracing::debug!("Explanation: could not read the changes: {error}");
            Vec::new()
        }
    }
}

// ============================================================================
// POST /telemetry-exception/ai-digest
// ============================================================================

/// OneUptime AI wrote no digest it could read.
pub const AI_NO_SUMMARY_MESSAGE: &str = "OneUptime AI did not return a summary. Please try again.";

/// `ExceptionDigester.digest`'s answer: the digest, or none when nothing was new or regressed.
struct DigestResult {
    digest: Option<ExceptionDigest>,
    exception_count: usize,
    generated_at: DateTime<Utc>,
}

impl DigestResult {
    /// `{ digest, exceptionCount, generatedAt, windowHours }`, as the Dashboard reads them.
    fn to_json(&self) -> Map<String, Value> {
        let mut result = Map::new();
        result.insert(
            "digest".to_string(),
            self.digest
                .as_ref()
                .map_or(Value::Null, ExceptionDigest::to_json),
        );
        result.insert("exceptionCount".to_string(), json!(self.exception_count));
        result.insert("generatedAt".to_string(), json!(iso(self.generated_at)));
        result.insert(
            "windowHours".to_string(),
            json!(EXCEPTION_DIGEST_WINDOW_HOURS),
        );
        result
    }
}

async fn ai_digest(
    State(state): State<TelemetryExceptionAiState>,
    caller: RequestCaller,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let reader = match asker_of(&state, &caller).await {
        Ok(reader) => reader,
        Err(error) => return error.into_answer(),
    };
    // `digestWithAI`: the project, from the request, before the run.
    if reader.tenant_id.as_deref().is_none_or(str::is_empty) {
        return AiRouteError::from(AnalyticsApiError::BadData(
            "Project ID is required".to_string(),
        ))
        .into_answer();
    }
    answered(query.as_deref(), &headers, move |progress| async move {
        digest(&state, reader, &progress)
            .await
            .map(|result| result.to_json())
    })
    .await
}

/// What a digest is written from (`ExceptionDigester.getCacheKey`): the project, and each
/// exception with its kind, its occurrence count and when it came back.
fn digest_cache_key(project_id: &str, exceptions: &[DigestException]) -> String {
    let mut parts = vec![project_id.to_string()];
    parts.extend(exceptions.iter().map(|exception| {
        [
            exception.telemetry_exception_id.clone(),
            exception.kind.as_str().to_string(),
            exception.occurrence_count.to_string(),
            exception.regressed_at.map(iso).unwrap_or_default(),
            exception.resource_name.clone().unwrap_or_default(),
        ]
        .join("|")
    }));
    AnswerCache::key(&parts)
}

/// `ExceptionDigester.digest`: the day's new and regressed exceptions, read as the person
/// asking, summed up by OneUptime AI - no model asked when there are none, the kept digest
/// when the same exceptions with the same counts were summed up before.
async fn digest(
    state: &TelemetryExceptionAiState,
    reader: CallerContext,
    progress: &Progress,
) -> Result<DigestResult, AiRouteError> {
    let now = Utc::now();
    let since = now - chrono::Duration::hours(EXCEPTION_DIGEST_WINDOW_HOURS);
    progress.report(ProgressStep::new(
        StepId::ReadRecentExceptions,
        StepStatus::Running,
    ));
    let (reader, project_id, scope) = authorize(reader)?;
    let pool = require_pg_pool(&state.analytics)?;
    let service_filter = scope.to_service_filter(None, None);
    let exceptions =
        read_digest_exceptions(state, &reader, pool, &project_id, since, &service_filter).await?;
    let regressed_count = exceptions
        .iter()
        .filter(|exception| exception.kind == DigestKind::Regressed)
        .count();
    progress.report(
        ProgressStep::new(StepId::ReadRecentExceptions, StepStatus::Done).with_detail(StepDetail {
            regressed_count: Some(u64::try_from(regressed_count).unwrap_or(u64::MAX)),
            new_count: Some(u64::try_from(exceptions.len() - regressed_count).unwrap_or(u64::MAX)),
            ..StepDetail::count(exceptions.len())
        }),
    );
    if exceptions.is_empty() {
        progress.report(ProgressStep::new(StepId::WriteDigest, StepStatus::Skipped));
        return Ok(DigestResult {
            digest: None,
            exception_count: 0,
            generated_at: now,
        });
    }

    let project = project_uuid(&project_id)?;
    // After the person's own reads: someone who may not read the exceptions learns nothing
    // about the project's AI here.
    state.llm.assert_project_ai_enabled(project).await?;

    let cache_key = digest_cache_key(&project_id, &exceptions);
    if let Some(cached) = state
        .answers
        .get(EXCEPTION_DIGEST_CACHE_NAMESPACE, &cache_key)
        .await
    {
        if let Some(kept) = read_exception_ai_digest(cached.get("digest")) {
            progress.report(
                ProgressStep::new(StepId::WriteDigest, StepStatus::Done).with_detail(StepDetail {
                    from_cache: Some(true),
                    ..StepDetail::default()
                }),
            );
            let generated_at = cached
                .get("generatedAt")
                .and_then(Value::as_str)
                .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
                .map_or_else(Utc::now, |at| at.with_timezone(&Utc));
            return Ok(DigestResult {
                digest: Some(kept),
                exception_count: exceptions.len(),
                generated_at,
            });
        }
    }

    progress.report(ProgressStep::new(StepId::WriteDigest, StepStatus::Running));
    let ai_context = read_project_ai_context(pool, project).await;
    let mut request = AiLogRequest::new(
        project,
        EXCEPTION_DIGEST_FEATURE,
        vec![
            LLMMessage::system(with_project_ai_context(
                EXCEPTION_DIGEST_SYSTEM_PROMPT,
                ai_context.as_deref(),
            )),
            LLMMessage::user(build_exception_digest_prompt(&exceptions)),
        ],
    );
    request.max_tokens = Some(1500);
    request.temperature = Some(0.2);
    request.request_timeout_in_ms = Some(INTERACTIVE_AI_GENERATION_TIMEOUT_MS);
    request.request_retries = Some(0);
    request.store_content_previews = false;
    request.user_id = reader
        .user_id
        .as_deref()
        .and_then(|user| Uuid::parse_str(user).ok());
    let response = state.llm.execute_with_logging(request).await?;
    let digest = parse_exception_digest_response(&response.content, &exceptions)
        .ok_or_else(|| AnalyticsApiError::BadData(AI_NO_SUMMARY_MESSAGE.to_string()))?;
    let generated_at = Utc::now();
    state
        .answers
        .set(
            EXCEPTION_DIGEST_CACHE_NAMESPACE,
            &cache_key,
            &json!({"digest": digest.to_json(), "generatedAt": iso(generated_at)}),
            Duration::from_secs(
                u64::try_from(EXCEPTION_DIGEST_WINDOW_HOURS * 60 * 60).unwrap_or(86_400),
            ),
        )
        .await;
    progress.report(ProgressStep::new(StepId::WriteDigest, StepStatus::Done));
    Ok(DigestResult {
        digest: Some(digest),
        exception_count: exceptions.len(),
        generated_at,
    })
}

/// A row of the digest's reads (`EXCEPTION_SELECT`).
struct DigestRow {
    id: String,
    primary_entity_id: String,
    primary_entity_type: Option<String>,
    exception_type: Option<String>,
    message: Option<String>,
    stack_trace: Option<String>,
    environment: Option<String>,
    occurrence_count: i32,
    first_seen_at: Option<DateTime<Utc>>,
    first_seen_in_release: Option<String>,
    last_seen_in_release: Option<String>,
    regressed_at: Option<DateTime<Utc>>,
    unhandled: Option<bool>,
}

/// The open exceptions of `project_id` that came back since `since`, or were first seen since
/// then, as the reader may read them (`ExceptionDigester.readExceptions`): regressed ones
/// first, then the busiest, at most [`MAX_DIGEST_EXCEPTIONS`].
async fn read_digest_exceptions(
    state: &TelemetryExceptionAiState,
    reader: &CallerContext,
    pool: &sqlx::PgPool,
    project_id: &str,
    since: DateTime<Utc>,
    service_filter: &TelemetryServiceFilter,
) -> Result<Vec<DigestException>, AnalyticsApiError> {
    let mut picked: Vec<(DigestRow, DigestKind)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (column, kind) in [
        ("regressedAt", DigestKind::Regressed),
        ("firstSeenAt", DigestKind::New),
    ] {
        let mut query: QueryBuilder<Postgres> = QueryBuilder::new(
            r#"SELECT "_id"::text AS "id", "primaryEntityId"::text AS "primaryEntityId",
                      "primaryEntityType", "exceptionType", "message", "stackTrace",
                      "environment", COALESCE("occuranceCount", 0) AS "occuranceCount",
                      "firstSeenAt", "firstSeenInRelease", "lastSeenInRelease", "regressedAt",
                      "unhandled"
               FROM "TelemetryException"
               WHERE "projectId" = "#,
        );
        query.push_bind(project_id.to_string());
        query.push(
            r#"::uuid AND "isResolved" = false AND "isArchived" = false
               AND "mergedIntoTelemetryExceptionId" IS NULL
               AND "formerFingerprintOfTelemetryExceptionId" IS NULL
               AND "deletedAt" IS NULL AND "#,
        );
        query.push(format!(r#""{column}" >= "#));
        query.push_bind(since);
        push_pg_service_filter(&mut query, r#""primaryEntityId""#, service_filter);
        query.push(r#" ORDER BY "occuranceCount" DESC LIMIT "#);
        query.push_bind(i64::try_from(MAX_DIGEST_EXCEPTIONS).unwrap_or(20));
        let rows = query
            .build()
            .fetch_all(pool)
            .await
            .map_err(|error| AnalyticsApiError::Internal(error.to_string()))?;
        for row in rows {
            let row =
                digest_row(&row).map_err(|error| AnalyticsApiError::Internal(error.to_string()))?;
            if picked.len() >= MAX_DIGEST_EXCEPTIONS || !seen.insert(row.id.to_ascii_lowercase()) {
                continue;
            }
            picked.push((row, kind));
        }
    }
    let names = read_service_names(state, reader, &picked).await;
    Ok(picked
        .into_iter()
        .map(|(row, kind)| DigestException {
            resource_name: names
                .get(&row.primary_entity_id.to_ascii_lowercase())
                .cloned(),
            release: match kind {
                DigestKind::Regressed => row.last_seen_in_release.clone(),
                DigestKind::New => row.first_seen_in_release.clone(),
            }
            .filter(|release| !release.is_empty()),
            telemetry_exception_id: row.id,
            kind,
            exception_type: row.exception_type.unwrap_or_default(),
            message: row.message.unwrap_or_default(),
            stack_trace: row.stack_trace.unwrap_or_default(),
            environment: row
                .environment
                .filter(|environment| !environment.is_empty()),
            occurrence_count: i64::from(row.occurrence_count),
            first_seen_at: row.first_seen_at,
            regressed_at: row.regressed_at,
            unhandled: row.unhandled.unwrap_or(false),
        })
        .collect())
}

fn digest_row(row: &sqlx::postgres::PgRow) -> Result<DigestRow, sqlx::Error> {
    Ok(DigestRow {
        id: row.try_get("id")?,
        primary_entity_id: row.try_get("primaryEntityId")?,
        primary_entity_type: row.try_get("primaryEntityType")?,
        exception_type: row.try_get("exceptionType")?,
        message: row.try_get("message")?,
        stack_trace: row.try_get("stackTrace")?,
        environment: row.try_get("environment")?,
        occurrence_count: row.try_get("occuranceCount")?,
        first_seen_at: row.try_get("firstSeenAt")?,
        first_seen_in_release: row.try_get("firstSeenInRelease")?,
        last_seen_in_release: row.try_get("lastSeenInRelease")?,
        regressed_at: row.try_get("regressedAt")?,
        unhandled: row.try_get("unhandled")?,
    })
}

/// The names of the services the exceptions happened in, as the person asking may read them
/// (`readServiceNames`): only those of services, and none at all when they cannot be read.
async fn read_service_names(
    state: &TelemetryExceptionAiState,
    reader: &CallerContext,
    picked: &[(DigestRow, DigestKind)],
) -> HashMap<String, String> {
    let mut ids: Vec<String> = Vec::new();
    for (row, _) in picked {
        if is_service_type(row.primary_entity_type.as_deref())
            && !ids.contains(&row.primary_entity_id)
        {
            ids.push(row.primary_entity_id.clone());
        }
    }
    if ids.is_empty() {
        return HashMap::new();
    }
    service_names_as(&state.db, reader, &ids)
        .await
        .unwrap_or_else(|error| {
            tracing::debug!("Digest: could not read the services: {error}");
            HashMap::new()
        })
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
