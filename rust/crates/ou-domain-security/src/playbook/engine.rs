//! A playbook run on a case, step by step (`SecurityPlaybookEngine.ts`): `SecurityPlaybooks:RunPlaybook`
//! claims a queued run and takes its steps from where it stopped, `SecurityPlaybooks:RecoverRuns`
//! queues again what its queue lost and ends what a worker left half done.
//!
//! A run is its own record of where it is: each step's result is stored before the next one
//! starts, and before a step that changes something runs, so a run taken up again never repeats
//! a step. A step that needs approval leaves the run waiting, with what it would act on chosen
//! and shown; a run somebody stops is stopped between steps.

use super::action::PlaybookAction;
use super::actions::{self, StepContext};
use super::condition::why_skipped;
use super::hold::{self, PageDecision, RunOfPage};
use super::lines::{self, StepName};
use super::one_step::{is_one_step_run, TRIGGER_AUTOMATIC_RESPONSE, TRIGGER_ONEUPTIME_AI};
use super::result::{
    clamp_text, read_results, results_to_json, RunStatus, StepResult, StepStatus, Target,
};
use super::step::{parse_steps, Step};
use super::targets;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::InteractionProps;
use ou_domain_platform::security_data_hooks::common::{enqueue, table, worker_job};
use ou_domain_platform::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem, EVENT_RESPONSE_ACTION,
};
use ou_domain_platform::security_data_hooks::security_case_step_checks::request_check;
use ou_markdown::{FeedMarkdown, MarkdownText};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::time::Duration;
use uuid::Uuid;

/// The job that runs a run (`SECURITY_PLAYBOOK_RUN_JOB`).
pub const RUN_PLAYBOOK_JOB: &str = "SecurityPlaybooks:RunPlaybook";
/// A run queued this long with no worker taking it is queued again.
const STALE_QUEUED: i32 = 2 * 60;
/// A run a worker took this long ago without getting further has lost its worker.
const STALE_RUNNING: i32 = 30 * 60;
const RECOVER_LIMIT: i64 = 500;

/// `SecurityCaseFeedEventType`'s kinds a run writes.
pub const EVENT_PLAYBOOK_RUN: &str = "PlaybookRun";
/// A step of a run.
pub const EVENT_PLAYBOOK_STEP: &str = "PlaybookStep";
/// A step waits for approval.
pub const EVENT_APPROVAL_REQUESTED: &str = "ApprovalRequested";

const INDIGO_500: &str = "#6366f1";
const GREEN_500: &str = "#22c55e";
const RED_500: &str = "#ef4444";
const YELLOW_500: &str = "#ffbf53";

/// Now, as Node writes a date in a run's results.
pub fn now_text() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Queues `run_id` (`enqueueRun`). Never failing: a run its queue lost is queued again by
/// [`recover_runs`].
pub async fn enqueue_run(pool: &PgPool, run_id: Uuid) {
    let mut job = worker_job(
        RUN_PLAYBOOK_JOB,
        json!({ "runId": run_id }),
        Duration::ZERO,
        None,
    );
    // A run stores where it is, so an attempt that died is not tried again: the run is
    // recovered as a whole.
    job.max_attempts = 1;
    let what = format!("SecurityPlaybookEngine: could not queue run {run_id}:");
    enqueue(Some(pool), &job, &what).await;
}

/// Moves a run from one status to another; whether it was in the first
/// (`compareAndSetColumnsByIdWithoutHooks`).
///
/// # Errors
///
/// When the database cannot be written.
pub async fn move_run(
    pool: &PgPool,
    run_id: Uuid,
    from: RunStatus,
    to: RunStatus,
) -> Result<bool, String> {
    sqlx::query(
        r#"UPDATE "SecurityPlaybookRun" SET "status" = $3, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "status" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .bind(from.as_str())
    .bind(to.as_str())
    .execute(pool)
    .await
    .map(|moved| moved.rows_affected() > 0)
    .map_err(|error| format!("Run {run_id} could not be moved to {}: {error}", to.as_str()))
}

/// A run, as the engine reads it.
#[derive(Debug, Clone)]
pub struct Run {
    /// Its id.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// The case it runs on.
    pub case_id: Uuid,
    /// Its playbook's name.
    pub playbook_name: String,
    /// What started it.
    pub trigger: String,
    /// Who did.
    pub triggered_by: Option<Uuid>,
    /// The automatic response policy that did.
    pub policy_id: Option<Uuid>,
    /// When.
    pub created_at: Option<DateTime<Utc>>,
    /// Whether it is one step somebody, a policy or OneUptime AI started, and no playbook's.
    pub is_one_step: bool,
}

impl Run {
    /// Whether OneUptime AI started it (`isOneUptimeAiRun`).
    pub fn is_ai(&self) -> bool {
        self.trigger == TRIGGER_ONEUPTIME_AI
    }

    /// Whether what its step acts on is a person's own pick.
    fn is_persons_own_pick(&self) -> bool {
        self.is_one_step
            && !self.is_ai()
            && self.trigger != TRIGGER_AUTOMATIC_RESPONSE
            && self.policy_id.is_none()
            && self.triggered_by.is_some()
    }

    async fn record(&self, deps: &ExecutorDeps, entry: Entry<'_>) {
        create_security_case_feed_item(
            &deps.service,
            &SecurityCaseFeedItem {
                project_id: &self.project_id.to_string(),
                security_case_id: &self.case_id.to_string(),
                feed_info_in_markdown: entry.line.as_str(),
                event_type: entry.event_type,
                more_information_in_markdown: entry.details.map(MarkdownText::as_str),
                display_color: Some(entry.color),
                user_id: None,
                posted_at: None,
            },
        )
        .await;
    }
}

/// A line on the case's timeline.
struct Entry<'a> {
    line: MarkdownText,
    details: Option<&'a MarkdownText>,
    event_type: &'a str,
    color: &'a str,
}

/// Where a run got to: its steps' results, the next one, and whether threat intel matched.
struct Progress<'a> {
    deps: &'a ExecutorDeps,
    run_id: Uuid,
    results: Vec<StepResult>,
    threat_intel_matched: bool,
}

impl Progress<'_> {
    /// Stores it, the next step `next` (`saveProgress`).
    async fn save(&self, next: usize) -> Result<(), String> {
        let data = Map::from_iter([
            ("stepResults".to_string(), results_to_json(&self.results)),
            ("currentStepIndex".to_string(), json!(next)),
            (
                "threatIntelMatched".to_string(),
                json!(self.threat_intel_matched),
            ),
        ]);
        let runs = table("SecurityPlaybookRun").map_err(|error| error.to_string())?;
        self.deps
            .service
            .update_one_by_id(runs, self.run_id, data, None, &InteractionProps::root())
            .await
            .map(|_| ())
            .map_err(|error| format!("Where the run got to could not be stored: {error}"))
    }

    /// Ends the step at `index` as skipped, why said, and stores it.
    async fn skip(&mut self, index: usize, why: &str) -> Result<(), String> {
        let result = &mut self.results[index];
        result.status = StepStatus::Skipped;
        result.completed_at = Some(now_text());
        result.message = Some(clamp_text(why));
        self.save(index + 1).await
    }
}

/// How a run ended (`finishRun`).
struct Ending {
    status: RunStatus,
    error: Option<String>,
    line: Option<(MarkdownText, Option<MarkdownText>)>,
}

/// Runs the queued run `run_id` from where it stopped (`executeRun`); nothing when another
/// worker has it, or it is no longer queued.
///
/// # Errors
///
/// When its status cannot be read or written. A step that fails ends the run as failed, and says
/// why on it.
pub async fn execute_run(deps: &ExecutorDeps, run_id: Uuid) -> Result<(), String> {
    if !move_run(&deps.pool, run_id, RunStatus::Queued, RunStatus::Running).await? {
        return Ok(());
    }
    if let Err(error) = run_steps(deps, run_id).await {
        tracing::error!("SecurityPlaybookEngine: run {run_id} failed: {error}");
        finish(deps, run_id, None, Ending::failed(error, None)).await?;
    }
    Ok(())
}

impl Ending {
    fn failed(error: String, line: Option<(MarkdownText, Option<MarkdownText>)>) -> Self {
        Self {
            status: RunStatus::Failed,
            error: Some(error),
            line,
        }
    }

    fn succeeded(line: Option<MarkdownText>) -> Self {
        Self {
            status: RunStatus::Succeeded,
            error: None,
            line: line.map(|line| (line, None)),
        }
    }
}

/// Ends a running run, and says so on its case (`finishRun`); nothing when it no longer runs:
/// somebody cancelled it.
async fn finish(
    deps: &ExecutorDeps,
    run_id: Uuid,
    run: Option<&Run>,
    ending: Ending,
) -> Result<(), String> {
    let finished = sqlx::query(
        r#"UPDATE "SecurityPlaybookRun"
           SET "status" = $2, "completedAt" = NOW(), "errorMessage" = COALESCE($3, "errorMessage"), "updatedAt" = NOW()
           WHERE "_id" = $1 AND "status" = $4 AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .bind(ending.status.as_str())
    .bind(ending.error.as_deref().map(clamp_text))
    .bind(RunStatus::Running.as_str())
    .execute(&deps.pool)
    .await
    .map_err(|error| format!("Run {run_id} could not be ended: {error}"))?;
    if finished.rows_affected() == 0 {
        return Ok(());
    }
    if let (Some(run), Some((line, details))) = (run, ending.line) {
        let color = if ending.status == RunStatus::Succeeded {
            GREEN_500
        } else {
            RED_500
        };
        run.record(
            deps,
            Entry {
                line,
                details: details.as_ref(),
                event_type: EVENT_PLAYBOOK_RUN,
                color,
            },
        )
        .await;
    }
    Ok(())
}

async fn is_running(pool: &PgPool, run_id: Uuid) -> Result<bool, String> {
    let status: Option<String> = sqlx::query_scalar(
        r#"SELECT "status" FROM "SecurityPlaybookRun" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| format!("The run could not be read: {error}"))?;
    Ok(status.as_deref() == Some(RunStatus::Running.as_str()))
}

async fn run_steps(deps: &ExecutorDeps, run_id: Uuid) -> Result<(), String> {
    let row = sqlx::query(
        r#"UPDATE "SecurityPlaybookRun" SET "startedAt" = COALESCE("startedAt", NOW())
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           RETURNING "projectId", "securityCaseId", "securityPlaybookId", "playbookName", "trigger",
               "triggeredByUserId", "securityAutomaticResponsePolicyId", "createdAt", "steps",
               "stepResults", "currentStepIndex"::bigint AS "next", "threatIntelMatched""#,
    )
    .bind(run_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|error| format!("The run could not be read: {error}"))?;
    let gone = "The run, or the case it runs on, no longer exists.";
    let row = row.ok_or(gone)?;
    let id = |column: &str| row.try_get::<Option<Uuid>, _>(column).ok().flatten();
    let text = |column: &str| {
        row.try_get::<Option<String>, _>(column)
            .ok()
            .flatten()
            .filter(|text| !text.is_empty())
    };
    let json = |column: &str| row.try_get::<Option<Value>, _>(column).ok().flatten();
    let steps = parse_steps(json("steps").as_ref())?;
    let trigger = text("trigger").unwrap_or_default();
    let run = Run {
        id: run_id,
        project_id: id("projectId").ok_or(gone)?,
        case_id: id("securityCaseId").ok_or(gone)?,
        playbook_name: text("playbookName").unwrap_or_else(|| "Playbook".to_string()),
        triggered_by: id("triggeredByUserId"),
        policy_id: id("securityAutomaticResponsePolicyId"),
        created_at: row.try_get("createdAt").ok().flatten(),
        is_one_step: trigger == TRIGGER_ONEUPTIME_AI
            || is_one_step_run(id("securityPlaybookId"), &steps),
        trigger,
    };
    let next = row.try_get::<Option<i64>, _>("next").ok().flatten();
    let mut progress = Progress {
        deps,
        run_id,
        results: read_results(json("stepResults").as_ref(), &steps),
        threat_intel_matched: row.try_get("threatIntelMatched").ok().flatten() == Some(true),
    };
    for index in usize::try_from(next.unwrap_or(0)).unwrap_or(0)..steps.len() {
        if !is_running(&deps.pool, run_id).await? {
            return Ok(());
        }
        match take_step(&run, &steps, index, &mut progress).await? {
            Next::Step => {}
            Next::Stop => return Ok(()),
        }
    }
    let line = (!run.is_one_step).then(|| {
        let count = |status: StepStatus| {
            progress
                .results
                .iter()
                .filter(|result| result.status == status)
                .count()
        };
        lines::playbook_finished(
            &run.playbook_name,
            count(StepStatus::Succeeded),
            count(StepStatus::Skipped),
            count(StepStatus::Failed),
        )
    });
    finish(deps, run_id, Some(&run), Ending::succeeded(line)).await
}

/// What happens after a step.
enum Next {
    /// The next one.
    Step,
    /// Nothing now: the run is over, or waits.
    Stop,
}

async fn take_step(
    run: &Run,
    steps: &[Step],
    index: usize,
    progress: &mut Progress<'_>,
) -> Result<Next, String> {
    let deps = progress.deps;
    let step = &steps[index];
    let name = StepName {
        playbook: &run.playbook_name,
        number: index + 1,
        title: step.action.title(),
    };
    if let Some(why) = why_skipped(index, steps, &progress.results) {
        progress.skip(index, &why).await?;
        return Ok(Next::Step);
    }
    if step.only_if_threat_intel_matched && !progress.threat_intel_matched {
        let why = "Skipped: no entity of the case matched threat intel earlier in this run.";
        progress.skip(index, why).await?;
        return Ok(Next::Step);
    }
    if step.action == PlaybookAction::StopRun {
        stop_run(run, steps.len(), index, step, progress).await?;
        return Ok(Next::Stop);
    }
    if step.action == PlaybookAction::PageOnCall {
        let of_page = RunOfPage {
            trigger: &run.trigger,
            is_started_by_person: run.triggered_by.is_some(),
            created_at: run.created_at,
        };
        match hold::page_decision(deps, run.project_id, run.case_id, of_page).await {
            PageDecision::Page => {}
            PageDecision::Wait => {
                wait_for_ai(run, name, index, progress).await?;
                return Ok(Next::Stop);
            }
            PageDecision::Skip { is_taken_by_person } => {
                let ai = ai_name(deps).await;
                let why = if is_taken_by_person {
                    format!("Skipped: a person took the case while {ai} responded first, so nobody else was paged.")
                } else {
                    format!("Skipped: the case was resolved while {ai} responded first, so nobody had to be paged.")
                };
                progress.skip(index, &why).await?;
                let said = FeedMarkdown::builder().text(&why).build();
                run.record(deps, step_entry(name, &said, EVENT_PLAYBOOK_STEP))
                    .await;
                return Ok(Next::Step);
            }
        }
    }
    if let (Some(entity_type), None) = (step.action.acts_on(), &progress.results[index].targets) {
        let case = actions::read_case(deps, run.project_id, run.case_id)
            .await?
            .ok_or(CASE_GONE)?;
        let chosen = targets::select(deps, &case, entity_type).await?;
        let has_any = chosen.iter().any(Target::is_proposed);
        let nothing = targets::nothing_to_act_on(entity_type, &chosen);
        progress.results[index].targets = Some(chosen);
        if !has_any {
            progress.skip(index, nothing.as_str()).await?;
            run.record(deps, step_entry(name, &nothing, EVENT_RESPONSE_ACTION))
                .await;
            return Ok(Next::Step);
        }
    }
    let is_approved = progress.results[index].is_approved();
    let mut waits = step.needs_approval();
    if step.action == PlaybookAction::BlockAddress && !is_approved {
        if let Some(proposed) = progress.results[index].targets.take() {
            let marked = targets::mark_unvouched(deps, run, proposed).await;
            // An address only an unvouched proxy's word names waits for a person, unless a
            // person picked it.
            waits |= !run.is_persons_own_pick()
                && marked
                    .iter()
                    .any(|target| target.is_proposed() && target.unvouched_proxy.is_some());
            progress.results[index].targets = Some(marked);
        }
    }
    if waits && !is_approved {
        wait_for_approval(run, name, index, progress).await?;
        return Ok(Next::Stop);
    }
    run_step(run, step, name, index, progress).await
}

const CASE_GONE: &str = "The case this run was started on no longer exists.";

fn step_entry<'a>(name: StepName<'_>, summary: &MarkdownText, event_type: &'a str) -> Entry<'a> {
    Entry {
        line: lines::playbook_step(name, summary),
        details: None,
        event_type,
        color: INDIGO_500,
    }
}

/// The name OneUptime AI goes by here.
pub async fn ai_name(deps: &ExecutorDeps) -> String {
    let product = deps.branding.product_name().await;
    format!("{} AI", product.as_deref().unwrap_or("OneUptime"))
}

/// Leaves the run waiting for somebody to approve its step, and tells who may.
async fn wait_for_approval(
    run: &Run,
    name: StepName<'_>,
    index: usize,
    progress: &mut Progress<'_>,
) -> Result<(), String> {
    let deps = progress.deps;
    progress.results[index].status = StepStatus::WaitingForApproval;
    progress.save(index).await?;
    let is_waiting = move_run(
        &deps.pool,
        run.id,
        RunStatus::Running,
        RunStatus::WaitingForApproval,
    )
    .await?;
    if is_waiting {
        let proposed: Vec<String> = progress.results[index]
            .targets
            .iter()
            .flatten()
            .filter(|target| target.is_proposed())
            .map(|target| target.value.clone())
            .collect();
        run.record(
            deps,
            Entry {
                line: lines::approval_requested(name, &proposed),
                details: None,
                event_type: EVENT_APPROVAL_REQUESTED,
                color: YELLOW_500,
            },
        )
        .await;
        super::approvals::tell_approvers(deps, run, name).await;
    }
    Ok(())
}

/// Leaves the run waiting while OneUptime AI responds to its case first (`waitForOneUptimeAi`).
async fn wait_for_ai(
    run: &Run,
    name: StepName<'_>,
    index: usize,
    progress: &mut Progress<'_>,
) -> Result<(), String> {
    let deps = progress.deps;
    progress.results[index].status = StepStatus::WaitingForOneUptimeAi;
    progress.save(index).await?;
    let is_waiting = move_run(
        &deps.pool,
        run.id,
        RunStatus::Running,
        RunStatus::WaitingForOneUptimeAi,
    )
    .await?;
    if !is_waiting {
        return Ok(());
    }
    let ai = ai_name(deps).await;
    let summary = FeedMarkdown::builder()
        .lit("waits while ")
        .text(&ai)
        .lit(" responds first. It pages if people are alerted, and is skipped if nobody has to be.")
        .build();
    run.record(deps, step_entry(name, &summary, EVENT_PLAYBOOK_STEP))
        .await;
    // The hold may have ended while the run was being left waiting.
    hold::carry_on_waiting_runs(deps, run.project_id, run.case_id).await;
    Ok(())
}

/// Ends the run at a Stop step, the steps after it skipped (`stopRun`).
async fn stop_run(
    run: &Run,
    steps: usize,
    index: usize,
    step: &Step,
    progress: &mut Progress<'_>,
) -> Result<(), String> {
    let now = now_text();
    let reason = step.text("reason");
    let stopped = &mut progress.results[index];
    stopped.status = StepStatus::Succeeded;
    stopped.started_at = Some(now.clone());
    stopped.completed_at = Some(now.clone());
    stopped.message = (!reason.is_empty()).then(|| clamp_text(reason));
    for later in progress.results.iter_mut().skip(index + 1) {
        later.status = StepStatus::Skipped;
        later.completed_at = Some(now.clone());
        later.message = Some(format!("Skipped: the run stopped at step {}.", index + 1));
    }
    progress.save(steps).await?;
    let line = lines::playbook_stopped(&run.playbook_name, index + 1, reason);
    finish(
        progress.deps,
        run.id,
        Some(run),
        Ending::succeeded(Some(line)),
    )
    .await
}

/// Runs one step, and stores and says what it did.
async fn run_step(
    run: &Run,
    step: &Step,
    name: StepName<'_>,
    index: usize,
    progress: &mut Progress<'_>,
) -> Result<Next, String> {
    let deps = progress.deps;
    let case = actions::read_case(deps, run.project_id, run.case_id)
        .await?
        .ok_or(CASE_GONE)?;
    progress.results[index].status = StepStatus::Running;
    progress.results[index].started_at = Some(now_text());
    progress.save(index).await?;
    let context = StepContext {
        deps,
        run,
        step,
        number: index + 1,
        case: &case,
        targets: progress.results[index].targets.clone(),
    };
    let outcome = actions::execute(&context).await;
    progress.threat_intel_matched |= outcome.threat_intel_matched;
    let result = &mut progress.results[index];
    result.status = outcome.status;
    result.completed_at = Some(now_text());
    result.message = (!outcome.summary.is_empty()).then(|| clamp_text(outcome.summary.as_str()));
    result.error = outcome.error.as_deref().map(clamp_text);
    if let Some(acted_on) = outcome.targets {
        result.targets = Some(acted_on);
    }
    if outcome.found.is_some() {
        result.found = outcome.found;
    }
    progress.save(index + 1).await?;
    let has_failed = outcome.status == StepStatus::Failed;
    if outcome.status != StepStatus::Skipped {
        request_check(
            Some(&deps.pool),
            &run.project_id.to_string(),
            &run.case_id.to_string(),
        )
        .await;
    }
    let ai = if run.is_ai() {
        Some(ai_name(deps).await)
    } else {
        None
    };
    if !outcome.summary.is_empty() && !outcome.has_written_own_line {
        let line = match &ai {
            Some(ai) => lines::ai_step(ai, &outcome.summary),
            None if run.is_one_step => lines::one_step(&outcome.summary),
            None => lines::playbook_step(name, &outcome.summary),
        };
        run.record(
            deps,
            Entry {
                line,
                details: outcome.details.as_ref(),
                event_type: outcome.event_type,
                color: if has_failed { RED_500 } else { INDIGO_500 },
            },
        )
        .await;
    }
    if !has_failed || step.continue_on_failure {
        return Ok(Next::Step);
    }
    let line = match &ai {
        Some(ai) => lines::ai_step_failed(ai, name.title),
        None if run.is_one_step => lines::one_step_failed(name.title),
        None => lines::playbook_failed(name),
    };
    let error = outcome.error.filter(|error| !error.is_empty());
    let details = error.as_deref().map(FeedMarkdown::multiline_text);
    let why = format!(
        "Step {} ({}) failed: {}",
        name.number,
        name.title,
        error.as_deref().unwrap_or("no reason was given.")
    );
    finish(
        deps,
        run.id,
        Some(run),
        Ending::failed(why, Some((line, details))),
    )
    .await?;
    Ok(Next::Stop)
}

/// What a pass over the runs did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Recovered {
    /// Runs no worker had taken, queued again.
    pub queued: u64,
    /// Runs a worker left half done, ended.
    pub ended: u64,
}

/// Queues again the runs their queue lost, and ends the runs whose worker died: a step half done
/// is never repeated (`recoverRuns`).
///
/// # Errors
///
/// When the runs cannot be read or written.
pub async fn recover_runs(deps: &ExecutorDeps) -> Result<Recovered, String> {
    let mut recovered = Recovered::default();
    // Taken by this pass alone, and not again before the run is stale again.
    let lost: Vec<Uuid> = sqlx::query_scalar(
        r#"UPDATE "SecurityPlaybookRun" SET "updatedAt" = NOW()
           WHERE "status" = $1 AND "_id" IN (
               SELECT "_id" FROM "SecurityPlaybookRun"
               WHERE "status" = $1 AND "deletedAt" IS NULL AND "updatedAt" < NOW() - make_interval(secs => $2)
               ORDER BY "updatedAt" LIMIT $3
               FOR UPDATE SKIP LOCKED)
           RETURNING "_id""#,
    )
    .bind(RunStatus::Queued.as_str())
    .bind(f64::from(STALE_QUEUED))
    .bind(RECOVER_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| format!("The queued playbook runs could not be read: {error}"))?;
    for run_id in lost {
        enqueue_run(&deps.pool, run_id).await;
        recovered.queued += 1;
    }
    let left = sqlx::query(
        r#"SELECT "_id", "projectId", "securityCaseId", "playbookName" FROM "SecurityPlaybookRun"
           WHERE "status" = $1 AND "deletedAt" IS NULL AND "updatedAt" < NOW() - make_interval(secs => $2)
           ORDER BY "updatedAt" LIMIT $3"#,
    )
    .bind(RunStatus::Running.as_str())
    .bind(f64::from(STALE_RUNNING))
    .bind(RECOVER_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| format!("The running playbook runs could not be read: {error}"))?;
    for row in left {
        let id = |column: &str| row.try_get::<Option<Uuid>, _>(column).ok().flatten();
        let Some(run_id) = id("_id") else {
            continue;
        };
        let name: Option<String> = row.try_get("playbookName").ok().flatten();
        let name = name
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Playbook".to_string());
        let run = id("projectId")
            .zip(id("securityCaseId"))
            .map(|(project_id, case_id)| Run {
                id: run_id,
                project_id,
                case_id,
                playbook_name: name.clone(),
                trigger: String::new(),
                triggered_by: None,
                policy_id: None,
                created_at: None,
                is_one_step: false,
            });
        let why = "The run stopped without finishing: the worker running it was restarted or timed out. Run the playbook again from the case.";
        let ending = Ending::failed(
            why.to_string(),
            Some((lines::playbook_interrupted(&name), None)),
        );
        finish(deps, run_id, run.as_ref(), ending).await?;
        recovered.ended += 1;
    }
    Ok(recovered)
}
