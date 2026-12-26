//! A look OneUptime AI takes at a security case it works (Node's `SecurityCaseResponseLook`): how
//! what it did went is read first, then the case and its Response Plan, and what is to be done now
//! is worked out ([`planner`]) and carried out ([`toolkit`]). No model is asked: a look goes by the
//! triage's read and by OneUptime's own checks.
//!
//! A look sets when the next one is due, or ends the work: the case is closed, or people have it
//! with the reason and the steps that are left. One that fails is tried again as every run is, and
//! people get the case when it fails for good
//! ([`crate::security_case_ai_response::start_due_looks`]).

mod action_log;
pub(crate) mod after_close;
mod closing_report;
pub(crate) mod limits;
mod planner;
mod toolkit;
mod track_record;
mod words;

use self::action_log::{ActionRow, CaseLog};
use self::limits::{Decision, HandOffReason, Limits};
use self::planner::{plan_look, CaseBlock, CaseFacts, Facts, Intent, LogRow, LookPlan, Wait};
use self::toolkit::{StandingBlock, Toolkit};
use crate::security_block_destinations;
use crate::security_case_ai_hold::{review, ACTIVE_AI_RESPONSE_STATES};
use crate::security_case_ai_response::{
    get_not_started_reason, hand_to_people_leaving, is_security_events_off, stop_working,
    HandOffRequest, LeftToPeople, ResponseNotStartedCode, Stopped,
};
use crate::security_case_ai_runs::{ai_name, CaseRunServices};
use crate::security_case_ai_triage::AiVerdict;
use crate::security_case_context::matches::SecurityCaseMatchesJson;
use crate::security_case_notifications::hand_off_sentence;
use crate::security_case_step_checks::case_plan::{CaseRecord, PlanFacts};
use crate::security_case_step_checks::response_plan::{
    build_response_plan, find_playbook_doing, ResponsePlan, ResponsePlaybook, SecurityCaseStage,
    HOST_CONTAINMENT_ACTIONS, USER_CONTAINMENT_ACTIONS,
};
use crate::security_case_values::CaseValues;
use chrono::{DateTime, Duration, Utc};
use ou_ai::security_case_runs::{SecurityCaseAttempt, SecurityCaseRun};
use ou_cache::redis_semaphore::{HeldLock, LockRequest, Semaphore};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::PgService;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// What one lock on a case is for: a look at it, or what follows its close
/// (`SECURITY_CASE_RESPONSE_LOCK_NAMESPACE`).
const LOCK_NAMESPACE: &str = "SecurityCaseResponse";
/// How long the lock lasts unless it is refreshed.
const LOCK_FOR: std::time::Duration = std::time::Duration::from_secs(10 * 60);
/// How long a look waits for another to end.
const LOOK_WAITS_FOR: std::time::Duration = std::time::Duration::from_secs(5);
/// The most blocks of a case a look reads.
const MAX_BLOCKS: i64 = 50;
/// Minutes to the next look once something was started or done, or nothing is waited for
/// (`SECURITY_CASE_AI_GO_ON_MINUTES`).
const GO_ON_MINUTES: i64 = 2;

/// How a look ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Ended {
    /// People have the case now.
    HandedOver(HandOffReason),
    /// It is closed.
    Closed,
    /// People had it, or somebody deleted it.
    NotAtWork,
    /// It looks again, once what it waits for may have come.
    GoesOn(Vec<Wait>),
}

/// What a look came to (`LookOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Outcome {
    ended: Ended,
    /// How many steps it did, asked or left.
    steps: usize,
}

impl Wait {
    /// What it waits for, for the activity of its run.
    const fn words(self) -> &'static str {
        match self {
            Self::Approval => "a person's approval",
            Self::Engine => "a step it started",
            Self::Check => "OneUptime's check of a step",
            Self::QuietWindow => "the quiet window before the case closes",
            Self::Fix => "the fix it asked for",
        }
    }

    /// Minutes to the next look while it waits for it (`SECURITY_CASE_AI_NEXT_LOOK_MINUTES`). A
    /// person's answer and news of a check have the case looked at sooner.
    const fn next_look_minutes(self) -> i64 {
        match self {
            Self::Engine => 2,
            Self::Check => 10,
            Self::Approval | Self::Fix | Self::QuietWindow => 6 * 60,
        }
    }
}

impl Outcome {
    /// What the look came to, for the activity of its run.
    fn summary(&self) -> String {
        let steps = match self.steps {
            0 => "Did nothing".to_string(),
            1 => "Went through 1 step".to_string(),
            steps => format!("Went through {steps} steps"),
        };
        match &self.ended {
            Ended::HandedOver(reason) => {
                let why = hand_off_sentence(reason.as_str()).unwrap_or_default();
                format!("{steps}. Handed the case to people: {why}")
            }
            Ended::Closed => format!("{steps}. The case is closed."),
            Ended::NotAtWork => format!("{steps}: people have the case."),
            Ended::GoesOn(waits) if waits.is_empty() => format!("{steps}. It looks again soon."),
            Ended::GoesOn(waits) => {
                let waits: Vec<&str> = waits.iter().map(|wait| wait.words()).collect();
                format!("{steps}. Waiting for {}.", waits.join(", "))
            }
        }
    }
}

/// Takes the look `run` is.
pub(crate) async fn execute(
    services: &CaseRunServices,
    run: SecurityCaseRun,
) -> Result<(), String> {
    let deps = &services.deps;
    let attempt = SecurityCaseAttempt::begin(&services.runs, run).await?;
    let looked = async {
        let held = lock(deps, run.security_case_id, LOOK_WAITS_FOR)
            .await
            .map_err(|_| "OneUptime AI is already looking at this case in another run.")?;
        let looked = look(services, run).await;
        release(deps, &held).await;
        looked
    };
    let outcome = match looked.await {
        Ok(outcome) => outcome,
        Err(error) => {
            let error = format!("OneUptime AI could not finish its look at the case: {error}");
            return Err(attempt.fail(error, false).await);
        }
    };
    let now = Utc::now();
    // People a hold keeps from being told may have to be told now.
    let (project_id, case_id) = (run.project_id, run.security_case_id);
    let clickhouse = deps.clickhouse.as_ref();
    let reviewed = review(
        &deps.pool,
        &deps.service,
        clickhouse,
        project_id,
        case_id,
        now,
    );
    if let Err(error) = reviewed.await {
        tracing::error!(%project_id, %case_id, %error, "SecurityCaseAiHold: could not review the hold of a case after a look at it; the next review does");
    }
    let mut connection = deps
        .pool
        .acquire()
        .await
        .map_err(|error| error.to_string())?;
    let steps = i32::try_from(outcome.steps).unwrap_or(i32::MAX);
    let completed = attempt.complete_look(&mut connection, steps, now).await;
    if !completed.map_err(|error| error.to_string())? {
        return Err(SecurityCaseAttempt::superseded());
    }
    let summary = json!({ "message": outcome.summary() });
    attempt.finish(summary).await;
    Ok(())
}

/// The lock on `case_id`, waited for as long as `wait`.
async fn lock(
    deps: &ExecutorDeps,
    case_id: Uuid,
    wait: std::time::Duration,
) -> Result<HeldLock, String> {
    let mut request = LockRequest::new(LOCK_NAMESPACE, case_id.to_string());
    request.lock_timeout = Some(LOCK_FOR);
    request.acquire_timeout = Some(wait);
    let semaphore = Semaphore::from_backend(deps.valkey.as_deref());
    let held = semaphore.lock(request).await;
    held.map_err(|error| error.to_string())
}

async fn release(deps: &ExecutorDeps, held: &HeldLock) {
    let semaphore = Semaphore::from_backend(deps.valkey.as_deref());
    if let Err(error) = semaphore.release(held).await {
        tracing::warn!(%error, "OneUptime AI's lock on a case was not given back; it runs out on its own");
    }
}

/// What the project lets OneUptime AI do on its cases (`readSecurityCaseAiLimits`).
async fn read_limits(pool: &PgPool, project_id: Uuid) -> Result<Limits, String> {
    let project = sqlx::query(
        r#"SELECT "enableAutomaticSecurityCaseResponse", "securityCaseAiCaseMode",
                  "securityCaseAiEdgeMode", "securityCaseAiAccountsMode", "securityCaseAiHostsMode",
                  "securityCaseAiCodeMode", "securityCaseAiCloseMode", "securityCaseAiOnItsOwnStamps"
             FROM "Project"
            WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| format!("could not read what the project lets OneUptime AI do: {error}"))?
    .ok_or("the case's project is gone.")?;
    let is_on: Option<bool> = project
        .try_get("enableAutomaticSecurityCaseResponse")
        .ok()
        .flatten();
    let stamps: Option<Value> = project
        .try_get("securityCaseAiOnItsOwnStamps")
        .ok()
        .flatten();
    let column = |column: &'static str| project.try_get(column).ok().flatten();
    Ok(Limits::read(is_on == Some(true), column, stamps))
}

/// The blocks a case made that still stand.
async fn read_blocks(pool: &PgPool, case: &CaseRecord) -> Result<Vec<StandingBlock>, String> {
    let blocks = sqlx::query(
        r#"SELECT "_id", "value", "expiresAt"
             FROM "SecurityBlock"
            WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "state" = 'Active'
              AND "value" <> '' AND "deletedAt" IS NULL
            ORDER BY "createdAt" ASC
            LIMIT $3"#,
    )
    .bind(case.project_id)
    .bind(case.id)
    .bind(MAX_BLOCKS)
    .fetch_all(pool)
    .await;
    let blocks = blocks.and_then(|blocks| {
        let read = blocks.iter().map(|block| {
            Ok(StandingBlock {
                id: block.try_get("_id")?,
                value: block.try_get("value")?,
                expires_at: block.try_get("expiresAt")?,
            })
        });
        read.collect::<Result<Vec<_>, sqlx::Error>>()
    });
    blocks.map_err(|error| format!("could not read the case's blocks: {error}"))
}

/// Since when OneUptime AI has worked the case, this time: its first look after people last had it.
async fn working_since(pool: &PgPool, case: &CaseRecord) -> Result<Option<DateTime<Utc>>, String> {
    sqlx::query_scalar(
        r#"SELECT MIN(r."createdAt")
             FROM "AIRun" r
            WHERE r."projectId" = $1 AND r."runType" = 'SecurityCaseResponse'
              AND r."triggeredBySecurityCaseId" = $2 AND r."deletedAt" IS NULL
              AND r."createdAt" > COALESCE(
                    (SELECT MAX(a."createdAt")
                       FROM "SecurityCaseAiAction" a
                      WHERE a."projectId" = $1 AND a."securityCaseId" = $2
                        AND a."kind" = 'HandToPeople' AND a."deletedAt" IS NULL),
                    '-infinity'::timestamptz)"#,
    )
    .bind(case.project_id)
    .bind(case.id)
    .fetch_one(pool)
    .await
    .map_err(|error| format!("could not read since when OneUptime AI works the case: {error}"))
}

/// Whether the project's Scanners policy finished its trial: a week of blocks proposed first, which
/// vouches for blocks at the edge that nobody is asked about (`SecurityCaseAiEdgeTrial`). One that
/// cannot be read vouches for nothing.
async fn has_finished_trial(pool: &PgPool, project_id: Uuid, now: DateTime<Utc>) -> bool {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1
                 FROM "SecurityAutomaticResponsePolicy"
                WHERE "projectId" = $1 AND "kind" = 'Scanners' AND "deletedAt" IS NULL
                  AND ("trialFinishedAt" IS NOT NULL
                       OR ("mode" = 'TrialRun' AND "trialEndsAt" <= $2))
           )"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_one(pool)
    .await
    .unwrap_or_else(|error| {
        tracing::error!(%project_id, %error, "OneUptime AI could not read whether the Scanners policy finished its trial; blocks are asked for");
        false
    })
}

/// A case and its Response Plan, as a look reads them (`PlanReads`).
struct Reading {
    plan: ResponsePlan,
    matches: Option<SecurityCaseMatchesJson>,
    playbooks: Vec<ResponsePlaybook>,
    blocks: Vec<StandingBlock>,
}

impl Reading {
    /// Reads the plan of `case`, without the steps its triage's report suggests: no word of a
    /// model's decides what is done.
    async fn of(
        pool: &PgPool,
        service: &PgService,
        clickhouse: Option<&ClickHouseClient>,
        case: &CaseRecord,
        values: &CaseValues,
        now: DateTime<Utc>,
    ) -> Result<Self, String> {
        let mut input = PlanFacts::read(pool, case, values).await?.input;
        let matches = case.matches(pool, service, clickhouse, now).await?;
        let unread = matches
            .as_ref()
            .is_some_and(|matches| !matches.failed_sources.is_empty());
        if unread {
            return Err("the case's detections could not be read.".to_string());
        }
        input.matches.clone_from(&matches);
        if let Some(ai) = &mut input.ai {
            ai.report = None;
        }
        // The plan of a closed case offers nothing to do: what follows the close goes by the plan
        // it was closed with, which has the exception for its rule.
        input.stage = input.stage.min(SecurityCaseStage::Contained);
        Ok(Self {
            plan: build_response_plan(&input),
            matches,
            playbooks: input.playbooks,
            blocks: read_blocks(pool, case).await?,
        })
    }

    fn case_blocks(&self) -> Vec<CaseBlock> {
        let blocks = self.blocks.iter();
        blocks
            .map(|block| CaseBlock {
                id: block.id,
                value: block.value.clone(),
            })
            .collect()
    }

    fn can_contain(&self, actions: &[&str]) -> bool {
        find_playbook_doing(&self.playbooks, actions, None).is_some()
    }
}

/// Whether OneUptime found every step that contains the case to hold, for the review of its hold.
pub(crate) async fn is_containment_verified(
    pool: &PgPool,
    service: &PgService,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    case_id: Uuid,
    values: &CaseValues,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let Some(case) = CaseRecord::read(pool, project_id, case_id).await? else {
        return Ok(false);
    };
    let reading = Reading::of(pool, service, Some(clickhouse), &case, values, now).await?;
    Ok(reading.plan.is_containment_verified)
}

/// The case as a plan of it is worked out from (`toResponderCase`).
fn case_facts(case: &CaseRecord, values: &CaseValues) -> CaseFacts {
    let suggested = case.ai_suggested_priority_id;
    let priority_to_raise_to =
        suggested.filter(|_| values.is_more_urgent(suggested, case.priority_id));
    CaseFacts {
        stage: case.stage(values),
        verdict: case.ai_verdict.as_deref().and_then(AiVerdict::parse),
        has_steering_text: case.has_steering_text,
        is_at_highest_priority: values.is_at_highest_priority(case.priority_id),
        priority_to_raise_to,
        is_raising_to_highest: priority_to_raise_to.is_some()
            && values.is_at_highest_priority(priority_to_raise_to),
        last_detected_at: case.last_detected_at,
        created_at: case.created_at,
    }
}

/// What stops OneUptime AI working any case of the project now, as a reason to hand one over
/// (`getAiGate`). `Err` when that cannot be told.
fn gate_of(code: Option<ResponseNotStartedCode>) -> Result<Option<HandOffReason>, String> {
    use ResponseNotStartedCode as Code;
    Ok(match code {
        None => None,
        Some(Code::AiDisabled | Code::ResponseDisabled) => Some(HandOffReason::AiOff),
        Some(Code::ProviderMissing) => Some(HandOffReason::NoLlmProvider),
        Some(Code::InsufficientAiBalance | Code::ProjectDailyLimitReached) => {
            Some(HandOffReason::OutOfCredits)
        }
        Some(Code::ProductOff) => Some(HandOffReason::ProductOff),
        Some(_) => {
            return Err("whether the project may use OneUptime AI now is not known.".to_string())
        }
    })
}

/// When it looks again: as soon as the first thing it waits for may have come, soon where it
/// started or did something (`getNextLookAt`).
fn next_look_at(plan: &LookPlan, now: DateTime<Utc>) -> DateTime<Utc> {
    let waits = plan
        .waits
        .iter()
        .map(|wait| match (wait, plan.quiet_until) {
            (Wait::QuietWindow, Some(until)) => until,
            _ => now + Duration::minutes(wait.next_look_minutes()),
        });
    let acted = plan
        .intents
        .iter()
        .any(|intent| intent.decided.decision != Decision::Leave);
    let goes_on = (acted || plan.waits.is_empty()).then(|| now + Duration::minutes(GO_ON_MINUTES));
    let soonest = waits.chain(goes_on).min();
    soonest.unwrap_or(now + Duration::minutes(GO_ON_MINUTES))
}

/// One case under a look.
struct Look<'a> {
    services: &'a CaseRunServices,
    run: SecurityCaseRun,
    log: CaseLog<'a>,
}

/// Looks at the case `run` is about.
async fn look(services: &CaseRunServices, run: SecurityCaseRun) -> Result<Outcome, String> {
    let deps = &services.deps;
    let name = ai_name(deps).await;
    let look = Look {
        services,
        run,
        log: CaseLog {
            pool: &deps.pool,
            service: &deps.service,
            project_id: run.project_id,
            case_id: run.security_case_id,
            ai_name: &name,
            now: Utc::now(),
        },
    };
    look.take().await
}

impl Look<'_> {
    async fn take(&self) -> Result<Outcome, String> {
        let (deps, now) = (&self.services.deps, self.log.now);
        let (project_id, pool) = (self.run.project_id, &deps.pool);
        let not_at_work = Outcome {
            ended: Ended::NotAtWork,
            steps: 0,
        };
        let case = CaseRecord::read(pool, project_id, self.run.security_case_id).await?;
        let Some(case) = case else {
            return Ok(not_at_work);
        };
        let state = case.ai_response_state.as_deref();
        if !state.is_some_and(|state| ACTIVE_AI_RESPONSE_STATES.contains(&state)) {
            return Ok(not_at_work);
        }
        let values = CaseValues::read(pool, project_id).await?;
        let limits = read_limits(pool, project_id).await?;
        // How what it did went, whatever else stops it now: what was done stands on the card.
        let mut rows = self.log.read().await?;
        self.log.settle(&mut rows).await?;
        if is_security_events_off(&deps.service, &deps.env).await {
            return self.stop_for_product_off(&[], 0).await;
        }
        let clickhouse = deps.clickhouse.as_ref();
        let reading = Reading::of(pool, &deps.service, clickhouse, &case, &values, now).await?;
        let llm = Some(self.services.runs.project_llm.as_ref());
        let code = get_not_started_reason(pool, &deps.service, &deps.env, llm, project_id).await;
        let destinations = security_block_destinations::find_for_project(&deps.service, project_id);
        let log: Vec<LogRow> = rows.iter().map(|row| row.log.clone()).collect();
        let plan = plan_look(&Facts {
            now,
            limits: &limits,
            has_finished_trial: has_finished_trial(pool, project_id, now).await,
            gate: gate_of(code)?,
            case: case_facts(&case, &values),
            plan: &reading.plan,
            log: &log,
            working_since: working_since(pool, &case).await?.unwrap_or(now),
            has_block_destination: !destinations.await.destinations.is_empty(),
            can_contain_users: reading.can_contain(USER_CONTAINMENT_ACTIONS),
            can_contain_hosts: reading.can_contain(HOST_CONTAINMENT_ACTIONS),
            case_blocks: &reading.case_blocks(),
        });
        let toolkit = Toolkit {
            deps,
            starter: self.services.starter.as_ref(),
            log: self.log,
            ai_run_id: Some(self.run.run_id),
            case: &case,
            values: &values,
            limits: &limits,
            plan: &reading.plan,
            matches: reading.matches.as_ref(),
            blocks: &reading.blocks,
        };
        self.carry_out(&toolkit, &plan, &rows).await
    }

    /// Carries out `plan`, and writes where OneUptime AI stands on the case then.
    async fn carry_out(
        &self,
        toolkit: &Toolkit<'_>,
        plan: &LookPlan,
        rows: &[ActionRow],
    ) -> Result<Outcome, String> {
        let deps = &self.services.deps;
        let mut hand_off = plan
            .hand_off
            .as_ref()
            .map(|hand_off| (hand_off.reason, hand_off.step_keys.clone()));
        let mut steps = 0;
        for (place, intent) in plan.intents.iter().enumerate() {
            let left = plan.intents.get(place..).unwrap_or_default();
            // Security Events was switched off, or people took the case, while it looked.
            if is_security_events_off(&deps.service, &deps.env).await {
                let left = self.titles(toolkit, &keys(left));
                return self.stop_for_product_off(&left, steps).await;
            }
            if !self.is_at_work().await? {
                return Ok(Outcome {
                    ended: Ended::NotAtWork,
                    steps,
                });
            }
            let carried = toolkit.carry_out(intent, rows).await?;
            steps += 1;
            if let Some(reason) = carried.hand_off {
                hand_off = Some((reason, keys(left)));
                break;
            }
        }
        if let Some((reason, step_keys)) = hand_off {
            let left = self.titles(toolkit, &step_keys);
            let is_handed_over =
                hand_to_people_leaving(&self.hand_off(reason), self.left(&left)).await?;
            // One that is closed, or that people have, is not handed over: it stands as it is.
            let ended = if is_handed_over {
                Ended::HandedOver(reason)
            } else {
                self.finish().await?
            };
            return Ok(Outcome { ended, steps });
        }
        if plan.is_finished {
            let ended = self.finish().await?;
            return Ok(Outcome { ended, steps });
        }
        let waits_for_people = plan.waits.contains(&Wait::Approval)
            || plan
                .intents
                .iter()
                .any(|intent| intent.decided.decision == Decision::Ask);
        let state = if waits_for_people {
            "WaitingForPeople"
        } else {
            "Working"
        };
        let next = next_look_at(plan, self.log.now);
        let read_at = toolkit.case.ai_next_look_at;
        let ended = if self.stands(state, Some(next), read_at).await? {
            Ended::GoesOn(plan.waits.clone())
        } else {
            Ended::NotAtWork
        };
        Ok(Outcome { ended, steps })
    }

    fn hand_off(&self, reason: HandOffReason) -> HandOffRequest<'_> {
        HandOffRequest {
            pool: self.log.pool,
            service: self.log.service,
            project_id: self.log.project_id,
            case_id: self.log.case_id,
            reason: reason.as_str(),
            by_user_id: None,
            ai_name: self.log.ai_name,
            now: self.log.now,
        }
    }

    const fn left<'l>(&self, steps: &'l [(String, String)]) -> LeftToPeople<'l> {
        LeftToPeople {
            steps,
            run_id: Some(self.run.run_id),
        }
    }

    /// Those of `step_keys` that are steps of the plan, each as the plan words it.
    fn titles(&self, toolkit: &Toolkit<'_>, step_keys: &[String]) -> Vec<(String, String)> {
        let words = |key: &String| Some((key.clone(), toolkit.step_words(key)?));
        step_keys.iter().filter_map(words).collect()
    }

    /// Security Events is off on this server: people get the case with the steps that are `left`,
    /// and a closed one is done with.
    async fn stop_for_product_off(
        &self,
        left: &[(String, String)],
        steps: usize,
    ) -> Result<Outcome, String> {
        let reason = HandOffReason::ProductOff;
        let stopped = stop_working(&self.hand_off(reason), self.left(left)).await?;
        let ended = match stopped {
            Stopped::HandedOver => Ended::HandedOver(reason),
            Stopped::Finished => Ended::Closed,
            Stopped::WasNotWorking => Ended::NotAtWork,
        };
        Ok(Outcome { ended, steps })
    }

    /// Whether OneUptime AI still works the case: nobody took it over since the look began.
    async fn is_at_work(&self) -> Result<bool, String> {
        sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "SecurityCase"
                    WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                      AND "aiResponseState" = ANY($3)
               )"#,
        )
        .bind(self.log.case_id)
        .bind(self.log.project_id)
        .bind(&ACTIVE_AI_RESPONSE_STATES[..])
        .fetch_one(self.log.pool)
        .await
        .map_err(|error| format!("could not read who works the case: {error}"))
    }

    /// Ends OneUptime AI's work on a case that is closed.
    async fn finish(&self) -> Result<Ended, String> {
        let is_finished = self.stands("Finished", None, None).await?;
        Ok(if is_finished {
            Ended::Closed
        } else {
            Ended::NotAtWork
        })
    }

    /// Writes where OneUptime AI stands on the case and when it looks again; `false` when people
    /// have the case, who are never overruled by a look that was under way. A case somebody asked
    /// for a look at since this one began, whose next look was due at `read_at` then, keeps the
    /// earlier of the two (`setWhereItStands`).
    async fn stands(
        &self,
        state: &str,
        next_look_at: Option<DateTime<Utc>>,
        read_at: Option<DateTime<Utc>>,
    ) -> Result<bool, String> {
        let written = sqlx::query(
            r#"UPDATE "SecurityCase"
                  SET "aiResponseState" = $1,
                      "aiNextLookAt" = CASE
                          WHEN $2::timestamptz IS NOT NULL AND "aiNextLookAt" IS DISTINCT FROM $3
                          THEN LEAST("aiNextLookAt", $2)
                          ELSE $2
                      END
                WHERE "_id" = $4 AND "projectId" = $5 AND "deletedAt" IS NULL
                  AND "aiResponseState" IN ('Working', 'WaitingForPeople', 'Finished')"#,
        )
        .bind(state)
        .bind(next_look_at)
        .bind(read_at)
        .bind(self.log.case_id)
        .bind(self.log.project_id)
        .execute(self.log.pool)
        .await
        .map_err(|error| format!("could not write where OneUptime AI stands: {error}"))?;
        Ok(written.rows_affected() > 0)
    }
}

/// The steps `intents` are about, each once, in their order.
fn keys(intents: &[Intent]) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for intent in intents {
        if !keys.contains(&intent.step_key) {
            keys.push(intent.step_key.clone());
        }
    }
    keys
}
