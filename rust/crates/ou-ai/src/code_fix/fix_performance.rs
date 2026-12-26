//! AI SRE - a trace's performance fix (Node's `FixPerformanceTaskTrigger` and
//! `Utils/Suggestions/TracePerformanceFixSuggestion`): from a slow trace, one click opens a
//! pull request grounded in the trace's own spans.
//!
//! The gate that makes it honest is deterministic: the span tree must show a known pattern
//! ([`super::span_tree`]) that costs the request real time ([`is_finding_worth_fixing`]), or
//! nothing is offered and a click is refused - the agent never goes hunting for "something
//! slow". A person's click is held to the repositories they may use in Code
//! ([`super::start_gate`]), and to what Code's gate says. The findings, the service and the
//! spans' code locations are kept with the run when it is queued: spans are kept a short time,
//! and may be gone by the time a Runner takes it.
//!
//! The trace page asks first ([`suggestion_for_trace`]) and offers the button only when the
//! same gates would let the click through.

use std::collections::{HashMap, HashSet};

use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::on_its_way::{find_turn_on_its_way, Problem};
use super::span_tree::{analyze_trace, AnalyzableSpan, PerformanceFinding, PerformanceFindingType};
use super::start_gate::{
    is_everyones_blocker, repository_choices, suggestion_blocker, PolicyAsk, Refusals,
    ResolutionFacts,
};
use super::subject_run::{enqueue, has_connected_repository, is_ai_enabled, SubjectRun};
use super::suggested_fixes::SuggestedFixes;
use super::suggestion::{
    code_fix_offer, finished_fix_outcome, FinishedFixOutcome, Offer, OfferInput,
    FINISHED_FIX_STATUSES,
};
use crate::closed_loop::held_levels::held_at_manual;
use crate::code_task::telemetry::TraceSpan;
use crate::governance::AI_DISABLED_MESSAGE;

/// The spans of one trace the analysis reads (`MAX_ANALYZED_TRACE_SPANS`): the page and the
/// click read as many, so they see one tree.
pub const MAX_ANALYZED_TRACE_SPANS: u32 = 500;

/// The code locations a run keeps (`MAX_CODE_LOCATIONS`).
const MAX_CODE_LOCATIONS: usize = 10;

/// The least share of the trace a finding worth fixing costs, in percent
/// (`WORTH_FIXING_MIN_PERCENT_OF_TRACE`).
pub const WORTH_FIXING_MIN_PERCENT_OF_TRACE: f64 = 10.0;

/// `TRACE_NOT_WORTH_FIXING_MESSAGE`.
pub const TRACE_NOT_WORTH_FIXING_MESSAGE: &str = "Nothing in this trace is worth an AI performance fix. Fix performance with AI acts on a known pattern that costs the request real time: the same call made 5 or more times (100 ms or more together), 3 or more calls made one after another that could run together (100 ms or more together), or one call that takes most of the request on its own (500 ms or more) - in every case at least 10% of the request.";

/// `PERFORMANCE_FIX_ALREADY_DONE_MESSAGE`: a second fix of a trace whose fix did its work.
pub const PERFORMANCE_FIX_ALREADY_DONE_MESSAGE: &str = "OneUptime AI already worked on a fix for this trace. Open its task in Code to see how it came out, or to take it further.";

/// `NO_CONNECTED_REPOSITORY_FOR_PERFORMANCE_FIX_MESSAGE`.
pub const NO_CONNECTED_REPOSITORY_FOR_PERFORMANCE_FIX_MESSAGE: &str = "No connected repository exists for this project, so the agent has nowhere to open the performance-fix pull request. Connect one in Code.";

/// `PICK_A_REPOSITORY_FOR_THE_FIX_MESSAGE`.
pub const PICK_A_REPOSITORY_FOR_THE_FIX_MESSAGE: &str = "Several repositories are connected, and none could be matched to this trace's service or code. Pick the one that holds this code.";

/// A fix of the trace on its way.
const ALREADY_ON_ITS_WAY_MESSAGE: &str =
    "A performance fix task is already queued or running for this trace. Track its progress in Code.";

/// The least time a pattern must cost, in milliseconds (`WORTH_FIXING_MIN_MS`).
fn worth_fixing_min_ms(finding_type: PerformanceFindingType) -> f64 {
    match finding_type {
        PerformanceFindingType::NPlusOneQuery | PerformanceFindingType::SequentialSiblings => 100.0,
        PerformanceFindingType::DominantSpan => 500.0,
    }
}

/// `isFindingWorthFixing`: a pattern that costs the request real time.
pub fn is_finding_worth_fixing(finding: &PerformanceFinding) -> bool {
    finding.combined_duration_ms.is_finite()
        && finding.percent_of_trace.is_finite()
        && finding.combined_duration_ms >= worth_fixing_min_ms(finding.finding_type)
        && finding.percent_of_trace >= WORTH_FIXING_MIN_PERCENT_OF_TRACE
}

/// `getFindingsWorthFixing`.
pub fn findings_worth_fixing(findings: &[PerformanceFinding]) -> Vec<PerformanceFinding> {
    findings
        .iter()
        .filter(|finding| is_finding_worth_fixing(finding))
        .cloned()
        .collect()
}

/// What the trace page offers (`TracePerformanceFixSuggestion`).
#[derive(Debug, Clone, PartialEq)]
pub struct TracePerformanceFixSuggestion {
    /// What the page offers.
    pub offer: Offer,
    /// The top finding worth fixing: what the button says it fixes.
    pub finding: Option<PerformanceFinding>,
    /// How many findings are worth fixing: the pull request covers them all.
    pub finding_count: usize,
    /// Done: how the fix came out.
    pub fix_outcome: Option<FinishedFixOutcome>,
    /// SetUp: what Code's gate says stands in the way.
    pub blocker: Option<Value>,
    /// InProgress or Done: the fix's task in Code.
    pub task_id: Option<Uuid>,
    /// Act, when several repositories the person may use are connected and the trace's facts
    /// match none: those to pick from.
    pub repositories: Vec<Value>,
}

impl TracePerformanceFixSuggestion {
    /// `NO_TRACE_PERFORMANCE_FIX_SUGGESTION`.
    pub fn none() -> Self {
        Self {
            offer: Offer::None,
            finding: None,
            finding_count: 0,
            fix_outcome: None,
            blocker: None,
            task_id: None,
            repositories: Vec::new(),
        }
    }

    /// `tracePerformanceFixSuggestionToJSON`.
    pub fn to_json(&self) -> Value {
        json!({
            "offer": self.offer.as_str(),
            "finding": self.finding.as_ref().and_then(|finding| serde_json::to_value(finding).ok()),
            "findingCount": self.finding_count,
            "fixOutcome": self.fix_outcome.map(FinishedFixOutcome::as_str),
            "blocker": self.blocker,
            "aiRunId": self.task_id.map(|id| id.to_string()),
            "repositories": self.repositories,
        })
    }
}

/// What the offer is decided from (`TracePerformanceFixOfferInput`).
#[derive(Debug, Clone, Default)]
pub struct TraceOfferInput<'a> {
    /// Every finding of the trace.
    pub findings: &'a [PerformanceFinding],
    /// The project has AI on.
    pub is_ai_enabled: bool,
    /// A fix of the trace is queued or running.
    pub has_active_fix: bool,
    /// How a fix of it that did its work came out.
    pub finished_fix: Option<FinishedFixOutcome>,
    /// A repository to open the pull request in.
    pub has_connected_repository: bool,
    /// What Code's gate says.
    pub blocker: Option<Value>,
}

/// `getTracePerformanceFixOffer`: the offer, with the top finding worth fixing.
pub fn trace_performance_fix_offer(input: TraceOfferInput<'_>) -> TracePerformanceFixSuggestion {
    let worth_fixing = findings_worth_fixing(input.findings);
    let offer = code_fix_offer(OfferInput {
        is_ai_enabled: input.is_ai_enabled,
        applies: !worth_fixing.is_empty(),
        has_active_fix: input.has_active_fix,
        has_finished_fix: input.finished_fix.is_some(),
        has_connected_repository: input.has_connected_repository,
        is_blocked: input.blocker.is_some(),
        // The finding is on screen: worth a quiet "connect a repository" link.
        is_backed_by_evidence: true,
    });
    if offer == Offer::None {
        return TracePerformanceFixSuggestion::none();
    }
    TracePerformanceFixSuggestion {
        offer,
        finding: worth_fixing.first().cloned(),
        finding_count: worth_fixing.len(),
        fix_outcome: input.finished_fix.filter(|_| offer == Offer::Done),
        // A repository to connect comes first: Code's gate needs one to ask.
        blocker: input
            .blocker
            .filter(|_| offer == Offer::SetUp && input.has_connected_repository),
        task_id: None,
        repositories: Vec::new(),
    }
}

/// One trace's spans as the analysis reads them, and the entity most of them are of
/// (`PerformanceTraceSpans`).
#[derive(Debug, Clone, Default)]
pub struct PerformanceTrace {
    /// The spans, in milliseconds, their attributes as text.
    pub spans: Vec<AnalyzableSpan>,
    /// The most frequent `primaryEntityId`: a service, when the spans came from one.
    pub dominant_entity_id: Option<Uuid>,
}

impl PerformanceTrace {
    /// The trace of the spans the person read (`loadTraceSpans`, `toAnalyzableSpans`).
    pub fn of(spans: &[TraceSpan]) -> Self {
        let mut counts: Vec<(Uuid, usize)> = Vec::new();
        for entity in spans.iter().filter_map(|span| span.primary_entity_id) {
            match counts.iter_mut().find(|(known, _)| *known == entity) {
                Some((_, count)) => *count += 1,
                None => counts.push((entity, 1)),
            }
        }
        let mut dominant: Option<(Uuid, usize)> = None;
        for (entity, count) in counts {
            if dominant.is_none_or(|(_, most)| count > most) {
                dominant = Some((entity, count));
            }
        }
        Self {
            spans: spans
                .iter()
                .map(|span| AnalyzableSpan {
                    span_id: span.span_id.clone(),
                    parent_span_id: Some(span.parent_span_id.clone()).filter(|id| !id.is_empty()),
                    name: span.name.clone(),
                    start_ms: Some(span.start_time_unix_nano / 1_000_000.0),
                    end_ms: Some(span.end_time_unix_nano / 1_000_000.0),
                    duration_ms: Some(span.duration_unix_nano / 1_000_000.0),
                    attributes: span.attributes.clone(),
                })
                .collect(),
            dominant_entity_id: dominant.map(|(entity, _)| entity),
        }
    }
}

fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!(
        "a trace's performance fix could not be decided: {error}"
    ))
}

fn bad(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// The service the trace's dominant entity is, by name, when it is one (`getServiceName`).
async fn service_name(
    pool: &PgPool,
    project_id: Uuid,
    entity: Option<Uuid>,
) -> Result<Option<String>, DbError> {
    let Some(entity) = entity else {
        return Ok(None);
    };
    let name: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT "name" FROM "Service" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(entity)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    Ok(name.flatten().filter(|name| !name.is_empty()))
}

/// `collectCodeLocations`: the `code.*` attributes of the spans the findings implicate, once a
/// file, at most [`MAX_CODE_LOCATIONS`] - what the repository is resolved by.
pub fn code_locations(spans: &[AnalyzableSpan], findings: &[PerformanceFinding]) -> Vec<Value> {
    let implicated: HashSet<&str> = findings
        .iter()
        .flat_map(|finding| finding.implicated_spans.iter())
        .map(|span| span.span_id.as_str())
        .collect();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut locations = Vec::new();
    for span in spans {
        if !implicated.contains(span.span_id.as_str()) {
            continue;
        }
        let attribute = |names: [&str; 2]| {
            names
                .iter()
                .find_map(|name| span.attributes.get(*name))
                .map(String::as_str)
                .filter(|value| !value.is_empty())
        };
        let Some(file_path) = attribute(["code.filepath", "code.file.path"]) else {
            continue;
        };
        if !seen.insert(file_path) {
            continue;
        }
        let mut location = Map::from_iter([("filePath".to_string(), json!(file_path))]);
        if let Some(function) = attribute(["code.function", "code.function.name"]) {
            location.insert("functionName".to_string(), json!(function));
        }
        let line = attribute(["code.lineno", "code.line.number"])
            .and_then(|line| line.trim().parse::<i64>().ok());
        if let Some(line) = line {
            location.insert("lineNumber".to_string(), json!(line));
        }
        locations.push(Value::Object(location));
        if locations.len() >= MAX_CODE_LOCATIONS {
            break;
        }
    }
    locations
}

/// The code locations as a stack trace the path matcher reads (`getPerformanceStackTrace`).
pub fn performance_stack_trace(locations: &[Value]) -> Option<String> {
    let lines: Vec<String> = locations
        .iter()
        .filter_map(|location| {
            let path = location.get("filePath").and_then(Value::as_str)?;
            let function = location
                .get("functionName")
                .and_then(Value::as_str)
                .map_or_else(String::new, |function| format!("{function} "));
            let line = location
                .get("lineNumber")
                .and_then(Value::as_i64)
                .unwrap_or(1);
            Some(format!("    at {function}({path}:{line})"))
        })
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// The context a performance fix carries (`buildTaskContext`): the trace's evidence.
fn task_context(
    trace_id: &str,
    service_name: Option<&str>,
    findings: &[PerformanceFinding],
    code_locations: Vec<Value>,
) -> Map<String, Value> {
    let mut context = Map::from_iter([
        ("traceId".to_string(), json!(trace_id)),
        (
            "performanceFindings".to_string(),
            serde_json::to_value(findings).unwrap_or_else(|_| json!([])),
        ),
        ("codeLocations".to_string(), Value::Array(code_locations)),
    ]);
    if let Some(service_name) = service_name {
        context.insert("serviceName".to_string(), json!(service_name));
    }
    context
}

/// The newest fix of the trace that did its work (`findFinishedPerformanceFixRunForTrace`):
/// its task, its status and whether a person asked for it.
async fn finished_run(
    pool: &PgPool,
    project_id: Uuid,
    trace_id: &str,
) -> Result<Option<(Uuid, String)>, sqlx::Error> {
    let statuses: Vec<String> = FINISHED_FIX_STATUSES
        .iter()
        .map(ToString::to_string)
        .collect();
    let row = sqlx::query(
        r#"SELECT "_id", "status", "codeTaskId" FROM "AIRun"
            WHERE "projectId" = $1 AND "runType" = 'CodeFix' AND "codeFixTaskType" = 'FixPerformance'
              AND "status" = ANY($2) AND "taskContext" @> $3 AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC, "_id" DESC
            LIMIT 1"#,
    )
    .bind(project_id)
    .bind(statuses)
    .bind(json!({ "traceId": trace_id }))
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        let id: Uuid = row.try_get("_id")?;
        let task: Option<Uuid> = row.try_get("codeTaskId")?;
        let status: Option<String> = row.try_get("status")?;
        Ok((task.unwrap_or(id), status.unwrap_or_default()))
    })
    .transpose()
}

/// How the fix that did its work stands now, from its task's latest turn
/// (`findFinishedFix`): none while a reply works on it again.
async fn finished_fix(
    pool: &PgPool,
    project_id: Uuid,
    trace_id: &str,
) -> Result<Option<(Uuid, Option<FinishedFixOutcome>)>, sqlx::Error> {
    let Some((task_id, status)) = finished_run(pool, project_id, trace_id).await? else {
        return Ok(None);
    };
    let latest = sqlx::query(
        r#"SELECT "status", "needsUserInput" FROM "AIRun"
            WHERE "projectId" = $1 AND "runType" = 'CodeFix' AND "deletedAt" IS NULL
              AND ("_id" = $2 OR "codeTaskId" = $2)
            ORDER BY ("codeTaskId" IS NULL) ASC, "createdAt" DESC, "_id" DESC
            LIMIT 1"#,
    )
    .bind(project_id)
    .bind(task_id)
    .fetch_optional(pool)
    .await?;
    let (latest_status, needs_input) = match latest {
        Some(row) => (
            row.try_get::<Option<String>, _>("status")?,
            row.try_get::<Option<bool>, _>("needsUserInput")?,
        ),
        None => (Some(status.clone()), None),
    };
    Ok(Some((
        task_id,
        finished_fix_outcome(&status, latest_status.as_deref(), needs_input),
    )))
}

/// The trace's spans as `person` may read them (`loadTraceSpans`): none when there is no such
/// trace, or none of it is theirs to read.
async fn read_trace(
    fixes: &SuggestedFixes,
    person: &InteractionProps,
    project_id: Uuid,
    trace_id: &str,
) -> Result<PerformanceTrace, DbError> {
    let telemetry = fixes.telemetry().ok_or_else(|| {
        DbError::Database("This server reads no trace for a performance fix.".to_string())
    })?;
    let spans = telemetry
        .trace_spans(person, project_id, trace_id, MAX_ANALYZED_TRACE_SPANS)
        .await?;
    Ok(PerformanceTrace::of(&spans))
}

/// `getSuggestionForTrace`: what the trace page offers for the trace, decided by the gates the
/// click is held to, in their order. Its spans are read as `reader` may read them, and only
/// while the project has AI on; a fix on its way or done is read as its task's page reads it.
pub async fn suggestion_for_trace(
    fixes: &SuggestedFixes,
    project_id: Uuid,
    trace_id: &str,
    reader: &InteractionProps,
) -> Result<TracePerformanceFixSuggestion, DbError> {
    let (db, pool) = (fixes.db(), fixes.pool());
    if trace_id.is_empty() || !is_ai_enabled(pool, project_id).await? {
        return Ok(TracePerformanceFixSuggestion::none());
    }
    let trace = read_trace(fixes, reader, project_id, trace_id).await?;
    let findings = analyze_trace(&trace.spans);
    let worth_fixing = findings_worth_fixing(&findings);
    if worth_fixing.is_empty() {
        return Ok(TracePerformanceFixSuggestion::none());
    }
    let mut connection = pool.acquire().await.map_err(failed)?;
    let active = find_turn_on_its_way(&mut connection, project_id, &Problem::of_trace(trace_id))
        .await
        .map_err(failed)?;
    drop(connection);
    let finished = match active {
        Some(_) => None,
        None => finished_fix(pool, project_id, trace_id)
            .await
            .map_err(failed)?,
    };
    let fix_task_id = active
        .map(|turn| turn.task_id())
        .or_else(|| finished.map(|(task_id, _)| task_id));
    if let Some(task_id) = fix_task_id {
        let readable = fixes
            .runs(project_id)
            .readable_ids(&[task_id], reader)
            .await?;
        if !readable.contains(&task_id) {
            return Ok(trace_performance_fix_offer(TraceOfferInput {
                findings: &findings,
                is_ai_enabled: true,
                finished_fix: Some(FinishedFixOutcome::Hidden),
                has_connected_repository: true,
                ..TraceOfferInput::default()
            }));
        }
    }
    let is_working_again = finished.is_some_and(|(_, outcome)| outcome.is_none());
    let mut has_connected = active.is_some()
        || finished.is_some()
        || has_connected_repository(db, pool, project_id, None).await?;
    let mut blocker = None;
    let mut is_repository_resolved = false;
    let mut usage = None;
    if active.is_none() && finished.is_none() && has_connected {
        let start_gate = fixes.start_gate();
        let use_of = start_gate.usable_repositories(project_id, reader).await?;
        has_connected = use_of.connected_count > 0;
        if has_connected {
            let service = service_name(pool, project_id, trace.dominant_entity_id).await?;
            let locations = code_locations(&trace.spans, &worth_fixing);
            let facts = ResolutionFacts {
                stack_trace: performance_stack_trace(&locations),
                service_name: service.clone(),
            };
            let context = task_context(trace_id, service.as_deref(), &worth_fixing, locations);
            let start = start_gate
                .check(
                    reader,
                    project_id,
                    &facts,
                    &use_of.allowance,
                    &PolicyAsk::of(CodeFixTaskType::FixPerformance),
                    &context,
                )
                .await;
            if use_of.usable.is_empty() && !is_everyones_blocker(start.blocker.as_ref()) {
                return Ok(TracePerformanceFixSuggestion::none());
            }
            blocker = start
                .blocker
                .as_ref()
                .map(|blocker| suggestion_blocker(blocker, start.code_repository_id));
            is_repository_resolved = start.code_repository_id.is_some();
        }
        usage = Some(use_of);
    }
    let mut suggestion = trace_performance_fix_offer(TraceOfferInput {
        findings: &findings,
        is_ai_enabled: true,
        has_active_fix: active.is_some() || is_working_again,
        finished_fix: finished.and_then(|(_, outcome)| outcome),
        has_connected_repository: has_connected,
        blocker,
    });
    if matches!(suggestion.offer, Offer::InProgress | Offer::Done) {
        suggestion.task_id = fix_task_id;
    }
    // Offered, and the trace's facts found no repository for certain: the person picks one.
    if suggestion.offer == Offer::Act && !is_repository_resolved {
        if let Some(usage) = &usage {
            let choices = repository_choices(usage);
            if choices.len() > 1 {
                suggestion.repositories = choices;
            }
        }
    }
    Ok(suggestion)
}

/// What a person's click on "Fix performance with AI" asks.
#[derive(Debug, Clone)]
pub struct PerformanceFixAsked<'a> {
    /// The project of the trace.
    pub project_id: Uuid,
    /// The trace.
    pub trace_id: &'a str,
    /// Who clicked.
    pub user_id: Uuid,
    /// Their permissions, pinned to the project.
    pub person: &'a InteractionProps,
    /// The repository they picked, when the page asked for a pick.
    pub picked_repository_id: Option<Uuid>,
}

/// `createPerformanceFixTaskFromTrace`: queues the trace's performance fix for the person, and
/// answers its run. Refused, naming the gate: AI off, no finding worth fixing, no connected
/// repository, a fix of the trace on its way or one that did its work, a repository the person
/// may not use, what Code's gate says, or a pick to make.
pub async fn create_from_trace(
    fixes: &SuggestedFixes,
    asked: PerformanceFixAsked<'_>,
) -> Result<Uuid, DbError> {
    let (db, pool) = (fixes.db(), fixes.pool());
    // The read is the access check: no spans back means no such trace, or not the person's.
    let trace = read_trace(fixes, asked.person, asked.project_id, asked.trace_id).await?;
    if trace.spans.is_empty() {
        return Err(bad("Trace not found (or you do not have access to it)."));
    }
    if !is_ai_enabled(pool, asked.project_id).await? {
        return Err(bad(AI_DISABLED_MESSAGE));
    }
    let findings = findings_worth_fixing(&analyze_trace(&trace.spans));
    if findings.is_empty() {
        return Err(bad(TRACE_NOT_WORTH_FIXING_MESSAGE));
    }
    if !has_connected_repository(db, pool, asked.project_id, None).await? {
        return Err(bad(NO_CONNECTED_REPOSITORY_FOR_PERFORMANCE_FIX_MESSAGE));
    }
    let mut connection = pool.acquire().await.map_err(failed)?;
    if find_turn_on_its_way(
        &mut connection,
        asked.project_id,
        &Problem::of_trace(asked.trace_id),
    )
    .await
    .map_err(failed)?
    .is_some()
    {
        return Err(bad(ALREADY_ON_ITS_WAY_MESSAGE));
    }
    drop(connection);
    if finished_run(pool, asked.project_id, asked.trace_id)
        .await
        .map_err(failed)?
        .is_some()
    {
        return Err(bad(PERFORMANCE_FIX_ALREADY_DONE_MESSAGE));
    }
    let service = service_name(pool, asked.project_id, trace.dominant_entity_id).await?;
    let locations = code_locations(&trace.spans, &findings);
    let facts = ResolutionFacts {
        stack_trace: performance_stack_trace(&locations),
        service_name: service.clone(),
    };
    let mut context = task_context(asked.trace_id, service.as_deref(), &findings, locations);
    // The run is read by those who may read the service (`ou_db_pg::ai_run_privacy`).
    if let Some(service_id) = trace.dominant_entity_id.filter(|_| service.is_some()) {
        context.insert(
            "telemetryServiceId".to_string(),
            json!(service_id.to_string()),
        );
    }
    let code_repository_id = fixes
        .start_gate()
        .decide_repository(
            asked.project_id,
            &mut context,
            asked.person,
            asked.picked_repository_id,
            &facts,
            Refusals {
                no_connected_repository: NO_CONNECTED_REPOSITORY_FOR_PERFORMANCE_FIX_MESSAGE,
                pick_a_repository: PICK_A_REPOSITORY_FOR_THE_FIX_MESSAGE,
            },
            &PolicyAsk::of(CodeFixTaskType::FixPerformance),
        )
        .await?;
    enqueue(
        db,
        pool,
        SubjectRun {
            project_id: asked.project_id,
            task_type: Some(CodeFixTaskType::FixPerformance),
            user_id: Some(asked.user_id),
            task_context: context,
            code_repository_id: Some(code_repository_id),
            ..SubjectRun::default()
        },
    )
    .await
}

/// `createPerformanceFixTaskFromFindings`: queues the performance fix of a trace from findings
/// read before (a latency regression's, kept with the AI insight that is `insight_id`), as
/// OneUptime's own: no person asked, so it is queued without a repository decided for anyone,
/// and starts in the one its trace's code resolves to. Stamped with the insight it came from.
/// Refused, naming the gate: AI off, performance fixes held at Level 0, no finding worth fixing,
/// no connected repository, a fix of the trace on its way, or one that did its work.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn create_from_findings(
    db: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    trace_id: &str,
    service_name: Option<&str>,
    findings: &[PerformanceFinding],
    code_locations: Vec<Value>,
    insight_id: Uuid,
) -> Result<Uuid, DbError> {
    if trace_id.is_empty() {
        return Err(bad(
            "A traceId is required to create a performance fix task.",
        ));
    }
    if !is_ai_enabled(pool, project_id).await? {
        return Err(bad(AI_DISABLED_MESSAGE));
    }
    let kind = CodeFixTaskType::FixPerformance;
    if let Some(held) = held_at_manual(pool, project_id, kind, None).await? {
        return Err(bad(held));
    }
    let findings = findings_worth_fixing(findings);
    if findings.is_empty() {
        return Err(bad(TRACE_NOT_WORTH_FIXING_MESSAGE));
    }
    if !has_connected_repository(db, pool, project_id, None).await? {
        return Err(bad(NO_CONNECTED_REPOSITORY_FOR_PERFORMANCE_FIX_MESSAGE));
    }
    let mut connection = pool.acquire().await.map_err(failed)?;
    if find_turn_on_its_way(&mut connection, project_id, &Problem::of_trace(trace_id))
        .await
        .map_err(failed)?
        .is_some()
    {
        return Err(bad(ALREADY_ON_ITS_WAY_MESSAGE));
    }
    drop(connection);
    if finished_run(pool, project_id, trace_id)
        .await
        .map_err(failed)?
        .is_some()
    {
        return Err(bad(PERFORMANCE_FIX_ALREADY_DONE_MESSAGE));
    }
    let run_id = enqueue(
        db,
        pool,
        SubjectRun {
            project_id,
            task_type: Some(CodeFixTaskType::FixPerformance),
            task_context: task_context(trace_id, service_name, &findings, code_locations),
            ..SubjectRun::default()
        },
    )
    .await?;
    // Provenance: the run names the insight that opened it.
    sqlx::query(
        r#"UPDATE "AIRun" SET "triggeredByAiInsightId" = $2 WHERE "_id" = $1 AND "projectId" = $3"#,
    )
    .bind(run_id)
    .bind(insight_id)
    .bind(project_id)
    .execute(pool)
    .await
    .map_err(failed)?;
    Ok(run_id)
}

/// The implicated spans of the findings, each once (`spanSummaries`).
pub fn span_summaries(findings: &[PerformanceFinding]) -> Vec<Value> {
    let mut seen: HashMap<&str, ()> = HashMap::new();
    findings
        .iter()
        .flat_map(|finding| finding.implicated_spans.iter())
        .filter(|span| seen.insert(span.span_id.as_str(), ()).is_none())
        .filter_map(|span| serde_json::to_value(span).ok())
        .collect()
}
