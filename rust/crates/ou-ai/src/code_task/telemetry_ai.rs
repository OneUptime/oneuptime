//! The calls behind the AI section of a telemetry product's menu (Node's `TelemetryAiAPI` and
//! `TelemetryAiActivityReader`): the AI pages of the Profiler, Traces, Exceptions, Logs and
//! Metrics ([`crate::telemetry_ai::lanes`]), answered on Code's state.
//!
//! - `POST /telemetry-ai/readiness` `{ lane }`: whether OneUptime AI can open pull requests for
//!   the lane's problems now, and the first thing to do when it cannot - connect a repository in
//!   Code, or what Code's own gate says. A fact about the project, read as OneUptime, for any
//!   signed-in member of it: it is OneUptime that opens the pull requests. Only who may read the
//!   repository it is about is told which one that is, and the name of the Runner it works on.
//! - `POST /telemetry-ai/logs` `{ lane, skip? }`: what OneUptime AI did with the lane's
//!   problems, newest first, a page at a time - each investigation (an insight's triage) and
//!   each pull request it was asked to open (a Code task). The problems are read as the reader,
//!   so they hear only about those they may read; the runs about them are read as OneUptime and
//!   held to what the reader may read of OneUptime AI's runs.
//! - `POST /telemetry-ai/fix-suggestion` `{ insightId }` and `/telemetry-ai/fix`
//!   `{ insightId, repositoryId? }`: Fix with AI on a finding (`TelemetryAiPersonFix`), read
//!   under the person's own permissions and handed to its lane's planner: the Traces lane's
//!   ([`crate::code_fix::trace_insight_fix`]), the Exceptions lane's
//!   ([`crate::code_fix::exception_insight_fix`]), the Logs lane's
//!   ([`crate::code_fix::log_insight_fix`]) and the Metrics lane's
//!   ([`crate::code_fix::metric_insight_fix`]). The Profiler's findings keep the Profiler's own
//!   Fix with AI, as in Node.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use chrono::{DateTime, Utc};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{DbError, InteractionProps, ParamBinder, SqlParam};
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

use super::access::{
    connection_summaries, is_code_readable, is_refusal, select_of, table, text_at, uuid_at, Access,
    Repository,
};
use super::filter::run_about_sql;
use super::gate::Gate;
use super::reads::{fetch, PullRequest, Runs, Turn, CODE_FIX};
use super::{
    answer, assert_authenticated_project_member, body_of, caller, is_uuid, next_err,
    CodeTaskApiState,
};
use crate::code_fix::telemetry_ai_fix::TelemetryAiFixAsked;
use crate::code_fix::{
    exception_insight_fix, log_insight_fix, metric_insight_fix, trace_insight_fix,
};
use crate::daily_limits::to_iso_string;
use crate::telemetry_ai::lanes::{
    fix_task_types, lane_names, TelemetryAiLane, TELEMETRY_AI_MAX_AUTOMATIC_FIXES_PER_DAY,
};

/// The most entries one page of a lane's logs holds (`TELEMETRY_AI_LOGS_PAGE_SIZE`).
pub const TELEMETRY_AI_LOGS_PAGE_SIZE: i64 = 20;

/// The most recent problems a lane's logs are read for (`TELEMETRY_AI_LOGS_MAX_PROBLEMS`).
pub const TELEMETRY_AI_LOGS_MAX_PROBLEMS: u32 = 1000;

/// The most entries a page may start after (`TELEMETRY_AI_LOGS_MAX_SKIP`): older ones are not
/// paged to.
pub const TELEMETRY_AI_LOGS_MAX_SKIP: i64 = 10_000;

/// A finding Fix with AI has nothing for (`TELEMETRY_AI_FIX_NOT_OFFERED_MESSAGE`): one the
/// person may not read, or one whose product has a Fix with AI of its own.
pub const TELEMETRY_AI_FIX_NOT_OFFERED_MESSAGE: &str =
    "That finding is not one OneUptime AI can open a pull request for here.";

/// A signed-in person and not an API key (`CommonAPI.assertAuthenticatedUser`).
const USER_SESSION_REQUIRED_MESSAGE: &str = "A logged-in user session is required.";

/// The kind of run an insight's triage is (`AIRunType.Investigation`).
const INVESTIGATION: &str = "Investigation";

/// What a finding offers when nothing is (`NO_TELEMETRY_AI_FIX_SUGGESTION`).
fn no_fix_suggestion() -> Value {
    json!({
        "offer": "None",
        "blocker": null,
        "repository": null,
        "repositories": [],
        "taskId": null,
    })
}

/// The caller, a signed-in member of exactly the project the request is for, and the request's
/// body (`getTenantProps`): an API key is no person, and the tenant header alone is the
/// caller's word. With `needs_code`, refused first while the server has Code switched off
/// (`ServerProductRoutes.refuseWhileOff(ProductKey.Code)`).
async fn signed_in_member(
    state: &CodeTaskApiState,
    headers: HeaderMap,
    raw: &Bytes,
    needs_code: bool,
) -> Result<(InteractionProps, Uuid, Map<String, Value>), Response> {
    let body = body_of(raw);
    let props = caller(state, headers, HashMap::new(), &body).await?;
    if needs_code {
        if let Err(error) = state
            .server_products
            .assert_product_is_on(ProductKey::Code)
            .await
        {
            return Err(next_err(&error, &props));
        }
    }
    let checked =
        assert_signed_in(&props).and_then(|()| assert_authenticated_project_member(&props));
    match checked {
        Ok(project_id) => Ok((props, project_id, body)),
        Err(error) => Err(next_err(&error, &props)),
    }
}

/// `CommonAPI.assertAuthenticatedUser`: credentials, and a person's.
fn assert_signed_in(props: &InteractionProps) -> Result<(), DbError> {
    if props.is_anonymous() {
        // `assertAuthenticatedProjectMember` answers it in its own words.
        return Ok(());
    }
    if props.user_id.is_none() {
        return Err(DbError::NotAuthorized(
            USER_SESSION_REQUIRED_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// `parseTelemetryAiLane`: the lane the request names; anything else is refused.
pub fn parse_lane(body: &Map<String, Value>) -> Result<TelemetryAiLane, DbError> {
    body.get("lane")
        .and_then(Value::as_str)
        .and_then(TelemetryAiLane::parse)
        .ok_or_else(|| DbError::BadData(format!("lane must be one of: {}.", lane_names())))
}

/// `parseTelemetryAiLogsSkip`: where a logs page starts, 0 when the body does not say.
pub fn parse_logs_skip(body: &Map<String, Value>) -> Result<i64, DbError> {
    let refused = || {
        DbError::BadData(format!(
            "skip must be a whole number from 0 to {TELEMETRY_AI_LOGS_MAX_SKIP}."
        ))
    };
    match body.get("skip") {
        None | Some(Value::Null) => Ok(0),
        Some(Value::Number(number)) => {
            let skip = number.as_f64().ok_or_else(refused)?;
            // `Number.isInteger`: 5.0 is a whole number too.
            if skip.fract() != 0.0 || !(0.0..=TELEMETRY_AI_LOGS_MAX_SKIP as f64).contains(&skip) {
                return Err(refused());
            }
            Ok(skip as i64)
        }
        Some(_) => Err(refused()),
    }
}

/// `parseTelemetryAiFixInsightId`: the finding a fix request names, an insight's id.
pub fn parse_fix_insight_id(body: &Map<String, Value>) -> Result<Uuid, DbError> {
    body.get("insightId")
        .and_then(Value::as_str)
        .filter(|text| is_uuid(text))
        .and_then(|text| Uuid::parse_str(text).ok())
        .ok_or_else(|| DbError::BadData("insightId must be an insight's ID.".to_string()))
}

/// `parseTelemetryAiFixRepositoryId`: the repository a person picked, when the body names one.
pub fn parse_fix_repository_id(body: &Map<String, Value>) -> Result<Option<Uuid>, DbError> {
    match body.get("repositoryId") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_str()
            .filter(|text| is_uuid(text))
            .and_then(|text| Uuid::parse_str(text).ok())
            .map(Some)
            .ok_or_else(|| DbError::BadData("repositoryId must be a repository's ID.".to_string())),
    }
}

/// `POST /telemetry-ai/readiness`.
pub(crate) async fn readiness(
    State(state): State<Arc<CodeTaskApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let (props, project_id, body) = match signed_in_member(&state, headers, &raw, false).await {
        Ok(member) => member,
        Err(refusal) => return refusal,
    };
    let result = async {
        let lane = parse_lane(&body)?;
        read_readiness(&state, &props, project_id, lane).await
    }
    .await;
    answer(result, &props)
}

/// `POST /telemetry-ai/logs`.
pub(crate) async fn logs(
    State(state): State<Arc<CodeTaskApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let (props, project_id, body) = match signed_in_member(&state, headers, &raw, false).await {
        Ok(member) => member,
        Err(refusal) => return refusal,
    };
    let result = async {
        let lane = parse_lane(&body)?;
        let skip = parse_logs_skip(&body)?;
        read_logs(
            &state,
            &props,
            project_id,
            lane,
            skip,
            TELEMETRY_AI_LOGS_PAGE_SIZE,
        )
        .await
    }
    .await;
    answer(result, &props)
}

/// `POST /telemetry-ai/fix-suggestion`: what Fix with AI offers on a finding
/// (`TelemetryAiPersonFix.getSuggestion`). The finding is read as the person may read it, and
/// its lane's planner decides the offer; a finding whose product has a Fix with AI of its own
/// offers nothing.
pub(crate) async fn fix_suggestion(
    State(state): State<Arc<CodeTaskApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let (props, project_id, body) = match signed_in_member(&state, headers, &raw, false).await {
        Ok(member) => member,
        Err(refusal) => return refusal,
    };
    let result = async {
        let insight_id = parse_fix_insight_id(&body)?;
        // Read as Node reads it, so a finding the person may not read answers as Node's did.
        match readable_insight_lane(&state, &props, project_id, insight_id).await? {
            Some(TelemetryAiLane::Trace) => {
                trace_insight_fix::suggestion(&state, &props, project_id, insight_id)
                    .await
                    .map(|suggestion| suggestion.to_json())
            }
            Some(TelemetryAiLane::Exception) => {
                exception_insight_fix::suggestion(&state, &props, project_id, insight_id)
                    .await
                    .map(|suggestion| suggestion.to_json())
            }
            Some(TelemetryAiLane::Log) => {
                log_insight_fix::suggestion(&state, &props, project_id, insight_id)
                    .await
                    .map(|suggestion| suggestion.to_json())
            }
            Some(TelemetryAiLane::Metric) => {
                metric_insight_fix::suggestion(&state, &props, project_id, insight_id)
                    .await
                    .map(|suggestion| suggestion.to_json())
            }
            None | Some(TelemetryAiLane::Profile) => Ok(no_fix_suggestion()),
        }
    }
    .await;
    answer(result, &props)
}

/// `POST /telemetry-ai/fix`: the pull request a finding asks for
/// (`TelemetryAiPersonFix.createFixTask`), refused while the server has Code switched off, and
/// answered with the Code task it started. A finding the person may not read, or the
/// Profiler's, has nothing here, in Node's words.
pub(crate) async fn fix(
    State(state): State<Arc<CodeTaskApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let (props, project_id, body) = match signed_in_member(&state, headers, &raw, true).await {
        Ok(member) => member,
        Err(refusal) => return refusal,
    };
    if let Err(refused) = props.assert_credential_can_write() {
        return answer(Err(refused), &props);
    }
    let result = async {
        let insight_id = parse_fix_insight_id(&body)?;
        let repository_id = parse_fix_repository_id(&body)?;
        let lane = readable_insight_lane(&state, &props, project_id, insight_id).await?;
        match lane {
            None | Some(TelemetryAiLane::Profile) => Err(DbError::BadData(
                TELEMETRY_AI_FIX_NOT_OFFERED_MESSAGE.to_string(),
            )),
            Some(
                lane @ (TelemetryAiLane::Trace
                | TelemetryAiLane::Exception
                | TelemetryAiLane::Log
                | TelemetryAiLane::Metric),
            ) => {
                let asked = TelemetryAiFixAsked {
                    project_id,
                    insight_id,
                    user_id: person_of(&props)?,
                    person: &props,
                    repository_id,
                };
                let task_id = match lane {
                    TelemetryAiLane::Exception => {
                        exception_insight_fix::create_fix_task(&state, asked).await?
                    }
                    TelemetryAiLane::Log => log_insight_fix::create_fix_task(&state, asked).await?,
                    TelemetryAiLane::Metric => {
                        metric_insight_fix::create_fix_task(&state, asked).await?
                    }
                    _ => trace_insight_fix::create_fix_task(&state, asked).await?,
                };
                Ok(json!({ "taskId": task_id.to_string() }))
            }
        }
    }
    .await;
    answer(result, &props)
}

/// The person who asked (`props.userId`): a signed-in person, as [`signed_in_member`] holds.
fn person_of(props: &InteractionProps) -> Result<Uuid, DbError> {
    props
        .user_id
        .as_deref()
        .and_then(|user| Uuid::parse_str(user.trim()).ok())
        .ok_or_else(|| DbError::NotAuthorized(USER_SESSION_REQUIRED_MESSAGE.to_string()))
}

/// The lane of the insight `insight_id`, read as `props` may read it (`getPlanner`): none when
/// they may not, or no lane works on it.
async fn readable_insight_lane(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    insight_id: Uuid,
) -> Result<Option<TelemetryAiLane>, DbError> {
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(insight_id.to_string()));
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    let found = state
        .db
        .find_by(
            table("AIInsight")?,
            query,
            Some(&select_of(&["_id", "insightType"])),
            None,
            0,
            1,
            props,
            false,
        )
        .await?;
    Ok(found
        .rows
        .first()
        .and_then(|row| text_at(row, "insightType"))
        .and_then(|insight_type| TelemetryAiLane::of_insight_type(&insight_type)))
}

/// `TelemetryAiActivityReader.readReadiness`.
async fn read_readiness(
    state: &CodeTaskApiState,
    reader: &InteractionProps,
    project_id: Uuid,
    lane: TelemetryAiLane,
) -> Result<Value, DbError> {
    let definition = lane.definition();
    // Each column is one of the lane's own names, never the caller's words.
    let sql = format!(
        r#"SELECT "enableAi", "{}" AS "isInsightsOn", "{}" AS "isFixOn"
             FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        definition.insights_switch_column, definition.fix_switch_column
    );
    let project = fetch(state.pool(), sql, vec![SqlParam::Uuid(project_id)])
        .await?
        .into_iter()
        .next();
    let switch = |column: &str| {
        project
            .as_ref()
            .and_then(|row| row.try_get::<Option<bool>, _>(column).ok().flatten())
    };
    // Strictly `=== false`, as every read of Enable AI: unset means on.
    let is_ai_enabled = project.is_some() && switch("enableAi") != Some(false);
    let is_insights_on = switch("isInsightsOn") == Some(true);
    let is_fix_on = switch("isFixOn") == Some(true);

    // Only whether there is one, and the first: never every repository.
    let repository = first_locatable_repository(state, project_id).await?;
    let mut blocker = Value::Null;
    if let Some(repository) = &repository {
        // Which repository it is about, and its Runner's name, are for who may read it.
        let access = state.access(reader, project_id);
        let readable = match access.find_readable_repository(repository.id).await {
            Err(error) if is_refusal(&error) => None,
            found => found?,
        };
        let gate = Gate {
            names_runners: readable.is_some(),
            ..state.gate()
        };
        let gate_props = oneuptime_gate_props(state, project_id).await;
        let found = gate
            .blocker(&gate_props, project_id, Some(repository), true)
            .await
            // Enable AI is the page's own notice: not said twice.
            .filter(|blocker| blocker.kind != "AiDisabled");
        if let Some(found) = found {
            blocker = found.to_json();
            if let (Some(readable), Value::Object(fields)) = (readable, &mut blocker) {
                fields.insert("repositoryId".to_string(), json!(readable.id.to_string()));
            }
        }
    }
    Ok(json!({
        "lane": lane.as_str(),
        "isAiEnabled": is_ai_enabled,
        "isInsightsOn": is_insights_on,
        "isFixOn": is_fix_on,
        "connectedRepositoryCount": usize::from(repository.is_some()),
        "blocker": blocker,
        "automaticFixesToday": count_automatic_fixes_today(state, project_id).await?,
        "maxAutomaticFixesPerDay": TELEMETRY_AI_MAX_AUTOMATIC_FIXES_PER_DAY,
    }))
}

/// What Code's gate reads for OneUptime itself, as it reads a person asking in a repository:
/// the project's plan and its bill, since nobody here carries them
/// (`ProjectService.getCurrentPlan` read into root props).
pub(crate) async fn oneuptime_gate_props(
    state: &CodeTaskApiState,
    project_id: Uuid,
) -> InteractionProps {
    let mut props = InteractionProps::root();
    if let Ok(Some(plan)) = state
        .resolver
        .get_current_plan(&project_id.to_string())
        .await
    {
        props.current_plan = Some(plan.plan);
        props.is_subscription_unpaid = plan.is_subscription_unpaid;
    }
    props
}

/// The first of the project's repositories by name whose code OneUptime reads
/// (`SourceLocator.getLocatableRepositories` with a limit of one, as OneUptime reads them).
async fn first_locatable_repository(
    state: &CodeTaskApiState,
    project_id: Uuid,
) -> Result<Option<Repository>, DbError> {
    let root = InteractionProps::root();
    let access = Access {
        db: state.db(),
        props: &root,
        project_id,
    };
    let repositories = access.list_readable_repositories().await?;
    let ids: Vec<Uuid> = repositories
        .iter()
        .map(|repository| repository.id)
        .collect();
    let summaries = connection_summaries(state.db(), project_id, &ids).await?;
    Ok(repositories
        .into_iter()
        .find(|repository| is_code_readable(repository, summaries.get(&repository.id))))
}

/// The pull requests OneUptime AI opened on its own today, of every lane
/// (`TelemetryAiFix.countStartedToday`): a fix no person asked for, of a finding, by the lanes'
/// recipes, since midnight UTC.
pub(crate) async fn count_automatic_fixes_today(
    state: &CodeTaskApiState,
    project_id: Uuid,
) -> Result<i64, DbError> {
    let midnight = Utc::now()
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .map(|at| at.and_utc())
        .unwrap_or_else(Utc::now);
    let recipes: Vec<String> = fix_task_types().into_iter().map(str::to_string).collect();
    let rows = fetch(
        state.pool(),
        format!(
            r#"SELECT COUNT(*)::bigint AS "count" FROM "AIRun"
                WHERE "projectId" = $1 AND "runType" = '{CODE_FIX}' AND "deletedAt" IS NULL
                  AND "codeFixTaskType" = ANY($2) AND "userId" IS NULL AND "codeTaskId" IS NULL
                  AND "triggeredByAiInsightId" IS NOT NULL AND "createdAt" >= $3"#
        ),
        vec![
            SqlParam::Uuid(project_id),
            SqlParam::TextArray(recipes),
            SqlParam::Timestamp(midnight),
        ],
    )
    .await?;
    Ok(rows
        .first()
        .and_then(|row| row.try_get::<i64, _>("count").ok())
        .unwrap_or(0))
}

/// An insight a lane's logs are about, as the reader may read it.
#[derive(Debug, Clone, Default)]
struct Problem {
    id: Uuid,
    title: Option<String>,
    service_name: Option<String>,
    classification: Option<String>,
    insight_type: Option<String>,
}

/// One of OneUptime AI's runs about a problem: an investigation, or a Code task's first turn.
#[derive(Debug, Clone, Default)]
struct LoggedRun {
    id: Uuid,
    run_type: Option<String>,
    status: Option<String>,
    needs_user_input: Option<bool>,
    created_at: Option<DateTime<Utc>>,
    user_id: Option<Uuid>,
    code_repository_id: Option<Uuid>,
    triggered_by_ai_insight_id: Option<Uuid>,
}

impl LoggedRun {
    fn is_pull_request(&self) -> bool {
        self.run_type.as_deref() == Some(CODE_FIX)
    }
}

/// `TelemetryAiActivityReader.readLogs`.
async fn read_logs(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    lane: TelemetryAiLane,
    skip: i64,
    limit: i64,
) -> Result<Value, DbError> {
    let problems = read_problems(state, props, project_id, lane).await?;
    if problems.is_empty() {
        return Ok(json!({ "entries": [], "totalCount": 0 }));
    }
    let problem_ids: Vec<Uuid> = problems.keys().copied().collect();
    let (runs, total_count) =
        read_logged_runs(state, props, project_id, &problem_ids, skip, limit).await?;

    let task_ids: Vec<Uuid> = runs
        .iter()
        .filter(|run| run.is_pull_request())
        .map(|run| run.id)
        .collect();
    let code_runs = Runs {
        pool: state.pool(),
        project_id,
    };
    // Each task as it stands now - its newest turn, and the pull request any of its turns
    // opened - read per task, however many turns.
    let replies = code_runs.replies_read(&task_ids).await?;
    let pull_requests = code_runs.shown_pull_requests(&task_ids).await?;
    let repository_ids: Vec<Uuid> = runs
        .iter()
        .filter(|run| run.is_pull_request())
        .filter_map(|run| run.code_repository_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    // A reader who may not read repositories sees the tasks unnamed.
    let repositories: HashMap<Uuid, Repository> = if repository_ids.is_empty() {
        HashMap::new()
    } else {
        Access {
            db: state.db(),
            props,
            project_id,
        }
        .readable_repositories_by_ids(&repository_ids)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|repository| (repository.id, repository))
        .collect()
    };
    let user_ids: Vec<Uuid> = runs.iter().filter_map(|run| run.user_id).collect();
    let people = code_runs.people(&user_ids).await?;

    let entries: Vec<Value> = runs
        .iter()
        .filter_map(|run| {
            let problem = problems.get(&run.triggered_by_ai_insight_id?)?;
            // A repository the reader may not read in Code is not named.
            let repository = run.code_repository_id.and_then(|id| repositories.get(&id));
            let latest_turn = run
                .is_pull_request()
                .then(|| replies.get(&run.id).and_then(|read| read.newest.as_ref()))
                .flatten();
            let pull_request = repository.and_then(|_| pull_requests.get(&run.id));
            let requested_by = run
                .user_id
                .and_then(|id| people.get(&id))
                .map(String::as_str);
            Some(log_entry(
                run,
                latest_turn,
                problem,
                repository,
                pull_request,
                requested_by,
            ))
        })
        .collect();
    Ok(json!({ "entries": entries, "totalCount": total_count }))
}

/// The lane's problems the reader may read, the most recently seen first, at most
/// [`TELEMETRY_AI_LOGS_MAX_PROBLEMS`].
async fn read_problems(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    lane: TelemetryAiLane,
) -> Result<HashMap<Uuid, Problem>, DbError> {
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    query.insert(
        "insightType".to_string(),
        json!({ "_type": "Includes", "value": lane.definition().insight_types }),
    );
    let mut sort = Map::new();
    sort.insert("lastSeenAt".to_string(), json!("DESC"));
    let found = state
        .db
        .find_by(
            table("AIInsight")?,
            query,
            Some(&select_of(&[
                "_id",
                "title",
                "serviceName",
                "classification",
                "insightType",
            ])),
            Some(&sort),
            0,
            TELEMETRY_AI_LOGS_MAX_PROBLEMS,
            props,
            false,
        )
        .await?;
    Ok(found
        .rows
        .iter()
        .filter_map(|row| {
            let id = uuid_at(row, "_id")?;
            Some((
                id,
                Problem {
                    id,
                    title: text_at(row, "title"),
                    service_name: text_at(row, "serviceName"),
                    classification: text_at(row, "classification"),
                    insight_type: text_at(row, "insightType"),
                },
            ))
        })
        .collect())
}

/// A page of the runs about `problem_ids` - investigations and the first turns of Code tasks,
/// newest first - and how many there are, read as OneUptime and held to what the reader may
/// read of OneUptime AI's runs (`AIRunOutputReadFilter.applyToRunRow`).
async fn read_logged_runs(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    problem_ids: &[Uuid],
    skip: i64,
    limit: i64,
) -> Result<(Vec<LoggedRun>, i64), DbError> {
    let mut binder = ParamBinder::new();
    let project = binder.push(SqlParam::Uuid(project_id));
    let problems = binder.push(SqlParam::UuidArray(problem_ids.to_vec()));
    // A Code task is one row, its first turn: its later turns say how it stands, never rows
    // of their own.
    let mut condition = format!(
        r#""projectId" = {project} AND "deletedAt" IS NULL
           AND "triggeredByAiInsightId" = ANY({problems})
           AND "runType" IN ('{INVESTIGATION}', '{CODE_FIX}') AND "codeTaskId" IS NULL"#
    );
    if let Some(readable) = run_about_sql("\"AIRun\"", props, &mut binder)? {
        condition.push_str(&format!(" AND {readable}"));
    }
    let count_params = binder.into_params();
    let limit_at = format!("${}", count_params.len() + 1);
    let skip_at = format!("${}", count_params.len() + 2);
    let mut page_params = count_params.clone();
    page_params.extend([SqlParam::I64(limit), SqlParam::I64(skip)]);
    let page = fetch(
        state.pool(),
        format!(
            r#"SELECT "_id", "runType", "status", "needsUserInput", "createdAt", "userId",
                      "codeRepositoryId", "triggeredByAiInsightId"
                 FROM "AIRun" WHERE {condition}
                ORDER BY "createdAt" DESC, "_id" ASC LIMIT {limit_at} OFFSET {skip_at}"#
        ),
        page_params,
    )
    .await?;
    let counted = fetch(
        state.pool(),
        format!(r#"SELECT COUNT(*)::bigint AS "count" FROM "AIRun" WHERE {condition}"#),
        count_params,
    )
    .await?;
    let runs = page
        .iter()
        .map(|row| {
            Ok(LoggedRun {
                id: row.try_get("_id")?,
                run_type: row.try_get("runType")?,
                status: row.try_get("status")?,
                needs_user_input: row.try_get("needsUserInput")?,
                created_at: row.try_get("createdAt")?,
                user_id: row.try_get("userId")?,
                code_repository_id: row.try_get("codeRepositoryId")?,
                triggered_by_ai_insight_id: row.try_get("triggeredByAiInsightId")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(|error| DbError::Database(format!("Reading a lane's AI logs failed: {error}")))?;
    let total_count = counted
        .first()
        .and_then(|row| row.try_get::<i64, _>("count").ok())
        .unwrap_or(0);
    Ok((runs, total_count))
}

/// How a run stands, in the words a log row says (`getState`). A run that waits in the queue
/// is Waiting; Code says Working for it, as Code's state is whether a reply may be sent.
pub fn log_state(
    run_type: Option<&str>,
    status: Option<&str>,
    needs_user_input: bool,
) -> &'static str {
    match status {
        Some("Running" | "WaitingForApproval") => "Working",
        Some("Completed") => {
            if run_type == Some(CODE_FIX) && needs_user_input {
                "WaitingForYou"
            } else {
                "Done"
            }
        }
        Some("NoFixFound") => "NothingToChange",
        Some("Cancelled") => "Stopped",
        Some("Error" | "Stale") => "Failed",
        _ => "Waiting",
    }
}

/// One entry of a lane's logs (`toEntry`). A Code task stands as its newest later turn,
/// `latest_turn`, when it has one: a fix asked again from Code, or a reply. When it was asked,
/// and by whom, stay its first turn's.
fn log_entry(
    run: &LoggedRun,
    latest_turn: Option<&Turn>,
    problem: &Problem,
    repository: Option<&Repository>,
    pull_request: Option<&PullRequest>,
    requested_by: Option<&str>,
) -> Value {
    let is_pull_request = run.is_pull_request();
    // A later turn is a turn of the same task: a code-fix run too.
    let state = match latest_turn.filter(|_| is_pull_request) {
        Some(turn) => log_state(
            run.run_type.as_deref(),
            turn.status.as_deref(),
            turn.needs_user_input == Some(true),
        ),
        None => log_state(
            run.run_type.as_deref(),
            run.status.as_deref(),
            run.needs_user_input == Some(true),
        ),
    };
    let mut insight = Map::new();
    insight.insert("id".to_string(), json!(problem.id.to_string()));
    insight.insert(
        "title".to_string(),
        json!(problem.title.clone().unwrap_or_default()),
    );
    if let Some(service_name) = &problem.service_name {
        insight.insert("serviceName".to_string(), json!(service_name));
    }
    // Its kind: the words its investigation's verdict is said in.
    if let Some(insight_type) = &problem.insight_type {
        insight.insert("type".to_string(), json!(insight_type));
    }
    let mut entry = Map::new();
    entry.insert("runId".to_string(), json!(run.id.to_string()));
    entry.insert(
        "kind".to_string(),
        json!(if is_pull_request {
            "PullRequest"
        } else {
            "Investigation"
        }),
    );
    entry.insert(
        "at".to_string(),
        json!(to_iso_string(run.created_at.unwrap_or_else(Utc::now))),
    );
    entry.insert("state".to_string(), json!(state));
    entry.insert("insight".to_string(), Value::Object(insight));
    if let Some(requested_by) = requested_by.filter(|name| !name.is_empty()) {
        entry.insert("requestedBy".to_string(), json!(requested_by));
    }
    if is_pull_request {
        entry.insert("taskId".to_string(), json!(run.id.to_string()));
        if let Some(repository) = repository {
            if let Some(name) = &repository.name {
                entry.insert("repositoryName".to_string(), json!(name));
            }
            entry.insert(
                "repositoryHostedAt".to_string(),
                json!(repository.provider().as_str()),
            );
            // One recorded without a state is open, as Code reads it.
            if let Some(pull_request) = pull_request {
                let mut shown = Map::new();
                shown.insert(
                    "state".to_string(),
                    json!(pull_request
                        .state
                        .as_deref()
                        .filter(|state| !state.is_empty())
                        .unwrap_or("open")),
                );
                if let Some(number) = pull_request.number.filter(|number| *number != 0) {
                    shown.insert("number".to_string(), json!(number));
                }
                if let Some(url) = pull_request.url.as_deref().filter(|url| !url.is_empty()) {
                    shown.insert("url".to_string(), json!(url));
                }
                entry.insert("pullRequest".to_string(), Value::Object(shown));
            }
        }
    } else if run.status.as_deref() == Some("Completed") {
        if let Some(classification) = &problem.classification {
            entry.insert("classification".to_string(), json!(classification));
        }
    }
    Value::Object(entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_request_names_a_lane_by_its_exact_name() {
        assert_eq!(
            parse_lane(&body(json!({ "lane": "Trace" }))).ok(),
            Some(TelemetryAiLane::Trace)
        );
        for refused in [json!({}), json!({ "lane": "trace" }), json!({ "lane": 3 })] {
            assert_eq!(
                parse_lane(&body(refused)).err(),
                Some(DbError::BadData(
                    "lane must be one of: Profile, Trace, Exception, Log, Metric.".to_string()
                ))
            );
        }
    }

    #[test]
    fn a_logs_page_starts_at_a_whole_number_up_to_ten_thousand() {
        assert_eq!(parse_logs_skip(&body(json!({}))).ok(), Some(0));
        assert_eq!(
            parse_logs_skip(&body(json!({ "skip": null }))).ok(),
            Some(0)
        );
        assert_eq!(parse_logs_skip(&body(json!({ "skip": 40 }))).ok(), Some(40));
        assert_eq!(
            parse_logs_skip(&body(json!({ "skip": 40.0 }))).ok(),
            Some(40)
        );
        assert_eq!(
            parse_logs_skip(&body(json!({ "skip": 10_000 }))).ok(),
            Some(10_000)
        );
        for refused in [json!(-1), json!(1.5), json!(10_001), json!("20")] {
            assert_eq!(
                parse_logs_skip(&body(json!({ "skip": refused }))).err(),
                Some(DbError::BadData(
                    "skip must be a whole number from 0 to 10000.".to_string()
                ))
            );
        }
    }

    #[test]
    fn a_fix_names_an_insight_and_perhaps_a_repository() {
        let id = Uuid::new_v4();
        assert_eq!(
            parse_fix_insight_id(&body(json!({ "insightId": id.to_string() }))).ok(),
            Some(id)
        );
        assert_eq!(
            parse_fix_insight_id(&body(json!({ "insightId": "nope" }))).err(),
            Some(DbError::BadData(
                "insightId must be an insight's ID.".to_string()
            ))
        );
        assert_eq!(parse_fix_repository_id(&body(json!({}))).ok(), Some(None));
        assert_eq!(
            parse_fix_repository_id(&body(json!({ "repositoryId": null }))).ok(),
            Some(None)
        );
        assert_eq!(
            parse_fix_repository_id(&body(json!({ "repositoryId": id.to_string() }))).ok(),
            Some(Some(id))
        );
        assert_eq!(
            parse_fix_repository_id(&body(json!({ "repositoryId": "" }))).err(),
            Some(DbError::BadData(
                "repositoryId must be a repository's ID.".to_string()
            ))
        );
    }

    #[test]
    fn a_run_stands_in_the_words_a_log_row_says() {
        let cases = [
            (Some("Queued"), false, "Waiting"),
            (None, false, "Waiting"),
            (Some("Running"), false, "Working"),
            (Some("WaitingForApproval"), false, "Working"),
            (Some("Completed"), false, "Done"),
            (Some("Completed"), true, "WaitingForYou"),
            (Some("NoFixFound"), false, "NothingToChange"),
            (Some("Cancelled"), false, "Stopped"),
            (Some("Error"), false, "Failed"),
            (Some("Stale"), false, "Failed"),
        ];
        for (status, needs_user_input, state) in cases {
            assert_eq!(log_state(Some(CODE_FIX), status, needs_user_input), state);
        }
        // Only a Code task waits for someone.
        assert_eq!(
            log_state(Some(INVESTIGATION), Some("Completed"), true),
            "Done"
        );
    }

    #[test]
    fn a_pull_request_entry_names_only_a_readable_repository() {
        let run = LoggedRun {
            id: Uuid::new_v4(),
            run_type: Some(CODE_FIX.to_string()),
            status: Some("Completed".to_string()),
            created_at: DateTime::parse_from_rfc3339("2026-12-18T04:00:00Z")
                .ok()
                .map(|at| at.with_timezone(&Utc)),
            ..LoggedRun::default()
        };
        let problem = Problem {
            id: Uuid::new_v4(),
            title: Some("Checkout is slow".to_string()),
            insight_type: Some("TraceSlowOperation".to_string()),
            ..Problem::default()
        };
        let latest = Turn {
            status: Some("Running".to_string()),
            ..Turn::default()
        };
        let repository = Repository {
            id: Uuid::new_v4(),
            name: Some("shop".to_string()),
            repository_hosted_at: Some("GitLab".to_string()),
            ..Repository::default()
        };
        let pull_request = PullRequest {
            number: Some(12),
            url: Some("https://gitlab.example.com/shop/-/merge_requests/12".to_string()),
            ..PullRequest::default()
        };
        let named = log_entry(
            &run,
            Some(&latest),
            &problem,
            Some(&repository),
            Some(&pull_request),
            Some("Ada"),
        );
        assert_eq!(
            named,
            json!({
                "runId": run.id.to_string(),
                "kind": "PullRequest",
                "at": "2026-12-18T04:00:00.000Z",
                "state": "Working",
                "insight": {
                    "id": problem.id.to_string(),
                    "title": "Checkout is slow",
                    "type": "TraceSlowOperation"
                },
                "requestedBy": "Ada",
                "taskId": run.id.to_string(),
                "repositoryName": "shop",
                "repositoryHostedAt": "GitLab",
                "pullRequest": {
                    "state": "open",
                    "number": 12,
                    "url": "https://gitlab.example.com/shop/-/merge_requests/12"
                }
            })
        );
        let unnamed = log_entry(&run, None, &problem, None, Some(&pull_request), None);
        assert_eq!(unnamed["state"], json!("Done"));
        assert!(unnamed.get("repositoryName").is_none());
        assert!(unnamed.get("pullRequest").is_none());
    }

    #[test]
    fn an_investigation_says_its_verdict_once_it_is_done() {
        let run = LoggedRun {
            id: Uuid::new_v4(),
            run_type: Some(INVESTIGATION.to_string()),
            status: Some("Completed".to_string()),
            ..LoggedRun::default()
        };
        let problem = Problem {
            id: Uuid::new_v4(),
            classification: Some("CodeFault".to_string()),
            ..Problem::default()
        };
        let entry = log_entry(&run, None, &problem, None, None, None);
        assert_eq!(entry["kind"], json!("Investigation"));
        assert_eq!(entry["classification"], json!("CodeFault"));
        assert!(entry.get("taskId").is_none());
        let running = LoggedRun {
            status: Some("Running".to_string()),
            ..run
        };
        assert!(log_entry(&running, None, &problem, None, None, None)
            .get("classification")
            .is_none());
    }
}
