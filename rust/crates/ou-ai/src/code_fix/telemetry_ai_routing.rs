//! THE PULL REQUESTS ONEUPTIME AI OPENS ON ITS OWN FOR WHAT A TELEMETRY PRODUCT'S AI FOUND
//! (Node's `TelemetryAiRouting`, its fix half; the investigations are
//! [`crate::insight_triage::start_waiting_triages`]).
//!
//! On each product's look (every scan for Exceptions, once an hour for the others), each
//! product whose problems OneUptime looks for and whose "Open pull requests automatically"
//! switch is on reads its open problems that are still being found and have no fix yet, the
//! most severe first; the product's AI rules decide, by the
//! service a problem is in, whether OneUptime AI fixes it without asking, and where
//! ([`crate::ai_rules::telemetry_work`]). A rule that asks first leaves the fix to a person, on
//! the finding (Fix with AI). A problem whose fix waits for the investigation's verdict - a
//! failing operation, an error log, a new or rising exception - gets its pull request only once
//! the investigation found the code at fault, or, for an exception, an expected error to handle
//! better ([`FixVerdict`]). Each problem gets one fix, ever.
//!
//! The fix is the product's own: a request in Code for Traces, Logs and Metrics
//! ([`super::request_insight_fix::start_on_its_own`]) and for Profiles
//! ([`super::profile_fix::start_on_its_own`]), and the exception's own AI task for Exceptions
//! ([`super::exception_insight_fix::start_on_its_own`]). Every one is held to what a person
//! asking would meet - Code's gate, read with the project's plan, in a repository the rules
//! allow - and to OneUptime's own limits: at most
//! [`TELEMETRY_AI_MAX_AUTOMATIC_FIXES_PER_DAY`] a day in a project, every product together,
//! and each repository's cap on open AI pull requests. A fix that cannot start yet is looked at
//! again on the next scan, while the problem is still being found.
//!
//! Never fails the scan: one problem's failure is logged and the others go on.

use ou_runtime::job_failures::one_failed;
use std::collections::HashMap;
use std::collections::HashSet;

use chrono::{DateTime, Duration, Utc};
use ou_code_host::allowance::CodeRepositoryAllowance;
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{DbError, InteractionProps};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::exception_insight_fix;
use super::log_insight_fix::LogRequests;
use super::metric_insight_fix::MetricRequests;
use super::profile_fix;
use super::request_insight_fix;
use super::subject_run::has_connected_repository;
use super::telemetry_ai_fix::{active_task_id_for_insight, LaneFinding};
use super::trace_insight_fix::TraceRequests;
use crate::ai_rules::{
    telemetry_rules, telemetry_work, RuleFix, RuleService, TelemetryRule, TelemetryWork,
};
use crate::closed_loop::held_levels::held_at_manual;
use crate::code_task::access::Repository;
use crate::code_task::telemetry_ai::{count_automatic_fixes_today, oneuptime_gate_props};
use crate::code_task::CodeTaskApiState;
use crate::insight_scan::attention::is_worked_on;
use crate::insight_scan::turns::{turn_of_finding, StillFound};
use crate::pipelines::{OpenPullRequestCap, OpenPullRequestCapDecision};
use crate::telemetry_ai::lanes::{
    FixVerdict, TelemetryAiLane, TELEMETRY_AI_LANES, TELEMETRY_AI_MAX_AUTOMATIC_FIXES_PER_DAY,
    TELEMETRY_AI_PROBLEMS_PER_PAGE,
};

/// Why OneUptime AI opened no pull request for a problem now (each lane's `*InsightFixSkip`):
/// it is looked at again on the next scan, while the problem is still being found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FixSkip {
    /// The finding holds nothing to fix by.
    NoEvidence,
    /// The day's share of pull requests OneUptime opens on its own is used up.
    DailyLimit,
    /// No repository the rules allow is connected.
    NoRepository,
    /// None of them holds the code for certain.
    RepositoryNotFound,
    /// Code's gate says no, in its own words: the plan, the bill, the provider, a Runner. Or
    /// people hold this kind of fix at Level 0.
    Blocked(String),
    /// The repository holds as many open AI pull requests as it allows.
    AtPullRequestCap,
    /// The exception is resolved or archived.
    ExceptionClosed,
    /// A person declined OneUptime AI's fixes of the exception.
    Declined,
    /// The investigation found neither a fault of the code nor an expected error.
    NoVerdict,
    /// The exception's stack trace holds no frame of the application's own code.
    NotOwnCode,
    /// The exception's own task refused to start, in its own words.
    Refused(String),
}

impl FixSkip {
    /// What a debug line says of it.
    pub fn describe(&self) -> String {
        match self {
            Self::NoEvidence => "the finding holds no evidence to fix by".to_string(),
            Self::DailyLimit => format!(
                "OneUptime AI opened its {TELEMETRY_AI_MAX_AUTOMATIC_FIXES_PER_DAY} pull requests of the day"
            ),
            Self::NoRepository => "no repository the AI rules allow is connected".to_string(),
            Self::RepositoryNotFound => {
                "no repository the AI rules allow holds the code for certain".to_string()
            }
            Self::Blocked(message) | Self::Refused(message) => message.clone(),
            Self::AtPullRequestCap => {
                "the repository holds as many open AI pull requests as it allows".to_string()
            }
            Self::ExceptionClosed => "the exception is resolved or archived".to_string(),
            Self::Declined => "OneUptime AI's fixes of the exception were declined".to_string(),
            Self::NoVerdict => "the investigation found nothing to fix".to_string(),
            Self::NotOwnCode => {
                "the exception's stack trace holds none of the application's own code".to_string()
            }
        }
    }
}

/// What a lane's fix starter did for one problem (`TelemetryAiFixResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutomaticFix {
    /// The task started - or, already on its way, the one that is the problem's fix.
    Started(Uuid),
    /// Why none was started now.
    Skipped(FixSkip),
}

/// What one scan's pull requests did for a project (`TelemetryAiSweepResult`, its fix half).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FixSweep {
    /// The open problems with no fix that were looked at.
    pub problems_read: u64,
    /// The pull requests started, or found on their way, and linked to their problems.
    pub fixes_started: u64,
    /// Problems whose rules' wait is not over yet.
    pub waiting: u64,
    /// Problems whose pull request waits for the investigation's verdict.
    pub waiting_for_verdict: u64,
}

/// The day's share, checked before anything else is read (`countStartedToday`).
pub(crate) async fn daily_share_skip(
    code: &CodeTaskApiState,
    project_id: Uuid,
) -> Result<Option<FixSkip>, DbError> {
    Ok((count_automatic_fixes_today(code, project_id).await?
        >= TELEMETRY_AI_MAX_AUTOMATIC_FIXES_PER_DAY)
        .then_some(FixSkip::DailyLimit))
}

/// Whether a repository the rules allow is connected (`SubjectCodeFixRun.hasConnectedRepository`).
pub(crate) async fn has_allowed_repository(
    code: &CodeTaskApiState,
    project_id: Uuid,
    allowance: &CodeRepositoryAllowance,
) -> Result<bool, DbError> {
    has_connected_repository(code.db(), code.pool(), project_id, Some(allowance)).await
}

/// Whether one more AI pull request may open in the repository (`OpenPullRequestCap`): with no
/// cap set, always; with a cap of 0 or less, never; else while fewer than that many are open.
pub(crate) fn open_pull_request_cap_allows(limit: Option<i32>, open_count: i64) -> bool {
    match limit {
        None => true,
        Some(limit) if limit <= 0 => false,
        Some(limit) => open_count < i64::from(limit),
    }
}

/// What the repository's cap on open AI pull requests decides of one more, with how many are
/// open (`OpenPullRequestCap.checkForRepository`); none when there is no such repository.
pub(crate) async fn open_pull_request_cap(
    pool: &PgPool,
    repository_id: Uuid,
) -> Result<Option<OpenPullRequestCapDecision>, DbError> {
    let row = sqlx::query(
        r#"SELECT r."maxOpenFixPullRequests",
                  (SELECT COUNT(*) FROM "AIAgentTaskPullRequest" pr
                    WHERE pr."codeRepositoryId" = r."_id" AND pr."pullRequestState" = 'open'
                      AND pr."deletedAt" IS NULL) AS "openCount"
             FROM "CodeRepository" r WHERE r."_id" = $1 AND r."deletedAt" IS NULL"#,
    )
    .bind(repository_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    let Some(row) = row else {
        return Ok(None);
    };
    let open: i64 = row.try_get("openCount").map_err(failed)?;
    Ok(Some(OpenPullRequestCap::evaluate(
        row.try_get("maxOpenFixPullRequests").map_err(failed)?,
        usize::try_from(open).unwrap_or(usize::MAX),
    )))
}

/// Whether the repository's cap lets one more AI pull request open; none when there is no such
/// repository.
pub(crate) async fn pull_request_cap(
    pool: &PgPool,
    repository_id: Uuid,
) -> Result<Option<bool>, DbError> {
    let cap = open_pull_request_cap(pool, repository_id).await?;
    Ok(cap.map(|cap| cap.allowed))
}

/// The repository `repository_id` that a request in Code OneUptime makes on its own works in,
/// once people do not hold such requests at Level 0, and Code's gate - read with the project's
/// plan, as a person asking there would meet it - and the repository's cap let it; else why not.
pub(crate) async fn repository_to_fix_in(
    code: &CodeTaskApiState,
    project_id: Uuid,
    repository_id: Uuid,
) -> Result<Result<Repository, FixSkip>, DbError> {
    let root = InteractionProps::root();
    let Some(repository) = code
        .access(&root, project_id)
        .find_readable_repository(repository_id)
        .await?
    else {
        return Ok(Err(FixSkip::NoRepository));
    };
    let kind = CodeFixTaskType::CodeRequest;
    if let Some(held) = held_at_manual(code.pool(), project_id, kind, Some(repository.id)).await? {
        return Ok(Err(FixSkip::Blocked(held)));
    }
    let props = oneuptime_gate_props(code, project_id).await;
    if let Some(blocker) = code
        .gate()
        .blocker(&props, project_id, Some(&repository), true)
        .await
    {
        return Ok(Err(FixSkip::Blocked(blocker.message)));
    }
    match pull_request_cap(code.pool(), repository.id).await? {
        None => Ok(Err(FixSkip::NoRepository)),
        Some(false) => Ok(Err(FixSkip::AtPullRequestCap)),
        Some(true) => Ok(Ok(repository)),
    }
}

/// The task about the finding already on its way: it is the finding's fix
/// (`findActiveTaskIdForInsight`).
pub(crate) async fn fix_on_its_way(
    code: &CodeTaskApiState,
    project_id: Uuid,
    finding: &LaneFinding,
) -> Result<Option<AutomaticFix>, DbError> {
    Ok(
        active_task_id_for_insight(code.pool(), project_id, finding.id)
            .await?
            .map(AutomaticFix::Started),
    )
}

fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!(
        "a pull request OneUptime AI opens on its own could not be decided: {error}"
    ))
}

/// What the product's fix switch and AI rules let happen to one problem now
/// (`getTelemetryAiNextSteps`, its fix half).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixStep {
    /// Open its pull request now.
    Start,
    /// The rules' wait is not over yet.
    Waiting,
    /// Its pull request waits for the investigation's verdict.
    WaitingForVerdict,
    /// Nothing opens on its own: the rules do not fix it without asking, or the verdict says
    /// the code is not at fault.
    Nothing,
}

/// The step for a problem first found at `first_seen`, with no fix yet, whose rules decided
/// `work` and whose investigation stands at `verdict`.
pub fn fix_step(
    work: &TelemetryWork,
    first_seen: DateTime<Utc>,
    verdict: FixVerdict,
    now: DateTime<Utc>,
) -> FixStep {
    if work.fix != RuleFix::WithoutAsking {
        return FixStep::Nothing;
    }
    if now - first_seen < Duration::minutes(i64::from(work.wait_minutes)) {
        return FixStep::Waiting;
    }
    match verdict {
        FixVerdict::Pending => FixStep::WaitingForVerdict,
        verdict if verdict.opens_fix() => FixStep::Start,
        _ => FixStep::Nothing,
    }
}

/// One lane's switches in a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LaneSwitches {
    lane: TelemetryAiLane,
    /// Both its insights switch and its fix switch are on (`isFixOn`).
    is_fix_on: bool,
}

/// Whether the project has AI on, and each lane's switches (`TELEMETRY_AI_PROJECT_SELECT`).
async fn lane_switches(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Option<Vec<LaneSwitches>>, sqlx::Error> {
    // Each column is one of the lanes' own names.
    let columns: Vec<String> = TELEMETRY_AI_LANES
        .iter()
        .flat_map(|lane| [lane.insights_switch_column, lane.fix_switch_column])
        .map(|column| format!(r#""{column}""#))
        .collect();
    let sql = format!(
        r#"SELECT COALESCE("enableAi", TRUE) AS "enableAi", {}
             FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        columns.join(", ")
    );
    let Some(row) = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(None);
    };
    if !row.try_get::<bool, _>("enableAi")? {
        return Ok(None);
    }
    let on = |column: &str| -> Result<bool, sqlx::Error> {
        Ok(row.try_get::<Option<bool>, _>(column)? == Some(true))
    };
    TELEMETRY_AI_LANES
        .iter()
        .map(|definition| {
            Ok(LaneSwitches {
                lane: definition.lane,
                is_fix_on: on(definition.insights_switch_column)?
                    && on(definition.fix_switch_column)?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map(Some)
}

/// A problem waiting for its fix, with the service its rules match on.
struct WaitingProblem {
    finding: LaneFinding,
    first_seen: DateTime<Utc>,
    has_triage_completed: bool,
    service: RuleService,
}

/// The problems of the types `$2` that OneUptime AI works on, still being found, with no fix yet:
/// last found since `$3`, or, those found in one of the turns `$4`, since the time at its place in
/// `$5`.
fn without_fix() -> String {
    format!(
        r#"i."projectId" = $1 AND i."insightType" = ANY($2)
              AND {} AND i."fixAiRunId" IS NULL
              AND i."lastSeenAt" >= COALESCE(
                    ($5::timestamptz[])[array_position($4::text[], {})], $3)
              AND i."deletedAt" IS NULL"#,
        is_worked_on(),
        turn_of_finding()
    )
}

fn insight_types_of(lane: TelemetryAiLane) -> Vec<String> {
    lane.definition()
        .insight_types
        .iter()
        .map(|insight_type| (*insight_type).to_string())
        .collect()
}

/// How many problems of the lane [`waiting_problems`] reads, page by page.
async fn count_waiting_problems(
    pool: &PgPool,
    project_id: Uuid,
    lane: TelemetryAiLane,
    still_found: &StillFound,
    now: DateTime<Utc>,
) -> Result<i64, sqlx::Error> {
    let (waited, since) = still_found.waited(lane, now);
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT COUNT(*) FROM "AIInsight" i WHERE {}"#,
        without_fix()
    )))
    .bind(project_id)
    .bind(insight_types_of(lane))
    .bind(still_found.since(lane, None, now))
    .bind(waited)
    .bind(since)
    .fetch_one(pool)
    .await
}

/// A page of the lane's open problems still being found, with no fix yet, the most severe first,
/// after the first `offset` (`sweepLane`'s read).
async fn waiting_problems(
    pool: &PgPool,
    project_id: Uuid,
    lane: TelemetryAiLane,
    still_found: &StillFound,
    now: DateTime<Utc>,
    offset: i64,
) -> Result<Vec<WaitingProblem>, sqlx::Error> {
    let (waited, since) = still_found.waited(lane, now);
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT i."_id", i."insightType", i.status::text AS status, i."serviceName",
                  i."telemetryServiceId", i."telemetryExceptionId", i."evidence",
                  i.classification::text AS classification, i."firstSeenAt",
                  i."triageCompletedAt" IS NOT NULL AS "hasTriageCompleted",
                  s."_id" AS "serviceId", s.name AS "ruleServiceName",
                  ARRAY(SELECT "labelId" FROM "ServiceLabel" WHERE "serviceId" = s."_id") AS "labelIds"
             FROM "AIInsight" i
             LEFT JOIN "Service" s ON s."_id" = i."telemetryServiceId" AND s."projectId" = $1
                                   AND s."deletedAt" IS NULL
            WHERE {}
            ORDER BY array_position(ARRAY['Critical', 'High', 'Medium', 'Low'], i.severity::text) NULLS LAST,
                     i."occurrenceCount" DESC, i."lastSeenAt" DESC, i."_id"
            LIMIT $6 OFFSET $7"#,
        without_fix()
    )))
    .bind(project_id)
    .bind(insight_types_of(lane))
    .bind(still_found.since(lane, None, now))
    .bind(waited)
    .bind(since)
    .bind(TELEMETRY_AI_PROBLEMS_PER_PAGE)
    .bind(offset)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(WaitingProblem {
                finding: LaneFinding {
                    id: row.try_get("_id")?,
                    insight_type: row.try_get("insightType")?,
                    status: row.try_get("status")?,
                    service_name: row.try_get("serviceName")?,
                    telemetry_service_id: row.try_get("telemetryServiceId")?,
                    telemetry_exception_id: row.try_get("telemetryExceptionId")?,
                    evidence: row
                        .try_get::<Option<Value>, _>("evidence")?
                        .unwrap_or(Value::Null),
                    fix_ai_run_id: None,
                    classification: row.try_get("classification")?,
                },
                first_seen: row.try_get("firstSeenAt")?,
                has_triage_completed: row.try_get("hasTriageCompleted")?,
                service: RuleService {
                    id: row.try_get("serviceId")?,
                    name: row
                        .try_get::<Option<String>, _>("ruleServiceName")?
                        .unwrap_or_default(),
                    label_ids: row
                        .try_get::<Vec<Uuid>, _>("labelIds")?
                        .into_iter()
                        .collect::<HashSet<Uuid>>(),
                },
            })
        })
        .collect()
}

/// The lane's own fix, started for one problem (`TELEMETRY_AI_FIX_STARTERS`).
async fn start_lane_fix(
    code: &CodeTaskApiState,
    lane: TelemetryAiLane,
    finding: &LaneFinding,
    project_id: Uuid,
    work: &TelemetryWork,
) -> Result<AutomaticFix, DbError> {
    match lane {
        TelemetryAiLane::Trace => {
            request_insight_fix::start_on_its_own(code, &TraceRequests, finding, project_id, work)
                .await
        }
        TelemetryAiLane::Log => {
            request_insight_fix::start_on_its_own(code, &LogRequests, finding, project_id, work)
                .await
        }
        TelemetryAiLane::Metric => {
            request_insight_fix::start_on_its_own(code, &MetricRequests, finding, project_id, work)
                .await
        }
        TelemetryAiLane::Profile => {
            profile_fix::start_on_its_own(code, finding, project_id, work).await
        }
        TelemetryAiLane::Exception => {
            exception_insight_fix::start_on_its_own(code, finding, project_id, work).await
        }
    }
}

/// Links the fix to its problem (`AIInsightService.updateOneBy` in `workOn`): only a problem
/// still open and without a fix takes it, so two looks at once attach one, and a problem a
/// person closed meanwhile stays closed.
async fn link_fix(
    pool: &PgPool,
    project_id: Uuid,
    insight_id: Uuid,
    task_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let linked = sqlx::query(
        r#"UPDATE "AIInsight" SET "status" = 'FixOpened', "fixAiRunId" = $3,
                  "version" = "version" + 1, "updatedAt" = now()
            WHERE "_id" = $1 AND "projectId" = $2 AND "fixAiRunId" IS NULL
              AND "status" IN ('Detected', 'ActionRequired', 'FixOpened') AND "deletedAt" IS NULL"#,
    )
    .bind(insight_id)
    .bind(project_id)
    .bind(task_id)
    .execute(pool)
    .await?;
    Ok(linked.rows_affected() > 0)
}

/// Opens the pull requests the project's products' problems wait for, as each product's fix
/// switch and AI rules say (`TelemetryAiRouting.sweepLane`, its fix half) - each product's on
/// its own look, when `is_lane_due` says it is due. All of them, the most severe first, until the
/// day's share is used up or `out_of_time` says so: a problem that gets no pull request now
/// stands in front of no other. Nothing while the project has AI off. Never fails for one
/// problem: its failure is logged and the others go on.
pub async fn start_waiting_fixes(
    code: &CodeTaskApiState,
    project_id: Uuid,
    still_found: &StillFound,
    is_lane_due: &(dyn Fn(TelemetryAiLane) -> bool + Sync),
    out_of_time: &(dyn Fn() -> bool + Send + Sync),
) -> Result<FixSweep, sqlx::Error> {
    let mut sweep = FixSweep::default();
    let Some(lanes) = lane_switches(code.pool(), project_id).await? else {
        return Ok(sweep);
    };
    let now = Utc::now();
    for switches in lanes
        .into_iter()
        .filter(|switches| switches.is_fix_on && is_lane_due(switches.lane))
    {
        let lane = switches.lane;
        let mut rules: Option<Vec<TelemetryRule>> = None;
        let mut work_by_service: HashMap<Option<Uuid>, Option<TelemetryWork>> = HashMap::new();
        // How many of the lane's problems that are left without a fix were looked at.
        let mut looked_at = 0;
        loop {
            if out_of_time() {
                let left =
                    count_waiting_problems(code.pool(), project_id, lane, still_found, now).await?;
                tracing::warn!(%project_id, lane = lane.as_str(), left = left - looked_at, "AI: the time of this scan is over; it did not come to the problems that are left, the next scan looks at them");
                return Ok(sweep);
            }
            let problems =
                waiting_problems(code.pool(), project_id, lane, still_found, now, looked_at)
                    .await?;
            let is_last = (problems.len() as i64) < TELEMETRY_AI_PROBLEMS_PER_PAGE;
            sweep.problems_read += problems.len() as u64;
            if rules.is_none() && !problems.is_empty() {
                // The rules could not be read: nothing is done that a rule may have kept out.
                match telemetry_rules(code.pool(), project_id, lane.definition().trigger).await {
                    Ok(read) => rules = Some(read),
                    Err(error) => {
                        tracing::error!(%project_id, lane = lane.as_str(), "AI: could not read the AI rules; OneUptime AI opens no pull request they may have kept out: {error}");
                        one_failed("projects", &error);
                        break;
                    }
                }
            }
            for problem in &problems {
                let work = work_by_service
                    .entry(problem.service.id)
                    .or_insert_with(|| {
                        telemetry_work(rules.as_deref().unwrap_or_default(), &problem.service, true)
                    });
                let step = match work.as_ref() {
                    Some(work) => fix_of_problem(code, project_id, lane, problem, work, now).await,
                    None => ProblemStep::Nothing,
                };
                match step {
                    ProblemStep::Linked => sweep.fixes_started += 1,
                    // It is closed, or has a fix by now: out of the list, as one linked here is.
                    ProblemStep::Gone => {}
                    ProblemStep::Waiting => sweep.waiting += 1,
                    ProblemStep::WaitingForVerdict => sweep.waiting_for_verdict += 1,
                    ProblemStep::Nothing => {}
                    ProblemStep::DayIsUsedUp => return Ok(sweep),
                }
                looked_at += i64::from(!matches!(step, ProblemStep::Linked | ProblemStep::Gone));
            }
            if is_last {
                break;
            }
        }
    }
    Ok(sweep)
}

/// What a look did with one problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProblemStep {
    /// Its pull request was started, or found on its way, and linked to it.
    Linked,
    /// The same, but the problem was closed or got its fix meanwhile.
    Gone,
    /// Its rule's wait is not over yet.
    Waiting,
    /// Its pull request waits for the investigation's verdict.
    WaitingForVerdict,
    /// It gets none now.
    Nothing,
    /// The day's pull requests are used up: none of the others gets one today either.
    DayIsUsedUp,
}

/// Opens the problem's pull request, when `work` and the verdict say so.
async fn fix_of_problem(
    code: &CodeTaskApiState,
    project_id: Uuid,
    lane: TelemetryAiLane,
    problem: &WaitingProblem,
    work: &TelemetryWork,
    now: DateTime<Utc>,
) -> ProblemStep {
    let verdict = FixVerdict::of(
        &problem.finding.insight_type,
        problem.has_triage_completed,
        problem.finding.classification.as_deref(),
    );
    match fix_step(work, problem.first_seen, verdict, now) {
        FixStep::Waiting => return ProblemStep::Waiting,
        FixStep::WaitingForVerdict => return ProblemStep::WaitingForVerdict,
        FixStep::Nothing => return ProblemStep::Nothing,
        FixStep::Start => {}
    }
    let insight_id = problem.finding.id;
    match start_lane_fix(code, lane, &problem.finding, project_id, work).await {
        Ok(AutomaticFix::Started(task_id)) => {
            match link_fix(code.pool(), project_id, insight_id, task_id).await {
                Ok(true) => ProblemStep::Linked,
                Ok(false) => ProblemStep::Gone,
                Err(error) => {
                    tracing::error!(%project_id, %insight_id, %task_id, "AI: could not link a pull request to its problem; the next look links it: {error}");
                    ProblemStep::Nothing
                }
            }
        }
        Ok(AutomaticFix::Skipped(skip)) => {
            tracing::debug!(%project_id, %insight_id, lane = lane.as_str(), "AI: no pull request yet: {}", skip.describe());
            if skip == FixSkip::DailyLimit {
                ProblemStep::DayIsUsedUp
            } else {
                ProblemStep::Nothing
            }
        }
        Err(error) => {
            tracing::error!(%project_id, %insight_id, lane = lane.as_str(), "AI: could not start a pull request; continuing with the others: {error}");
            one_failed("problems", &error);
            ProblemStep::Nothing
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::external_mcp::toolkit::McpServerAllowance;
    use ou_code_host::allowance::{EVERY_CODE_REPOSITORY, NO_CODE_REPOSITORY};

    fn work(fix: RuleFix, wait_minutes: i32) -> TelemetryWork {
        TelemetryWork {
            investigate: true,
            fix,
            wait_minutes,
            llm_provider_id: None,
            investigation_repositories: EVERY_CODE_REPOSITORY,
            mcp_servers: McpServerAllowance::Every,
            investigation_notes: Vec::new(),
            repositories: if fix == RuleFix::DoNotFix {
                NO_CODE_REPOSITORY
            } else {
                EVERY_CODE_REPOSITORY
            },
            fixing_rule_ids: Vec::new(),
        }
    }

    #[test]
    fn a_pull_request_opens_on_its_own_only_without_asking_after_the_wait_and_the_verdict() {
        let now = DateTime::from_timestamp(1_796_000_000, 0).unwrap_or_default();
        let found = |minutes: i64| now - Duration::minutes(minutes);
        let without_asking = work(RuleFix::WithoutAsking, 30);
        assert_eq!(
            fix_step(&without_asking, found(31), FixVerdict::NotNeeded, now),
            FixStep::Start
        );
        assert_eq!(
            fix_step(&without_asking, found(29), FixVerdict::NotNeeded, now),
            FixStep::Waiting
        );
        assert_eq!(
            fix_step(&without_asking, found(31), FixVerdict::Pending, now),
            FixStep::WaitingForVerdict
        );
        for opens in [FixVerdict::CodeFault, FixVerdict::ExpectedError] {
            assert_eq!(
                fix_step(&without_asking, found(31), opens, now),
                FixStep::Start
            );
        }
        assert_eq!(
            fix_step(&without_asking, found(31), FixVerdict::NotCodeFault, now),
            FixStep::Nothing
        );
        // A rule that asks first leaves the fix to a person; one that does not fix, to nobody.
        for fix in [RuleFix::AskFirst, RuleFix::DoNotFix] {
            assert_eq!(
                fix_step(&work(fix, 0), found(600), FixVerdict::NotNeeded, now),
                FixStep::Nothing
            );
        }
    }

    #[test]
    fn a_repository_takes_another_ai_pull_request_while_under_its_cap() {
        assert!(open_pull_request_cap_allows(None, 1_000));
        assert!(!open_pull_request_cap_allows(Some(0), 0));
        assert!(!open_pull_request_cap_allows(Some(-1), 0));
        assert!(open_pull_request_cap_allows(Some(3), 2));
        assert!(!open_pull_request_cap_allows(Some(3), 3));
    }

    #[test]
    fn every_skip_says_why_in_words() {
        assert_eq!(
            FixSkip::DailyLimit.describe(),
            "OneUptime AI opened its 5 pull requests of the day"
        );
        assert_eq!(
            FixSkip::Blocked("Connect a Runner.".to_string()).describe(),
            "Connect a Runner."
        );
    }
}
