//! A playbook run on a case, step by step (`SecurityPlaybookEngine.ts`): `SecurityPlaybooks:RunPlaybook`
//! claims a queued run and takes its steps from where it stopped, `SecurityPlaybooks:RecoverRuns`
//! queues again what its queue lost and ends what a worker left half done.
//!
//! A run is claimed by moving it from Queued to Running in one compare-and-set, so two workers
//! handed the same run never both run it. Between steps it reads its own status again, so a
//! person's Cancel stops it at the next step; every status it writes afterwards is a
//! compare-and-set from Running, so a cancellation is never written over. Each step's result is
//! stored before the next one starts, and a run taken up again starts at the step it stopped at.
//!
//! A step that waits on earlier steps' results runs only on them, and is skipped saying which
//! ([`why_skipped`]); a Stop step ends the run there, as done. A step that needs approval stops
//! the run in Waiting for Approval before it does anything: an approval
//! (`SecurityPlaybookRunDecision`) queues the run again, and it carries on from that step. A step
//! this server does not take yet ([`actions::is_taken`]) fails at once - before anybody is asked
//! to approve it - saying so, and stops the run unless the step carries on past a failure. So does
//! a step that ends on an error in OneUptime's own code ([`take_step`]).

use super::action::PlaybookAction;
use super::actions::{self, said, Outcome, StepContext};
use super::approvals::leave_waiting;
use super::condition::why_skipped;
use super::containment::containment_entity_type;
use super::escalate::{self, HoldDecision};
use super::lines::{self, StepName};
use super::one_step::{is_one_step_run, TRIGGER_ONEUPTIME_AI};
use super::result::{clamp_text, read_results, results_to_json, RunStatus, StepResult, StepStatus};
use super::run_hooks::EngineOneStepRunStarter;
use super::step::{parse_steps, Step};
use super::targets;
use chrono::{SecondsFormat, Utc};
use ou_db_pg::InteractionProps;
use ou_domain_platform::security_case_ai_hold::{carry_on_waiting_runs, AiHoldOutcome};
use ou_domain_platform::security_case_ai_runs::ai_step_changed;
use ou_domain_platform::security_data_hooks::common::{enqueue, table, worker_job};
use ou_domain_platform::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem,
};
use ou_domain_platform::security_data_hooks::security_case_step_checks::request_check;
use ou_domain_platform::security_playbook_ai_fix::CodeTaskApiState;
use ou_domain_platform::security_playbook_containment::{Clouds, ConnectorTransport};
use ou_domain_platform::security_signals::entities::ENTITY_IP_ADDRESS;
use ou_http_kit::ssrf::SsrfPolicy;
use ou_markdown::{FeedMarkdown, MarkdownText};
use ou_runtime::faults::{caught, ENDED_ON_OWN_FAULT};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// The job that runs a run (`SECURITY_PLAYBOOK_RUN_JOB`).
pub const RUN_PLAYBOOK_JOB: &str = "SecurityPlaybooks:RunPlaybook";
/// The pass that queues lost runs again and ends the ones a worker left.
pub const RECOVER_RUNS_JOB: &str = "SecurityPlaybooks:RecoverRuns";
/// A run queued this long with no worker taking it lost its queue job, and is queued again
/// (`SECURITY_PLAYBOOK_STALE_QUEUED_MS`).
pub const STALE_QUEUED_SECONDS: i32 = 2 * 60;
/// A run that said nothing this long while Running lost its worker, and is failed
/// (`SECURITY_PLAYBOOK_STALE_RUNNING_MS`).
pub const STALE_RUNNING_SECONDS: i32 = 30 * 60;
/// The most runs of each kind one pass reads.
const RECOVER_LIMIT: i64 = 500;
/// How long a run that goes on from where it stands waits in the queue: long enough for the
/// database to be back.
const GO_ON_DELAY: Duration = Duration::from_secs(15);

/// `SecurityCaseFeedEventType`'s kinds a run writes.
pub const EVENT_PLAYBOOK_RUN: &str = "PlaybookRun";
/// A step of a run.
pub const EVENT_PLAYBOOK_STEP: &str = "PlaybookStep";
/// A step waits for approval.
pub const EVENT_APPROVAL_REQUESTED: &str = "ApprovalRequested";
/// A step told people (`Notification`).
pub const EVENT_NOTIFICATION: &str = "Notification";
/// A step looked the case up in threat intel (`ThreatIntel`).
pub const EVENT_THREAT_INTEL: &str = "ThreatIntel";
/// A step looked up what the security events said of the case (`EntityActivity`).
pub const EVENT_ENTITY_ACTIVITY: &str = "EntityActivity";
/// A containment / block step acted on the case (`ResponseAction`).
pub const EVENT_RESPONSE_ACTION: &str = "ResponseAction";

const INDIGO_500: &str = "#6366f1";
const GREEN_500: &str = "#22c55e";
const RED_500: &str = "#ef4444";
const YELLOW_500: &str = "#ffbf53";

/// What a run that its worker left is failed with.
pub const INTERRUPTED_MESSAGE: &str = "The run stopped without finishing: the worker running it was restarted or timed out. Run the playbook again from the case.";
const CASE_GONE: &str = "The case this run was started on no longer exists.";

/// Now, as Node writes a date in a run's results.
pub fn now_text() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Queues `run_id` (`enqueueRun`): once, never retried, since a run stores where it is and a run
/// whose worker died is recovered as a whole. Never failing: a run its queue lost is queued again
/// by [`recover_runs`].
pub async fn enqueue_run(pool: &PgPool, run_id: Uuid) {
    enqueue_run_in(pool, run_id, Duration::ZERO).await;
}

async fn enqueue_run_in(pool: &PgPool, run_id: Uuid, delay: Duration) {
    let mut job = worker_job(RUN_PLAYBOOK_JOB, json!({ "runId": run_id }), delay, None);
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
    .map_err(|error| {
        format!(
            "Run {run_id} could not be moved to {}: {error}",
            to.as_str()
        )
    })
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
    /// The person who started it, when manual.
    pub triggered_by_user_id: Option<Uuid>,
    /// The automatic response policy that started it, if any.
    pub automatic_response_policy_id: Option<Uuid>,
    /// Whether it is one step somebody, a policy or OneUptime AI started, and no playbook's.
    pub is_one_step: bool,
}

impl Run {
    /// Whether OneUptime AI started it (`isOneUptimeAiRun`).
    pub fn is_ai(&self) -> bool {
        self.trigger == TRIGGER_ONEUPTIME_AI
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

/// Where a run got to: its steps' results, and whether threat intel matched.
struct Progress<'a> {
    deps: &'a ExecutorDeps,
    run_id: Uuid,
    results: Vec<StepResult>,
    threat_intel_matched: bool,
    containment_transport: Option<Arc<dyn ConnectorTransport>>,
    clouds: Option<Arc<Clouds>>,
    ssrf_policy: Option<SsrfPolicy>,
    code_tasks: Option<Arc<CodeTaskApiState>>,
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

/// Runs the queued run `run_id` from where it stopped (`executeRun`); nothing when another
/// worker has it, or it is no longer queued.
///
/// # Errors
///
/// When its status cannot be read or written. A step that fails ends the run as failed, and says
/// why on it.
#[cfg(any(test, feature = "testkit"))]
pub async fn execute_run(deps: &ExecutorDeps, run_id: Uuid) -> Result<(), String> {
    execute_run_with(deps, run_id, None, None).await
}

/// Runs the queued run `run_id` with optional test overrides for external
/// containment product HTTP transport and cloud SDK clients.
///
/// # Errors
///
/// When its status cannot be read or written.
#[cfg(any(test, feature = "testkit"))]
pub async fn execute_run_with(
    deps: &ExecutorDeps,
    run_id: Uuid,
    containment_transport: Option<Arc<dyn ConnectorTransport>>,
    clouds: Option<Arc<Clouds>>,
) -> Result<(), String> {
    execute_run_with_policy(deps, run_id, containment_transport, clouds, None).await
}

/// Runs the queued run `run_id` with optional test overrides for HTTP transport,
/// cloud SDK clients, and outbound SSRF policy (for loopback mock servers in tests).
///
/// # Errors
///
/// When its status cannot be read or written.
#[cfg(any(test, feature = "testkit"))]
pub async fn execute_run_with_policy(
    deps: &ExecutorDeps,
    run_id: Uuid,
    containment_transport: Option<Arc<dyn ConnectorTransport>>,
    clouds: Option<Arc<Clouds>>,
    ssrf_policy: Option<SsrfPolicy>,
) -> Result<(), String> {
    execute_run_with_code_tasks(
        deps,
        run_id,
        containment_transport,
        clouds,
        ssrf_policy,
        None,
    )
    .await
}

/// Runs the queued run `run_id` as [`execute_run_with_policy`] does; its steps that ask OneUptime
/// AI to fix code start their tasks through `code_tasks`.
///
/// # Errors
///
/// When its status cannot be read or written.
pub async fn execute_run_with_code_tasks(
    deps: &ExecutorDeps,
    run_id: Uuid,
    containment_transport: Option<Arc<dyn ConnectorTransport>>,
    clouds: Option<Arc<Clouds>>,
    ssrf_policy: Option<SsrfPolicy>,
    code_tasks: Option<Arc<CodeTaskApiState>>,
) -> Result<(), String> {
    if !move_run(&deps.pool, run_id, RunStatus::Queued, RunStatus::Running).await? {
        return Ok(());
    }
    let ran = caught(run_steps(
        deps,
        run_id,
        containment_transport,
        clouds,
        ssrf_policy,
        code_tasks,
    ))
    .await;
    let error = match ran {
        Ok(Ok(())) => return Ok(()),
        Ok(Err(error)) => {
            tracing::error!("SecurityPlaybookEngine: run {run_id} failed: {error}");
            if error.is_empty() {
                "The run stopped on an unexpected error.".to_string()
            } else {
                error
            }
        }
        Err(panicked) => {
            let what = panicked.with_place();
            tracing::error!("SecurityPlaybookEngine: run {run_id} failed: {what}");
            ENDED_ON_OWN_FAULT.to_string()
        }
    };
    finish(deps, run_id, None, Ending::failed(error, None)).await?;
    Ok(())
}

/// Ends a running run, and says so on its case (`finishRun`); whether it did: nothing when it no
/// longer runs - somebody cancelled it.
async fn finish(
    deps: &ExecutorDeps,
    run_id: Uuid,
    run: Option<&Run>,
    ending: Ending,
) -> Result<bool, String> {
    let finished: Option<(Uuid, Uuid, Option<String>)> = sqlx::query_as(
        r#"UPDATE "SecurityPlaybookRun"
           SET "status" = $2, "completedAt" = NOW(), "errorMessage" = COALESCE($3, "errorMessage"),
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "status" = $4 AND "deletedAt" IS NULL
           RETURNING "projectId", "securityCaseId", "trigger""#,
    )
    .bind(run_id)
    .bind(ending.status.as_str())
    .bind(
        ending
            .error
            .as_deref()
            .filter(|error| !error.is_empty())
            .map(clamp_text),
    )
    .bind(RunStatus::Running.as_str())
    .fetch_optional(&deps.pool)
    .await
    .map_err(|error| format!("Run {run_id} could not be ended: {error}"))?;
    let Some((project_id, case_id, trigger)) = finished else {
        return Ok(false);
    };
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
    // However a step of OneUptime AI's ended, it goes on with the case from there.
    if trigger.as_deref() == Some(TRIGGER_ONEUPTIME_AI) {
        let starter = EngineOneStepRunStarter::new(Arc::clone(&deps.service));
        Box::pin(ai_step_changed(deps, &starter, project_id, case_id)).await;
    }
    Ok(true)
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

async fn run_steps(
    deps: &ExecutorDeps,
    run_id: Uuid,
    containment_transport: Option<Arc<dyn ConnectorTransport>>,
    clouds: Option<Arc<Clouds>>,
    ssrf_policy: Option<SsrfPolicy>,
    code_tasks: Option<Arc<CodeTaskApiState>>,
) -> Result<(), String> {
    let row = sqlx::query(
        r#"UPDATE "SecurityPlaybookRun" SET "startedAt" = COALESCE("startedAt", NOW())
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           RETURNING "projectId", "securityCaseId", "securityPlaybookId", "playbookName", "trigger",
               "triggeredByUserId", "securityAutomaticResponsePolicyId",
               "steps", "stepResults", "currentStepIndex"::bigint AS "next",
               "threatIntelMatched""#,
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
        triggered_by_user_id: id("triggeredByUserId"),
        automatic_response_policy_id: id("securityAutomaticResponsePolicyId"),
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
        containment_transport,
        clouds,
        ssrf_policy,
        code_tasks,
    };
    for index in usize::try_from(next.unwrap_or(0).max(0)).unwrap_or(0)..steps.len() {
        // A person's Cancel takes effect between steps.
        if !is_running(&deps.pool, run_id).await? {
            return Ok(());
        }
        match take_step(&run, &steps, index, &mut progress).await? {
            Next::Step => {}
            Next::Stop => return Ok(()),
        }
    }
    // A one-step run's step said what it did: nothing finished around it.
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
    finish(deps, run_id, Some(&run), Ending::succeeded(line)).await?;
    Ok(())
}

/// What happens after a step.
enum Next {
    /// The next one.
    Step,
    /// Nothing now: the run is over, or waits.
    Stop,
}

/// The step at `index`, as the timeline names it.
fn name_of<'a>(run: &'a Run, step: &Step, index: usize) -> StepName<'a> {
    StepName {
        playbook: &run.playbook_name,
        number: index + 1,
        title: step.action.title(),
    }
}

/// Takes the step at `index`. One that ends on an error in OneUptime's own code failed, as one
/// that could not be taken: the run says so at once, and goes on after it where the step says to.
async fn take_step(
    run: &Run,
    steps: &[Step],
    index: usize,
    progress: &mut Progress<'_>,
) -> Result<Next, String> {
    let panicked = match caught(come_to_step(run, steps, index, progress)).await {
        Ok(next) => return next,
        Err(panicked) => panicked,
    };
    let step = &steps[index];
    let name = name_of(run, step, index);
    tracing::error!(
        "SecurityPlaybookEngine: step {} of run {} failed: {}",
        name.number,
        run.id,
        panicked.with_place()
    );
    // It left the run waiting, or somebody cancelled it.
    if !is_running(&progress.deps.pool, run.id).await? {
        return Ok(Next::Stop);
    }
    // Nothing after a Stop step runs, whatever became of it.
    if step.action == PlaybookAction::StopRun {
        return Err(ENDED_ON_OWN_FAULT.to_string());
    }
    // It was over, and the error came as that was told.
    let ended_as = progress.results[index].status;
    if matches!(ended_as, StepStatus::Succeeded | StepStatus::Skipped) {
        return Ok(Next::Step);
    }
    let outcome = Outcome::failed(ENDED_ON_OWN_FAULT);
    end_step(run, step, name, index, progress, outcome).await
}

/// Comes to the step at `index`: passes over it, waits for whom it waits for, or runs it.
async fn come_to_step(
    run: &Run,
    steps: &[Step],
    index: usize,
    progress: &mut Progress<'_>,
) -> Result<Next, String> {
    let step = &steps[index];
    let name = name_of(run, step, index);
    // A step that waits on an earlier step's result runs only on that result.
    if let Some(why) = why_skipped(index, steps, &progress.results) {
        progress.skip(index, &why).await?;
        return Ok(Next::Step);
    }
    if step.only_if_threat_intel_matched && !progress.threat_intel_matched {
        let why = "Skipped: no entity of the case matched threat intel earlier in this run.";
        progress.skip(index, why).await?;
        return Ok(Next::Step);
    }
    // The run's own step: it ends the run here, as done.
    if step.action == PlaybookAction::StopRun {
        stop_run(run, steps.len(), index, step, progress).await?;
        return Ok(Next::Stop);
    }
    // A Page On-Call step while OneUptime AI responds first to the case (#10353):
    // a run that started on its own waits in Waiting for OneUptime AI until the hold ends,
    // then pages, or skips if nobody had to be alerted or a person took the case.
    if step.action == PlaybookAction::PageOnCall {
        match escalate::read_hold_decision(progress.deps, run).await? {
            HoldDecision::Page => {}
            HoldDecision::Wait => {
                wait_for_oneuptime_ai(run, name, index, progress).await?;
                return Ok(Next::Stop);
            }
            HoldDecision::Skip(outcome) => {
                let ai = ai_name(progress.deps).await;
                let message = escalate::page_skipped_message(&outcome, &ai);
                progress.skip(index, &message).await?;
                run.record(
                    progress.deps,
                    Entry {
                        line: lines::playbook_step(name, &said(&["", ""], &[&message])),
                        details: None,
                        event_type: EVENT_PLAYBOOK_STEP,
                        color: INDIGO_500,
                    },
                )
                .await;
                return Ok(Next::Step);
            }
        }
    }
    // For steps that act on security entities (Block/Lift Address and external containment/undo),
    // choose the targets ahead of approval so an approver sees them — and skip if nothing is
    // proposed.
    let entity_type = match step.action {
        PlaybookAction::BlockAddress | PlaybookAction::LiftAddressBlock => Some(ENTITY_IP_ADDRESS),
        other => containment_entity_type(other),
    };
    if let Some(entity_type) = entity_type {
        if progress.results[index].targets.is_none() {
            let deps = progress.deps;
            let case_now = actions::read_case(deps, run.project_id, run.case_id)
                .await?
                .ok_or(CASE_GONE)?;
            let selected =
                targets::select_targets(deps, run.project_id, &case_now, entity_type).await?;
            let has_target = selected.iter().any(|target| target.is_proposed());
            progress.results[index].targets = Some(selected);
            if !has_target {
                let summary = targets::describe_nothing_to_act_on(
                    entity_type,
                    progress.results[index].targets.as_deref().unwrap_or(&[]),
                );
                progress.skip(index, summary.as_str()).await?;
                run.record(
                    deps,
                    Entry {
                        line: lines::playbook_step(name, &summary),
                        details: None,
                        event_type: EVENT_RESPONSE_ACTION,
                        color: INDIGO_500,
                    },
                )
                .await;
                return Ok(Next::Step);
            }
        }
    }
    // A block of an address reached through an unvouched proxy never runs without approval,
    // unless the person who picked the address started the one-step run themselves (#11389).
    let mut waits_for_person = false;
    if step.action == PlaybookAction::BlockAddress
        && progress.results[index].targets.is_some()
        && !progress.results[index].is_approved()
    {
        let current = progress.results[index].targets.take().unwrap_or_default();
        let marked =
            targets::mark_unvouched_addresses(progress.deps, run.project_id, run.case_id, current)
                .await;
        let is_persons_own_pick = run.is_one_step
            && !run.is_ai()
            && run.automatic_response_policy_id.is_none()
            && run.triggered_by_user_id.is_some();
        waits_for_person = !is_persons_own_pick
            && marked
                .iter()
                .any(|target| target.is_proposed() && target.unvouched_proxy.is_some());
        progress.results[index].targets = Some(marked);
    }
    // Nobody is asked to approve what this server would not do: such a step fails when it runs.
    if actions::is_taken(step.action)
        && (step.needs_approval() || waits_for_person)
        && !progress.results[index].is_approved()
    {
        wait_for_approval(run, name, index, progress).await?;
        return Ok(Next::Stop);
    }
    run_step(run, step, name, index, progress).await
}

/// The name OneUptime AI goes by here.
pub async fn ai_name(deps: &ExecutorDeps) -> String {
    let product = deps.branding.product_name().await;
    format!("{} AI", product.as_deref().unwrap_or("OneUptime"))
}

/// Leaves the run waiting for somebody to approve its step, and has whoever may told: the people
/// asked themselves, and the channels the project's Security Case rules name for approvals. When
/// that cannot be written, the run is queued again and comes back to the step, of which nothing
/// was done.
async fn wait_for_approval(
    run: &Run,
    name: StepName<'_>,
    index: usize,
    progress: &mut Progress<'_>,
) -> Result<(), String> {
    let deps = progress.deps;
    progress.results[index].status = StepStatus::WaitingForApproval;
    progress.save(index).await?;
    let is_waiting = match leave_waiting(&deps.pool, run).await {
        Ok(is_waiting) => is_waiting,
        Err(error) => {
            tracing::error!(
                run_id = %run.id, %error,
                "SecurityPlaybookEngine: a run could not be left waiting for approval, and is queued again"
            );
            if move_run(&deps.pool, run.id, RunStatus::Running, RunStatus::Queued).await? {
                enqueue_run_in(&deps.pool, run.id, GO_ON_DELAY).await;
            }
            return Ok(());
        }
    };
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
    }
    Ok(())
}

/// Leaves the run waiting in `Waiting for OneUptime AI` while OneUptime AI responds first to its
/// case (`SecurityPlaybookEngine.waitForOneUptimeAi`). If the hold ended between checking it and
/// pausing the run, carries waiting runs on immediately so no run is ever stranded.
async fn wait_for_oneuptime_ai(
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
    let summary = said(
        &[
            "waits while ",
            " responds first. It pages if people are alerted, and is skipped if nobody has to be.",
        ],
        &[&ai],
    );
    run.record(
        deps,
        Entry {
            line: lines::playbook_step(name, &summary),
            details: None,
            event_type: EVENT_PLAYBOOK_STEP,
            color: INDIGO_500,
        },
    )
    .await;
    let outcome: Option<String> = sqlx::query_scalar(
        r#"SELECT "aiHoldOutcome" FROM "SecurityCase"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(run.case_id)
    .bind(run.project_id)
    .fetch_optional(&deps.pool)
    .await
    .ok()
    .flatten()
    .flatten();
    if outcome.as_deref() != Some(AiHoldOutcome::Holding.as_str()) {
        carry_on_waiting_runs(&deps.pool, run.project_id, run.case_id).await;
    }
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
    let reason = step.text("reason").trim();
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
    .await?;
    Ok(())
}

/// Runs one step.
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
    let started_at = now_text();
    progress.results[index].status = StepStatus::Running;
    progress.results[index].started_at = Some(started_at);
    progress.save(index).await?;
    let step_targets = progress.results[index].targets.clone();
    let context = StepContext {
        deps,
        run,
        step,
        number: name.number,
        case: &case,
        targets: step_targets.as_deref(),
        containment_transport: progress.containment_transport.clone(),
        clouds: progress.clouds.clone(),
        ssrf_policy: progress.ssrf_policy.as_ref(),
        code_tasks: progress.code_tasks.as_deref(),
    };
    let outcome = actions::execute(&context).await;
    end_step(run, step, name, index, progress, outcome).await
}

/// Stores and says what a step did, and whether the run goes on after it.
async fn end_step(
    run: &Run,
    step: &Step,
    name: StepName<'_>,
    index: usize,
    progress: &mut Progress<'_>,
    outcome: Outcome,
) -> Result<Next, String> {
    let deps = progress.deps;
    progress.threat_intel_matched |= outcome.threat_intel_matched;
    let result = &mut progress.results[index];
    result.status = outcome.status;
    result.completed_at = Some(now_text());
    result.message = (!outcome.summary.is_empty()).then(|| clamp_text(outcome.summary.as_str()));
    result.error = outcome.error.as_deref().map(clamp_text);
    if outcome.found.is_some() {
        result.found = outcome.found;
    }
    if outcome.targets.is_some() {
        result.targets = outcome.targets;
    }
    progress.save(index + 1).await?;
    // A step somebody approved: its approval message, in every channel and direct message it was
    // sent to, says how the step went.
    if progress.results[index].approval.is_some() {
        let messaging = std::sync::Arc::clone(&deps.workspace_messaging);
        let (project_id, run_id) = (run.project_id.to_string(), run.id.to_string());
        ou_runtime::requests::spawn(async move {
            messaging
                .refresh_playbook_approvals(&project_id, &run_id)
                .await;
        });
    }
    let has_failed = outcome.status == StepStatus::Failed;
    // A step that ran may have done one of the case's Response Plan steps: they are checked at
    // once. A step this server did not take did nothing to check.
    if outcome.status != StepStatus::Skipped && actions::is_taken(step.action) {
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

/// Queues again the runs their queue lost, the one waiting longest first, and those whose worker
/// died as they came to a step that waits for approval; fails the other runs whose worker died: a
/// step half done is never repeated (`recoverRuns`).
///
/// # Errors
///
/// When the runs cannot be read or written.
pub async fn recover_runs(deps: &ExecutorDeps) -> Result<Recovered, String> {
    let mut recovered = Recovered::default();
    // Rewriting a lost run moves its `updatedAt`, so the next pass does not queue it once more; a
    // run claimed meanwhile is left alone.
    let lost: Vec<Uuid> = sqlx::query_scalar(
        r#"UPDATE "SecurityPlaybookRun" SET "updatedAt" = NOW()
           WHERE "status" = $1 AND "deletedAt" IS NULL AND "_id" IN (
               SELECT "_id" FROM "SecurityPlaybookRun"
               WHERE "status" = $1 AND "deletedAt" IS NULL
                 AND "updatedAt" < NOW() - make_interval(secs => $2)
               ORDER BY "updatedAt" LIMIT $3
               FOR UPDATE SKIP LOCKED)
           RETURNING "_id""#,
    )
    .bind(RunStatus::Queued.as_str())
    .bind(f64::from(STALE_QUEUED_SECONDS))
    .bind(RECOVER_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| format!("The queued playbook runs could not be read: {error}"))?;
    for run_id in lost {
        enqueue_run(&deps.pool, run_id).await;
        recovered.queued += 1;
    }
    // Nothing was done of a step that waits for approval: the run goes on from there.
    let not_begun: Vec<Uuid> = sqlx::query_scalar(
        r#"UPDATE "SecurityPlaybookRun" SET "status" = $1, "updatedAt" = NOW()
           WHERE "status" = $2 AND "deletedAt" IS NULL
             AND "updatedAt" < NOW() - make_interval(secs => $3)
             AND "stepResults" -> "currentStepIndex"::int ->> 'status' = $4
           RETURNING "_id""#,
    )
    .bind(RunStatus::Queued.as_str())
    .bind(RunStatus::Running.as_str())
    .bind(f64::from(STALE_RUNNING_SECONDS))
    .bind(StepStatus::WaitingForApproval.as_str())
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| format!("The runs that came to an approval could not be read: {error}"))?;
    for run_id in not_begun {
        enqueue_run(&deps.pool, run_id).await;
        recovered.queued += 1;
    }
    let left = sqlx::query(
        r#"SELECT "_id", "projectId", "securityCaseId", "playbookName" FROM "SecurityPlaybookRun"
           WHERE "status" = $1 AND "deletedAt" IS NULL
             AND "updatedAt" < NOW() - make_interval(secs => $2)
           ORDER BY "updatedAt" LIMIT $3"#,
    )
    .bind(RunStatus::Running.as_str())
    .bind(f64::from(STALE_RUNNING_SECONDS))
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
                triggered_by_user_id: None,
                automatic_response_policy_id: None,
                is_one_step: false,
            });
        let ending = Ending::failed(
            INTERRUPTED_MESSAGE.to_string(),
            Some((lines::playbook_interrupted(&name), None)),
        );
        if finish(deps, run_id, run.as_ref(), ending).await? {
            recovered.ended += 1;
        }
    }
    Ok(recovered)
}
