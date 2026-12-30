//! OneUptime AI responding to security cases:
//! - `SecurityCases:WorkCasesWithAi` (`start_due_looks`, `stop_every_case` while Security Events is off)
//! - `POST /api/security-case/:caseId/ai-response/start` (`start_for_person`)
//! - `POST /api/security-case/:caseId/ai-response/actions/:actionId/approve` (`approve_action`)
//! - `POST /api/security-case/:caseId/ai-response/actions/:actionId/decline` (`decline_action`)
//! - `SecurityCaseHandOff::hand_to_people` & `nudge_ai_look_now`
//!
//! Matches Node's `SecurityCaseResponse.ts`, `SecurityCaseResponseDecisions.ts`,
//! `SecurityCaseResponseProductOff.ts`, `SecurityCaseResponseNudge.ts`,
//! `SecurityCaseResponseToolkit.ts` (`doDirectly` / `tickStep`), and `SecurityCaseHandOff.ts`.

use crate::security_case_ai_hold::{
    end_hold, review, AiHoldOutcome, ACTIVE_AI_RESPONSE_STATES, EVENT_AI_RESPONSE, ORANGE_500,
};
use crate::security_case_ai_look::limits::HAND_OFF_STEP_KEY;
use crate::security_case_follow_ups::TriageToFollow;
use crate::security_case_notifications::{
    ai_handed_off_job, hand_off_sentence, is_setup_test_grouping_key,
};
use crate::security_case_values::CaseValues;
use crate::security_data_hooks::common::{enqueue_with, table};
use crate::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem,
};
use chrono::{DateTime, Datelike, Duration, Utc};
use ou_ai::run_queue::send_to_workers;
use ou_ai::{ProjectLlm, QueuedAiRun};
use ou_config::EnvSource;
use ou_db_pg::server_products::{ProductKey, ServerProductsSource};
use ou_db_pg::{DbError, InteractionProps, PgService, UpdateBy};
use ou_jobs::JobError;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::INDIGO_500;
use ou_runtime::job_failures::one_failed;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Maximum due cases started per every-minute tick (`SECURITY_CASE_AI_DUE_LOOKS_PER_TICK`).
pub const DUE_LOOKS_PER_TICK: i64 = 50;

/// Maximum active cases handed off per tick when Security Events is off (`STOP_EVERY_CASE_LIMIT`).
const STOP_EVERY_CASE_LIMIT: i64 = 100;

/// How long a claimed due look is leased before another tick can pick it up again
/// (`SECURITY_CASE_AI_LOOK_LEASE_MINUTES`).
pub const LOOK_LEASE_MINUTES: i64 = 5;

/// Exact refusal when an AI action row is no longer waiting for a decision
/// (`ACTION_NOT_WAITING_MESSAGE`).
pub const ACTION_NOT_WAITING_MESSAGE: &str =
    "This is no longer waiting for a decision. Refresh the case to see where it stands.";

/// Exact refusal when an AI action row does not exist on the case.
pub const ACTION_NOT_FOUND_MESSAGE: &str =
    "This action of OneUptime AI's was not found on the case.";

/// Exact refusal when an `OfferRuleException` action lacks a rule, entity type, or value.
pub const EXCEPTION_MISSING_VALUE_MESSAGE: &str =
    "OneUptime AI's exception names no value for the rule to skip. Add the exception on the rule's Exceptions page.";

/// The hand-off nobody is told of: a person took the case, who knows
/// (`SECURITY_CASE_HAND_OFFS_TOLD_NOBODY`).
const HAND_OFF_TOLD_NOBODY: &str = "TakenOver";

/// Why OneUptime AI did not start working a case (`SecurityCaseResponseNotStartedCode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseNotStartedCode {
    /// `Project.enableAi === false`.
    AiDisabled,
    /// `Project.enableAutomaticSecurityCaseResponse !== true`.
    ResponseDisabled,
    /// `ProductKey::SecurityEvents` is off on this server.
    ProductOff,
    /// No LLM provider is configured.
    ProviderMissing,
    /// OneUptime-hosted provider without sufficient AI balance.
    InsufficientAiBalance,
    /// Project reached its daily AI token or spend limit.
    ProjectDailyLimitReached,
    /// OneUptime AI is already working this case (`Working` / `WaitingForPeople` or active run).
    AlreadyWorking,
    /// Case is closed.
    CaseClosed,
    /// Case has not been triaged yet.
    NotTriaged,
    /// Triage verdict was `Inconclusive`.
    Inconclusive,
    /// Case data contains prompt-injection / steering text.
    SteeringText,
    /// Case is at the project's highest priority.
    HighestPriority,
    /// Run could not be queued right now.
    NotEnqueued,
    /// Eligibility could not be read.
    EligibilityCheckFailed,
}

impl ResponseNotStartedCode {
    /// Exact Node wire code string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AiDisabled => "ai_disabled",
            Self::ResponseDisabled => "response_disabled",
            Self::ProductOff => "product_off",
            Self::ProviderMissing => "provider_missing",
            Self::InsufficientAiBalance => "insufficient_ai_balance",
            Self::ProjectDailyLimitReached => "project_daily_limit_reached",
            Self::AlreadyWorking => "already_working",
            Self::CaseClosed => "case_closed",
            Self::NotTriaged => "not_triaged",
            Self::Inconclusive => "inconclusive",
            Self::SteeringText => "steering_text",
            Self::HighestPriority => "highest_priority",
            Self::NotEnqueued => "not_enqueued",
            Self::EligibilityCheckFailed => "eligibility_check_failed",
        }
    }

    /// Exact English refusal (`SECURITY_CASE_RESPONSE_NOT_STARTED_MESSAGES`).
    pub const fn message(self) -> &'static str {
        match self {
            Self::AiDisabled => {
                "AI is turned off for this project. Turn it on in Project Settings → AI → AI Features."
            }
            Self::ResponseDisabled => {
                "OneUptime AI does not work security cases in this project. Turn it on in Security Events → AI → Settings."
            }
            Self::ProductOff => {
                "Security Events is switched off on this server. A server admin can switch it on in Admin Dashboard > Settings > Products."
            }
            Self::ProviderMissing => {
                "No LLM provider is set up for OneUptime AI. Add one in Project Settings → AI → LLM Providers."
            }
            Self::InsufficientAiBalance => {
                "The project is out of AI credits. Add credits in Project Settings → AI → AI Credits."
            }
            Self::ProjectDailyLimitReached => {
                "The project reached its daily AI limit. OneUptime AI starts again at midnight UTC."
            }
            Self::AlreadyWorking => "OneUptime AI is already working this case.",
            Self::CaseClosed => "This case is closed.",
            Self::NotTriaged => {
                "OneUptime AI has not triaged this case yet. Triage it first, then ask it to respond."
            }
            Self::Inconclusive => {
                "OneUptime AI's triage could not tell whether this case is real, so a person has to decide."
            }
            Self::SteeringText => {
                "Some of this case's data reads like instructions to an AI, so OneUptime AI leaves it to a person."
            }
            Self::HighestPriority => "This case is at your highest priority, so a person works it.",
            Self::NotEnqueued => {
                "OneUptime AI could not start right now. Try again in a few minutes."
            }
            Self::EligibilityCheckFailed => {
                "OneUptime AI could not check whether it can work this case. Try again in a few minutes."
            }
        }
    }
}

/// Outcome of attempting to start OneUptime AI on a security case (`SecurityCaseResponseStartResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseStartResult {
    /// Queued `AIRun` (`runType = 'SecurityCaseResponse'`).
    Started {
        /// The created `AIRun._id`.
        run_id: Uuid,
    },
    /// Not started, with exact reason code.
    NotStarted {
        /// Why it did not start.
        code: ResponseNotStartedCode,
    },
}

/// A waiting `SecurityCaseAiAction` row (`SecurityCaseResponseDecisions.readAskedAction`).
#[derive(Debug, Clone)]
pub struct AskedAiAction {
    /// Action row ID.
    pub id: Uuid,
    /// Action kind (`TakeCase`, `MarkStepDone`, `OfferRuleException`, ...).
    pub kind: String,
    /// Optional Response Plan step key.
    pub step_key: Option<String>,
    /// Optional target value.
    pub target: Option<String>,
    /// Optional detection rule ID (for `OfferRuleException`).
    pub detection_rule_id: Option<Uuid>,
    /// Raw JSON evidence payload.
    pub evidence: Option<Value>,
}

/// Error returned by AI action decision helpers (maps cleanly to HTTP 400 / 404 / 403 / 500).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiActionError {
    /// 404 Not Found.
    NotFound(String),
    /// 400 Bad Data.
    BadData(String),
    /// 403 Not Authorized.
    NotAuthorized(String),
    /// 500 Internal error.
    Internal(String),
}

impl std::fmt::Display for AiActionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Self::NotFound(message)
        | Self::BadData(message)
        | Self::NotAuthorized(message)
        | Self::Internal(message)) = self;
        f.write_str(message)
    }
}

fn is_same_utc_day(a: DateTime<Utc>, b: DateTime<Utc>) -> bool {
    a.year() == b.year() && a.month() == b.month() && a.day() == b.day()
}

fn is_response_active(state: Option<&str>) -> bool {
    state.is_some_and(|s| ACTIVE_AI_RESPONSE_STATES.contains(&s))
}

pub(crate) async fn is_security_events_off(service: &PgService, env: &EnvSource) -> bool {
    ServerProductsSource::from_env(env, &mut Vec::new())
        .off_through(service)
        .await
        .contains_key(&ProductKey::SecurityEvents)
}

/// Nudges an active AI-worked case so `SecurityCases:WorkCasesWithAi` looks at it on the next tick
/// (`SecurityCaseResponseNudge.lookNow`). Never fails the caller.
pub async fn nudge_ai_look_now(pool: &PgPool, project_id: Uuid, case_id: Uuid, now: DateTime<Utc>) {
    if let Err(error) = sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "aiNextLookAt" = $1
           WHERE "_id" = $2
             AND "projectId" = $3
             AND "aiResponseState" = ANY($4)
             AND "deletedAt" IS NULL"#,
    )
    .bind(now)
    .bind(case_id)
    .bind(project_id)
    .bind(&ACTIVE_AI_RESPONSE_STATES[..])
    .execute(pool)
    .await
    {
        tracing::error!(
            %project_id,
            %case_id,
            error = %error,
            "SecurityCaseResponseNudge: could not ask OneUptime AI to look at case again"
        );
    }
}

/// Maps a hand-off reason to the matching AI hold outcome (`SecurityCaseAiHold.getHandOffOutcome`).
fn hand_off_hold_outcome(reason: &str) -> AiHoldOutcome {
    match reason {
        "TakenOver" => AiHoldOutcome::TakenByPerson,
        "ProductOff" => AiHoldOutcome::ProductOff,
        _ => AiHoldOutcome::HandedOff,
    }
}

/// Parameters for handing a security case back to people (`hand_to_people`).
pub struct HandOffRequest<'a> {
    /// PostgreSQL connection pool.
    pub pool: &'a PgPool,
    /// PostgreSQL service for feeds and notifications.
    pub service: &'a PgService,
    /// Owning project UUID.
    pub project_id: Uuid,
    /// Target security case UUID.
    pub case_id: Uuid,
    /// Hand-off reason stored in `aiHandOffReason`.
    pub reason: &'a str,
    /// Acting user UUID, when a person initiated the hand-off.
    pub by_user_id: Option<Uuid>,
    /// Display name of the AI responder.
    pub ai_name: &'a str,
    /// Current wall-clock timestamp.
    pub now: DateTime<Utc>,
}

/// What a hand-off leaves people, beside the case: the steps it is about, each by its key and as
/// the plan words it, and the run OneUptime AI looked at the case in.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct LeftToPeople<'a> {
    /// The steps a person has to do, or that did not hold.
    pub(crate) steps: &'a [(String, String)],
    /// The look's run.
    pub(crate) run_id: Option<Uuid>,
}

/// The most steps a hand-off names on its row (`SECURITY_CASE_AI_EVIDENCE_MAX_STEP_KEYS`).
const MAX_LEFT_STEPS: usize = 20;

impl std::fmt::Debug for HandOffRequest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HandOffRequest")
            .field("project_id", &self.project_id)
            .field("case_id", &self.case_id)
            .field("reason", &self.reason)
            .finish_non_exhaustive()
    }
}

/// Parameters for starting a `SecurityCaseResponse` look (`start_for_person`, `start_look`).
pub struct StartLookRequest<'a> {
    /// PostgreSQL connection pool.
    pub pool: &'a PgPool,
    /// PostgreSQL service for product/setting/feed queries.
    pub service: &'a PgService,
    /// Environment source for product toggles.
    pub env: &'a EnvSource,
    /// Optional project LLM cost-gate client.
    pub project_llm: Option<&'a dyn ProjectLlm>,
    /// Owning project UUID.
    pub project_id: Uuid,
    /// Target security case UUID.
    pub case_id: Uuid,
    /// Display name of the AI responder.
    pub ai_name: &'a str,
    /// Current wall-clock timestamp.
    pub now: DateTime<Utc>,
}

impl std::fmt::Debug for StartLookRequest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartLookRequest")
            .field("project_id", &self.project_id)
            .field("case_id", &self.case_id)
            .finish_non_exhaustive()
    }
}

/// Parameters for approving or declining a waiting AI action (`approve_action`, `decline_action`).
pub struct AiActionDecision<'a> {
    /// PostgreSQL connection pool.
    pub pool: &'a PgPool,
    /// PostgreSQL service for feeds and RBAC-scoped creates.
    pub service: &'a PgService,
    /// Owning project UUID.
    pub project_id: Uuid,
    /// Target security case UUID.
    pub case_id: Uuid,
    /// Waiting `SecurityCaseAiAction` row.
    pub action: &'a AskedAiAction,
    /// Acting user UUID.
    pub decided_by_user_id: Option<Uuid>,
    /// Display name of the AI responder.
    pub ai_name: &'a str,
    /// Current wall-clock timestamp.
    pub now: DateTime<Utc>,
}

impl std::fmt::Debug for AiActionDecision<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AiActionDecision")
            .field("project_id", &self.project_id)
            .field("case_id", &self.case_id)
            .field("action_id", &self.action.id)
            .finish_non_exhaustive()
    }
}

/// Hands a security case from OneUptime AI back to people atomically (`SecurityCaseHandOff.handToPeople`):
/// - CAS `aiResponseState -> 'HandedToPeople'`, `aiHandOffReason = reason`, `aiNextLookAt = NULL`
/// - Records `SecurityCaseAiAction` (`kind = 'HandToPeople'`, `status = 'Done'`, `reason = 'HandedOff'`)
/// - Writes `SecurityCaseFeed` line (`eventType = 'AiResponse'`, `Orange500`)
/// - Ends any active AI hold via `end_hold`
/// - Queues `AiHandedOff` notification unless a hold just ended or `reason` is in `HAND_OFFS_TOLD_NOBODY`.
///
/// Returns `true` when the case transitioned to `HandedToPeople`.
pub async fn hand_to_people(req: &HandOffRequest<'_>) -> Result<bool, String> {
    hand_to_people_leaving(req, LeftToPeople::default()).await
}

/// As [`hand_to_people`], saying on the timeline and on the log what is `left` to them.
pub(crate) async fn hand_to_people_leaving(
    req: &HandOffRequest<'_>,
    left: LeftToPeople<'_>,
) -> Result<bool, String> {
    hand_to_people_inner(req, left, false).await
}

/// Takes a case over from OneUptime AI on behalf of a person (`SecurityCaseResponseDecisions.takeOver`).
/// Only transitions cases where OneUptime AI is actively working (`Working` or `WaitingForPeople`)
/// and the case is not closed; returns `Ok(false)` otherwise so the route answers 400.
pub async fn take_over_case(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    case_id: Uuid,
    by_user_id: Option<Uuid>,
    ai_name: &str,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    hand_to_people_inner(
        &HandOffRequest {
            pool,
            service,
            project_id,
            case_id,
            reason: "TakenOver",
            by_user_id,
            ai_name,
            now,
        },
        LeftToPeople::default(),
        true,
    )
    .await
}

async fn hand_to_people_inner(
    req: &HandOffRequest<'_>,
    left: LeftToPeople<'_>,
    require_active_ai: bool,
) -> Result<bool, String> {
    let HandOffRequest {
        pool,
        service,
        project_id,
        case_id,
        reason,
        by_user_id,
        ai_name,
        now,
    } = *req;
    let sql = if require_active_ai {
        r#"UPDATE "SecurityCase"
           SET "aiResponseState" = 'HandedToPeople',
               "aiHandOffReason" = $1,
               "aiNextLookAt" = NULL,
               "updatedAt" = $2,
               "version" = "version" + 1
           WHERE "_id" = $3
             AND "projectId" = $4
             AND "closedAt" IS NULL
             AND "aiResponseState" IN ('Working', 'WaitingForPeople')
             AND "deletedAt" IS NULL
           RETURNING "aiHoldOutcome""#
    } else {
        r#"UPDATE "SecurityCase"
           SET "aiResponseState" = 'HandedToPeople',
               "aiHandOffReason" = $1,
               "aiNextLookAt" = NULL,
               "updatedAt" = $2,
               "version" = "version" + 1
           WHERE "_id" = $3
             AND "projectId" = $4
             AND "closedAt" IS NULL
             AND ("aiResponseState" IS NULL OR "aiResponseState" NOT IN ('HandedToPeople', 'Finished'))
             AND "deletedAt" IS NULL
           RETURNING "aiHoldOutcome""#
    };
    let handing = async {
        let mut transaction = pool.begin().await?;
        let handed: Option<(Option<String>,)> = sqlx::query_as(sql)
            .bind(reason)
            .bind(now)
            .bind(case_id)
            .bind(project_id)
            .fetch_optional(&mut *transaction)
            .await?;
        let Some((hold,)) = handed else {
            return Ok(false);
        };
        let is_held = hold.as_deref() == Some(AiHoldOutcome::Holding.as_str());
        if !is_held && reason != HAND_OFF_TOLD_NOBODY {
            let notice = ai_handed_off_job(project_id, case_id, reason);
            enqueue_with(&mut transaction, &notice).await?;
        }
        transaction.commit().await?;
        Ok::<_, JobError>(true)
    };
    let is_handed = handing
        .await
        .map_err(|e| format!("could not hand security case {case_id} to people: {e}"))?;
    if !is_handed {
        return Ok(false);
    }

    // Record the hand-off action row.
    let decided_at = by_user_id.map(|_| now);
    let steps = left.steps.iter().take(MAX_LEFT_STEPS);
    let step_keys: Vec<&str> = steps.map(|(key, _)| key.as_str()).collect();
    let evidence = (!step_keys.is_empty()).then(|| json!({ "stepKeys": step_keys }));
    let action_id = Uuid::new_v4();
    let recorded = sqlx::query(
        r#"INSERT INTO "SecurityCaseAiAction" (
               "_id", "createdAt", "updatedAt", "version",
               "projectId", "securityCaseId", "kind", "status", "reason",
               "handOffReason", "stepKey", "doneAt", "decidedByUserId", "decidedAt",
               "aiRunId", "evidence", "createdByActorType"
           )
           VALUES ($1, $2, $2, 1, $3, $4, 'HandToPeople', 'Done', 'HandedOff', $5, $8, $2, $6, $7,
                   $9, $10, 'System')"#,
    )
    .bind(action_id)
    .bind(now)
    .bind(project_id)
    .bind(case_id)
    .bind(reason)
    .bind(by_user_id)
    .bind(decided_at)
    .bind(HAND_OFF_STEP_KEY)
    .bind(left.run_id)
    .bind(evidence)
    .execute(pool)
    .await;
    match recorded {
        Ok(_) => {
            service
                .announce_insert("SecurityCaseAiAction", &[action_id])
                .await;
        }
        Err(error) => tracing::error!(
            %project_id,
            %case_id,
            reason,
            error = %error,
            "SecurityCaseHandOff: could not record HandToPeople action row"
        ),
    }

    let sentence = hand_off_sentence(reason).unwrap_or("A person now needs to work this case.");
    let markdown = FeedMarkdown::builder()
        .lit("🙋 **")
        .text(ai_name)
        .lit(" handed this case to people.** ")
        .text(sentence)
        .build()
        .into_string();
    let titles: Vec<MarkdownArg<'_>> = left
        .steps
        .iter()
        .map(|(_, title)| MarkdownArg::Text(title))
        .collect();
    let details = (!titles.is_empty()).then(|| {
        let titles = FeedMarkdown::bullet_list(&titles, None);
        FeedMarkdown::builder()
            .lit("Left for a person:\n\n")
            .markdown(&titles)
            .build()
            .into_string()
    });
    let actor = by_user_id.map(|u| u.to_string());
    create_security_case_feed_item(
        service,
        &SecurityCaseFeedItem {
            project_id: &project_id.to_string(),
            security_case_id: &case_id.to_string(),
            feed_info_in_markdown: &markdown,
            event_type: EVENT_AI_RESPONSE,
            more_information_in_markdown: details.as_deref(),
            display_color: Some(ORANGE_500),
            user_id: actor.as_deref(),
            posted_at: Some(now),
        },
    )
    .await;

    let hold_outcome = hand_off_hold_outcome(reason);
    let hold_actor = if reason == "TakenOver" {
        by_user_id
    } else {
        None
    };
    // Its end tells people of a case that was held, and why it was handed to them.
    end_hold(
        pool,
        service,
        project_id,
        case_id,
        hold_outcome,
        hold_actor,
        false,
        now,
    )
    .await;

    Ok(true)
}

/// Checks why OneUptime AI cannot work a security case of `project_id` right now
/// (`SecurityCaseResponse.getNotStartedReason`).
pub async fn get_not_started_reason(
    pool: &PgPool,
    service: &PgService,
    env: &EnvSource,
    project_llm: Option<&dyn ProjectLlm>,
    project_id: Uuid,
) -> Option<ResponseNotStartedCode> {
    let row = match sqlx::query(
        r#"SELECT "enableAi", "enableAutomaticSecurityCaseResponse",
                  "aiDailyTokenLimitReachedAt", "aiDailySpendLimitReachedAt"
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return Some(ResponseNotStartedCode::EligibilityCheckFailed),
        Err(error) => {
            tracing::error!(
                %project_id,
                error = %error,
                "SecurityCaseResponse: could not read project settings"
            );
            return Some(ResponseNotStartedCode::EligibilityCheckFailed);
        }
    };

    if row.try_get::<Option<bool>, _>("enableAi").ok().flatten() == Some(false) {
        return Some(ResponseNotStartedCode::AiDisabled);
    }

    if row
        .try_get::<Option<bool>, _>("enableAutomaticSecurityCaseResponse")
        .ok()
        .flatten()
        != Some(true)
    {
        return Some(ResponseNotStartedCode::ResponseDisabled);
    }

    if is_security_events_off(service, env).await {
        return Some(ResponseNotStartedCode::ProductOff);
    }

    if let Some(llm) = project_llm {
        match llm.automatic_work_blocker(project_id, None).await {
            Ok(Some("provider_missing")) => return Some(ResponseNotStartedCode::ProviderMissing),
            Ok(Some("insufficient_ai_balance")) => {
                return Some(ResponseNotStartedCode::InsufficientAiBalance);
            }
            Ok(Some("project_daily_limit_reached")) => {
                return Some(ResponseNotStartedCode::ProjectDailyLimitReached);
            }
            Ok(Some(_)) => return Some(ResponseNotStartedCode::EligibilityCheckFailed),
            Ok(None) => {}
            Err(error) => {
                tracing::error!(
                    %project_id,
                    error = %error,
                    "SecurityCaseResponse: could not check LLM provider or balance"
                );
                return Some(ResponseNotStartedCode::EligibilityCheckFailed);
            }
        }
    } else {
        let has_provider: bool = match sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "LlmProvider"
                   WHERE "deletedAt" IS NULL
                     AND ("projectId" = $1 OR COALESCE("isGlobalLlm", FALSE) = TRUE)
               )"#,
        )
        .bind(project_id)
        .fetch_one(pool)
        .await
        {
            Ok(exists) => exists,
            Err(error) => {
                tracing::error!(
                    %project_id,
                    error = %error,
                    "SecurityCaseResponse: could not check LlmProvider"
                );
                return Some(ResponseNotStartedCode::EligibilityCheckFailed);
            }
        };
        if !has_provider {
            return Some(ResponseNotStartedCode::ProviderMissing);
        }

        let now = Utc::now();
        let token_limit_at: Option<DateTime<Utc>> =
            row.try_get("aiDailyTokenLimitReachedAt").ok().flatten();
        let spend_limit_at: Option<DateTime<Utc>> =
            row.try_get("aiDailySpendLimitReachedAt").ok().flatten();
        if token_limit_at.is_some_and(|at| is_same_utc_day(at, now))
            || spend_limit_at.is_some_and(|at| is_same_utc_day(at, now))
        {
            return Some(ResponseNotStartedCode::ProjectDailyLimitReached);
        }
    }

    None
}

/// Checks what about the case itself stops a person's Respond with AI
/// (`SecurityCaseResponse.getCaseNotStartedReason`).
pub async fn get_case_not_started_reason(
    pool: &PgPool,
    project_id: Uuid,
    case_id: Uuid,
) -> Option<ResponseNotStartedCode> {
    let row = match sqlx::query(
        r#"SELECT "closedAt", "securityCaseStatusId", "securityCasePriorityId",
                  "aiVerdict", "aiTriagePromptInjectionSuspected", "aiResponseState"
           FROM "SecurityCase"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(case_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) | Err(_) => return Some(ResponseNotStartedCode::EligibilityCheckFailed),
    };

    if row
        .try_get::<Option<DateTime<Utc>>, _>("closedAt")
        .ok()
        .flatten()
        .is_some()
    {
        return Some(ResponseNotStartedCode::CaseClosed);
    }

    let response_state: Option<String> = row.try_get("aiResponseState").ok().flatten();
    if is_response_active(response_state.as_deref()) {
        return Some(ResponseNotStartedCode::AlreadyWorking);
    }

    if row
        .try_get::<Option<bool>, _>("aiTriagePromptInjectionSuspected")
        .ok()
        .flatten()
        == Some(true)
    {
        return Some(ResponseNotStartedCode::SteeringText);
    }

    let verdict: Option<String> = row
        .try_get::<Option<String>, _>("aiVerdict")
        .ok()
        .flatten()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty());
    let Some(verdict) = verdict else {
        return Some(ResponseNotStartedCode::NotTriaged);
    };
    if verdict == "Inconclusive" {
        return Some(ResponseNotStartedCode::Inconclusive);
    }

    let Ok(values) = CaseValues::read(pool, project_id).await else {
        return Some(ResponseNotStartedCode::EligibilityCheckFailed);
    };
    let status_id: Option<Uuid> = row.try_get("securityCaseStatusId").ok().flatten();
    if values.is_closed(status_id) {
        return Some(ResponseNotStartedCode::CaseClosed);
    }

    let priority_id: Option<Uuid> = row.try_get("securityCasePriorityId").ok().flatten();
    if values.is_at_highest_priority(priority_id) {
        return Some(ResponseNotStartedCode::HighestPriority);
    }

    None
}

/// What follows from a triage that keeps its read on the case
/// (`SecurityCaseResponse.startAfterTriage`): OneUptime AI works a case it read as Likely
/// Malicious where the project lets it, people are told why where it cannot, and a case whose data
/// held text written to steer an AI goes to people at once. A case held while OneUptime AI
/// responds first goes to them too when nothing comes of the read. Asked again, it does what is
/// not done yet.
///
/// # Errors
///
/// When the case could neither be taken up nor handed over right now.
pub(crate) async fn start_after_triage(
    req: &StartLookRequest<'_>,
    triage: &TriageToFollow,
) -> Result<(), String> {
    take_up_after_triage(req, triage).await?;
    let reviewed = review(
        req.pool,
        req.service,
        None,
        req.project_id,
        req.case_id,
        req.now,
    )
    .await;
    if let Err(error) = reviewed {
        tracing::error!(
            project_id = %req.project_id,
            case_id = %req.case_id,
            %error,
            "SecurityCaseAiHold: could not review the hold of a case after its triage; the next review does"
        );
    }
    Ok(())
}

async fn take_up_after_triage(
    req: &StartLookRequest<'_>,
    triage: &TriageToFollow,
) -> Result<(), String> {
    use ResponseNotStartedCode as Code;
    let StartLookRequest {
        pool,
        service,
        project_id,
        case_id,
        ai_name,
        now,
        ..
    } = *req;
    let reason = get_not_started_reason(pool, service, req.env, req.project_llm, project_id).await;
    // The project does not let OneUptime AI work cases: it has none of its own to hand over.
    if matches!(reason, Some(Code::ResponseDisabled | Code::AiDisabled)) {
        return Ok(());
    }
    let case = sqlx::query(
        r#"SELECT "groupingKey", "closedAt" IS NOT NULL AS "isClosed", "aiResponseState"
           FROM "SecurityCase"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(case_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| error.to_string())?;
    let Some(case) = case else {
        return Ok(());
    };
    let read = |error: sqlx::Error| error.to_string();
    let grouping_key: Option<String> = case.try_get("groupingKey").map_err(read)?;
    let state: Option<String> = case.try_get("aiResponseState").map_err(read)?;
    if case.try_get::<bool, _>("isClosed").map_err(read)?
        || grouping_key.is_some_and(|key| is_setup_test_grouping_key(&key))
    {
        return Ok(());
    }
    let hand_off = |reason| HandOffRequest {
        pool,
        service,
        project_id,
        case_id,
        reason,
        by_user_id: None,
        ai_name,
        now,
    };
    let is_for_people = if triage.is_steering_text_found {
        Some("SteeringText")
    } else if !triage.is_likely_malicious {
        return Ok(());
    } else {
        // It would work the case, but cannot.
        match reason {
            Some(Code::ProductOff) => Some("ProductOff"),
            Some(Code::ProviderMissing) => Some("NoLlmProvider"),
            Some(Code::InsufficientAiBalance | Code::ProjectDailyLimitReached) => {
                Some("OutOfCredits")
            }
            Some(code @ Code::EligibilityCheckFailed) => return Err(code.message().to_string()),
            _ => None,
        }
    };
    if let Some(reason) = is_for_people {
        return hand_to_people(&hand_off(reason)).await.map(|_| ());
    }
    if reason.is_some() || is_response_active(state.as_deref()) {
        return Ok(());
    }
    let has_looked: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "AIRun"
               WHERE "projectId" = $1 AND "runType" = 'SecurityCaseResponse'
                 AND "triggeredBySecurityCaseId" = $2 AND "createdAt" >= $3
           )"#,
    )
    .bind(project_id)
    .bind(case_id)
    .bind(triage.triaged_at)
    .fetch_one(pool)
    .await
    .map_err(read)?;
    if has_looked {
        return Ok(());
    }
    match start_look(req, true).await {
        Ok(_) => Ok(()),
        // It hands the case to people itself, but for one it could not.
        Err(Code::ProjectDailyLimitReached) => {
            let handed = hand_to_people(&hand_off("OutOfCredits")).await;
            handed.map(|_| ())
        }
        Err(code) => Err(format!("The first look was not started: {}", code.as_str())),
    }
}

/// Starts OneUptime AI response for a person pressing Respond with AI
/// (`SecurityCaseResponse.startForPerson`).
pub async fn start_for_person(req: &StartLookRequest<'_>) -> ResponseStartResult {
    if let Some(code) = get_not_started_reason(
        req.pool,
        req.service,
        req.env,
        req.project_llm,
        req.project_id,
    )
    .await
    {
        return ResponseStartResult::NotStarted { code };
    }
    if let Some(code) = get_case_not_started_reason(req.pool, req.project_id, req.case_id).await {
        return ResponseStartResult::NotStarted { code };
    }
    match start_look(req, true).await {
        Ok(Some(run_id)) => ResponseStartResult::Started { run_id },
        Ok(None) => ResponseStartResult::NotStarted {
            code: ResponseNotStartedCode::NotEnqueued,
        },
        Err(code) => ResponseStartResult::NotStarted { code },
    }
}

/// Queues one `SecurityCaseResponse` look at `case_id` under a PostgreSQL transaction advisory lock
/// (`SecurityCaseResponse.startLook`). Returns `Ok(Some(run_id))` when queued, `Ok(None)` when
/// skipped because a run is already active or Security Events is off, or `Err(code)` on gate refusal.
pub async fn start_look(
    req: &StartLookRequest<'_>,
    is_first_look: bool,
) -> Result<Option<Uuid>, ResponseNotStartedCode> {
    let StartLookRequest {
        pool,
        service,
        env,
        project_llm,
        project_id,
        case_id,
        ai_name,
        now,
    } = *req;
    if is_security_events_off(service, env).await {
        let hand_off = HandOffRequest {
            pool,
            service,
            project_id,
            case_id,
            reason: "ProductOff",
            by_user_id: None,
            ai_name,
            now,
        };
        if let Err(error) = stop_working(&hand_off, LeftToPeople::default()).await {
            tracing::warn!(
                %project_id,
                %case_id,
                %error,
                "SecurityCaseResponse: could not stop AI response for disabled SecurityEvents product"
            );
        }
        return Ok(None);
    }

    // Queue cost gates (`InvestigationQueue.enqueue`): autonomous daily budget & project limits.
    if let Some(llm) = project_llm {
        if let Some(skip) = llm.queueing_must_skip(project_id, None, None).await {
            let is_budget_or_limit =
                skip.code == "daily_budget_exhausted" || skip.code == "project_daily_limit_reached";
            if is_budget_or_limit {
                if let Err(error) = hand_to_people(&HandOffRequest {
                    pool,
                    service,
                    project_id,
                    case_id,
                    reason: "OutOfCredits",
                    by_user_id: None,
                    ai_name,
                    now,
                })
                .await
                {
                    tracing::warn!(
                        %project_id,
                        %case_id,
                        skip_code = %skip.code,
                        %error,
                        "SecurityCaseResponse: could not hand off case after AI budget/limit skip"
                    );
                }
            }
            return Err(if skip.code == "project_daily_limit_reached" {
                ResponseNotStartedCode::ProjectDailyLimitReached
            } else {
                ResponseNotStartedCode::NotEnqueued
            });
        }
    }

    let mut tx = pool.begin().await.map_err(|error| {
        tracing::error!(%project_id, %case_id, error = %error, "SecurityCaseResponse: could not start transaction");
        ResponseNotStartedCode::NotEnqueued
    })?;

    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(format!("SecurityCaseResponseStart:{case_id}"))
        .execute(&mut *tx)
        .await
        .map_err(|error| {
            tracing::error!(%project_id, %case_id, error = %error, "SecurityCaseResponse: could not lock case");
            ResponseNotStartedCode::NotEnqueued
        })?;

    let has_active: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "AIRun"
               WHERE "projectId" = $1
                 AND "runType" = 'SecurityCaseResponse'
                 AND "triggeredBySecurityCaseId" = $2
                 AND "status" IN ('Queued', 'Running')
                 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(project_id)
    .bind(case_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| {
        tracing::error!(%project_id, %case_id, error = %error, "SecurityCaseResponse: could not check active runs");
        ResponseNotStartedCode::NotEnqueued
    })?;

    if has_active {
        return Ok(None);
    }

    if is_first_look {
        let lease_until = now + Duration::minutes(LOOK_LEASE_MINUTES);
        sqlx::query(
            r#"UPDATE "SecurityCase"
               SET "aiResponseState" = 'Working',
                   "aiHandOffReason" = NULL,
                   "aiNextLookAt" = $1
               WHERE "_id" = $2 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
        )
        .bind(lease_until)
        .bind(case_id)
        .bind(project_id)
        .execute(&mut *tx)
        .await
        .map_err(|error| {
            tracing::error!(%project_id, %case_id, error = %error, "SecurityCaseResponse: could not mark case Working");
            ResponseNotStartedCode::NotEnqueued
        })?;
    }

    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "attemptCount", "handedBackCount", "codeFixRecommendation",
               "triggeredBySecurityCaseId", "createdByActorType"
           )
           VALUES ($1, 1, $2, 'SecurityCaseResponse', 'Queued', 0, 0, 'NotRecommended', $3,
                   'System')"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(case_id)
    .execute(&mut *tx)
    .await
    .map_err(|error| {
        tracing::error!(%project_id, %case_id, error = %error, "SecurityCaseResponse: could not insert queued AIRun");
        ResponseNotStartedCode::NotEnqueued
    })?;

    tx.commit().await.map_err(|error| {
        tracing::error!(%project_id, %case_id, error = %error, "SecurityCaseResponse: could not commit queued AIRun");
        ResponseNotStartedCode::NotEnqueued
    })?;

    let run = QueuedAiRun {
        id: run_id,
        project_id,
        run_type: "SecurityCaseResponse".to_string(),
        security_case_id: Some(case_id),
        ..QueuedAiRun::default()
    };
    if let Err(error) = send_to_workers(pool, &run).await {
        tracing::error!(
            %run_id,
            %project_id,
            %case_id,
            error = %error,
            "SecurityCaseResponse: could not send a look to the workers; the poller sends it again"
        );
    }

    Ok(Some(run_id))
}

/// What became of a case OneUptime AI was to stop working (`SecurityCaseProductOffStop`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stopped {
    /// People have it now.
    HandedOver,
    /// It is closed, so nothing was left to hand over.
    Finished,
    /// OneUptime AI was not at work on it.
    WasNotWorking,
}

/// Has OneUptime AI stop working a case for `reason`: it is handed to people with what is `left`,
/// or Finished when it is closed (`SecurityCaseResponseProductOff.stopCase`). What became of it.
pub(crate) async fn stop_working(
    req: &HandOffRequest<'_>,
    left: LeftToPeople<'_>,
) -> Result<Stopped, String> {
    let HandOffRequest {
        pool,
        project_id,
        case_id,
        now,
        ..
    } = *req;
    let row = sqlx::query(
        r#"SELECT "closedAt", "securityCaseStatusId", "aiResponseState"
           FROM "SecurityCase"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(case_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("could not read security case {case_id} to stop working it: {e}"))?;

    let Some(row) = row else {
        return Ok(Stopped::WasNotWorking);
    };
    let state: Option<String> = row.try_get("aiResponseState").ok().flatten();
    if !is_response_active(state.as_deref()) {
        return Ok(Stopped::WasNotWorking);
    }
    let closed_at: Option<DateTime<Utc>> = row.try_get("closedAt").ok().flatten();
    let status_id: Option<Uuid> = row.try_get("securityCaseStatusId").ok().flatten();
    let is_closed = closed_at.is_some()
        || CaseValues::read(pool, project_id)
            .await
            .is_ok_and(|values| values.is_closed(status_id));

    if is_closed {
        let finished = sqlx::query(
            r#"UPDATE "SecurityCase"
               SET "aiResponseState" = 'Finished',
                   "aiNextLookAt" = NULL,
                   "updatedAt" = $1,
                   "version" = "version" + 1
               WHERE "_id" = $2
                 AND "projectId" = $3
                 AND "aiResponseState" = ANY($4)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(now)
        .bind(case_id)
        .bind(project_id)
        .bind(&ACTIVE_AI_RESPONSE_STATES[..])
        .execute(pool)
        .await
        .map_err(|e| format!("could not mark closed case {case_id} Finished: {e}"))?;
        return Ok(if finished.rows_affected() > 0 {
            Stopped::Finished
        } else {
            Stopped::WasNotWorking
        });
    }

    Ok(if hand_to_people_leaving(req, left).await? {
        Stopped::HandedOver
    } else {
        Stopped::WasNotWorking
    })
}

/// Stops every active AI-worked case while Security Events is off on this server
/// (`SecurityCaseResponseProductOff.stopEveryCase`). Returns how many cases were stopped.
pub async fn stop_every_case(
    pool: &PgPool,
    service: &PgService,
    ai_name: &str,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId"
           FROM "SecurityCase"
           WHERE "aiNextLookAt" IS NOT NULL
             AND "aiResponseState" = ANY($1)
             AND "deletedAt" IS NULL
           ORDER BY "aiNextLookAt" ASC
           LIMIT $2"#,
    )
    .bind(&ACTIVE_AI_RESPONSE_STATES[..])
    .bind(STOP_EVERY_CASE_LIMIT)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("could not list active AI security cases for ProductOff stop: {e}"))?;

    let mut stopped = 0_u64;
    for row in rows {
        let Ok(case_id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let Ok(project_id) = row.try_get::<Uuid, _>("projectId") else {
            continue;
        };
        let hand_off = HandOffRequest {
            pool,
            service,
            project_id,
            case_id,
            reason: "ProductOff",
            by_user_id: None,
            ai_name,
            now,
        };
        match stop_working(&hand_off, LeftToPeople::default()).await {
            Ok(Stopped::HandedOver | Stopped::Finished) => stopped += 1,
            Ok(Stopped::WasNotWorking) => {}
            Err(error) => {
                tracing::error!(
                    %project_id,
                    %case_id,
                    error = %error,
                    "SecurityCaseResponseProductOff: could not stop AI response on case"
                );
                one_failed("security cases", &error);
            }
        }
    }
    Ok(stopped)
}

/// Every-minute worker job (`SecurityCases:WorkCasesWithAi`, `SecurityCaseResponse.startDueLooks`):
/// - When `ProductKey::SecurityEvents` is off on this server, hands every active AI-worked case
///   to people with `ProductOff` (or marks closed ones `Finished`) and starts no new looks.
/// - Otherwise leases up to 50 due cases (`aiNextLookAt <= now` and `aiResponseState` in
///   `Working`/`WaitingForPeople`) via atomic CAS and starts a `SecurityCaseResponse` look on each.
pub async fn start_due_looks(
    pool: &PgPool,
    service: &PgService,
    env: &EnvSource,
    project_llm: Option<&dyn ProjectLlm>,
    ai_name: &str,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    if is_security_events_off(service, env).await {
        let _ = stop_every_case(pool, service, ai_name, now).await?;
        return Ok(0);
    }

    let due = sqlx::query(
        r#"SELECT "_id", "projectId", "aiNextLookAt"
           FROM "SecurityCase"
           WHERE "aiNextLookAt" <= $1
             AND "aiResponseState" = ANY($2)
             AND "deletedAt" IS NULL
           ORDER BY "aiNextLookAt" ASC
           LIMIT $3"#,
    )
    .bind(now)
    .bind(&ACTIVE_AI_RESPONSE_STATES[..])
    .bind(DUE_LOOKS_PER_TICK)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("could not read due security cases for AI response: {e}"))?;

    let lease_until = now + Duration::minutes(LOOK_LEASE_MINUTES);
    let mut started = 0_u64;

    for row in due {
        let Ok(case_id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let Ok(project_id) = row.try_get::<Uuid, _>("projectId") else {
            continue;
        };
        let Ok(Some(prev_next_look)) = row.try_get::<Option<DateTime<Utc>>, _>("aiNextLookAt")
        else {
            continue;
        };

        // CAS lease so concurrent ticks never start the same case twice.
        let leased = match sqlx::query(
            r#"UPDATE "SecurityCase"
               SET "aiNextLookAt" = $1
               WHERE "_id" = $2
                 AND "projectId" = $3
                 AND "aiNextLookAt" = $4
                 AND "aiResponseState" = ANY($5)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(lease_until)
        .bind(case_id)
        .bind(project_id)
        .bind(prev_next_look)
        .bind(&ACTIVE_AI_RESPONSE_STATES[..])
        .execute(pool)
        .await
        {
            Ok(res) => res.rows_affected() == 1,
            Err(error) => {
                tracing::error!(
                    %project_id,
                    %case_id,
                    error = %error,
                    "SecurityCaseResponse: could not lease due security case"
                );
                one_failed("security cases", &error);
                continue;
            }
        };
        if !leased {
            continue;
        }

        // A look that failed was tried again as every run is. One that failed for good says
        // OneUptime AI cannot go on: people get the case, and no further look follows.
        let hand_off = HandOffRequest {
            pool,
            service,
            project_id,
            case_id,
            reason: "CannotTell",
            by_user_id: None,
            ai_name,
            now,
        };
        match did_last_look_fail(pool, project_id, case_id).await {
            Ok(false) => {}
            Ok(true) => {
                if let Err(error) = stop_working(&hand_off, LeftToPeople::default()).await {
                    tracing::error!(%project_id, %case_id, %error, "SecurityCaseResponse: could not hand over a case whose look failed; the next tick tries again");
                    one_failed("security cases", &error);
                }
                continue;
            }
            Err(error) => {
                tracing::error!(%project_id, %case_id, %error, "SecurityCaseResponse: could not read how the last look at a case went; the next tick tries again");
                one_failed("security cases", &error);
                continue;
            }
        }

        match start_look(
            &StartLookRequest {
                pool,
                service,
                env,
                project_llm,
                project_id,
                case_id,
                ai_name,
                now,
            },
            false,
        )
        .await
        {
            Ok(Some(_)) => started += 1,
            Ok(None) => {}
            Err(reason) => {
                tracing::debug!(
                    project_id = %project_id,
                    security_case_id = %case_id,
                    reason = ?reason,
                    "skipped scheduled security case AI look"
                );
            }
        }
    }

    Ok(started)
}

/// Whether OneUptime AI's last look at a case ended without coming to anything: it failed as often
/// as it may, or its server stopped answering.
async fn did_last_look_fail(
    pool: &PgPool,
    project_id: Uuid,
    case_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let status: Option<String> = sqlx::query_scalar(
        r#"SELECT "status"
           FROM "AIRun"
           WHERE "projectId" = $1
             AND "runType" = 'SecurityCaseResponse'
             AND "triggeredBySecurityCaseId" = $2
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(case_id)
    .fetch_optional(pool)
    .await?;
    Ok(status.is_some_and(|status| matches!(status.as_str(), "Error" | "Stale")))
}

// ---------- Decisions on waiting AI actions (approve / decline) ----------

/// Reads an AI action row on `case_id` that is currently waiting on the card (`status = 'Asked'`
/// and no `securityPlaybookRunId`), matching `SecurityCaseResponseDecisions.readAskedAction`.
pub async fn read_asked_action(
    pool: &PgPool,
    project_id: Uuid,
    case_id: Uuid,
    action_id: Uuid,
) -> Result<AskedAiAction, AiActionError> {
    let row = sqlx::query(
        r#"SELECT "_id", "kind", "status", "stepKey", "target",
                  "evidence", "detectionRuleId", "securityPlaybookRunId"
           FROM "SecurityCaseAiAction"
           WHERE "_id" = $1
             AND "projectId" = $2
             AND "securityCaseId" = $3
             AND "deletedAt" IS NULL"#,
    )
    .bind(action_id)
    .bind(project_id)
    .bind(case_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| AiActionError::Internal(format!("could not read AI action: {e}")))?;

    let Some(row) = row else {
        return Err(AiActionError::NotFound(ACTION_NOT_FOUND_MESSAGE.to_owned()));
    };

    let status: String = row
        .try_get::<Option<String>, _>("status")
        .ok()
        .flatten()
        .unwrap_or_default();
    let playbook_run_id: Option<Uuid> = row.try_get("securityPlaybookRunId").ok().flatten();
    if status != "Asked" || playbook_run_id.is_some() {
        return Err(AiActionError::BadData(
            ACTION_NOT_WAITING_MESSAGE.to_owned(),
        ));
    }

    Ok(AskedAiAction {
        id: action_id,
        kind: row
            .try_get::<Option<String>, _>("kind")
            .ok()
            .flatten()
            .unwrap_or_default(),
        step_key: row
            .try_get::<Option<String>, _>("stepKey")
            .ok()
            .flatten()
            .filter(|s| !s.is_empty()),
        target: row
            .try_get::<Option<String>, _>("target")
            .ok()
            .flatten()
            .filter(|s| !s.is_empty()),
        detection_rule_id: row.try_get("detectionRuleId").ok().flatten(),
        evidence: row.try_get("evidence").ok().flatten(),
    })
}

/// Fills `{{key}}` placeholders in an English step template from `values` (matching Node's
/// `ENGLISH.translateTemplate(evidence.step.template, evidence.step.values)`).
fn render_step_template(template: &str, values: Option<&Map<String, Value>>) -> String {
    let mut rendered = template.to_owned();
    if let Some(map) = values {
        for (k, v) in map {
            if let Some(text) = v.as_str() {
                rendered = rendered.replace(&format!("{{{{{k}}}}}"), text);
            }
        }
    }
    rendered
}

fn step_title_from_evidence(evidence: Option<&Value>, step_key: &str) -> String {
    if let Some(step) = evidence
        .and_then(|e| e.get("step"))
        .and_then(Value::as_object)
    {
        if let Some(rule_text) = step
            .get("ruleText")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return rule_text.to_owned();
        }
        if let Some(template) = step
            .get("template")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return render_step_template(template, step.get("values").and_then(Value::as_object));
        }
    }
    if step_key.is_empty() {
        "a step".to_owned()
    } else {
        step_key.to_owned()
    }
}

/// Approves a waiting AI action (`TakeCase`, `MarkStepDone`, or `OfferRuleException`),
/// matching `SecurityCaseResponseDecisions.approve`.
pub async fn approve_action(
    decision: &AiActionDecision<'_>,
    caller_props: &InteractionProps,
) -> Result<(), AiActionError> {
    let AiActionDecision {
        pool,
        service,
        project_id,
        case_id,
        action,
        decided_by_user_id,
        ai_name,
        now,
    } = *decision;
    if action.kind == "OfferRuleException" {
        return accept_rule_exception(decision, caller_props).await;
    }

    if action.kind != "TakeCase" && action.kind != "MarkStepDone" {
        return Err(AiActionError::BadData(
            ACTION_NOT_WAITING_MESSAGE.to_owned(),
        ));
    }

    claim_action_doing(pool, action.id).await?;

    match action.kind.as_str() {
        "TakeCase" => {
            sqlx::query(
                r#"UPDATE "SecurityCase"
                   SET "aiTookCaseAt" = COALESCE("aiTookCaseAt", $1),
                       "aiResponseState" = 'Working'
                   WHERE "_id" = $2 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
            )
            .bind(now)
            .bind(case_id)
            .bind(project_id)
            .execute(pool)
            .await
            .map_err(|e| {
                AiActionError::Internal(format!("could not mark case taken by AI: {e}"))
            })?;

            let markdown = FeedMarkdown::builder()
                .lit("🤖 **")
                .text(ai_name)
                .lit(" took this case.** It works the case within what your project lets it do on its own, and asks a person for the rest.")
                .build()
                .into_string();
            create_security_case_feed_item(
                service,
                &SecurityCaseFeedItem {
                    project_id: &project_id.to_string(),
                    security_case_id: &case_id.to_string(),
                    feed_info_in_markdown: &markdown,
                    event_type: EVENT_AI_RESPONSE,
                    more_information_in_markdown: None,
                    display_color: Some(INDIGO_500),
                    user_id: None,
                    posted_at: Some(now),
                },
            )
            .await;
        }
        "MarkStepDone" => {
            let step_key = action.step_key.as_deref().unwrap_or_default();
            let step_title = step_title_from_evidence(action.evidence.as_ref(), step_key);
            tick_response_step(service, pool, project_id, case_id, step_key, &step_title).await?;

            let markdown = FeedMarkdown::builder()
                .lit("🤖 **")
                .text(ai_name)
                .lit(" marked a step done:** ")
                .text(&step_title)
                .build()
                .into_string();
            create_security_case_feed_item(
                service,
                &SecurityCaseFeedItem {
                    project_id: &project_id.to_string(),
                    security_case_id: &case_id.to_string(),
                    feed_info_in_markdown: &markdown,
                    event_type: EVENT_AI_RESPONSE,
                    more_information_in_markdown: None,
                    display_color: Some(INDIGO_500),
                    user_id: None,
                    posted_at: Some(now),
                },
            )
            .await;
        }
        _ => {}
    }

    mark_action_done(pool, action.id, decided_by_user_id, now).await?;
    nudge_ai_look_now(pool, project_id, case_id, now).await;
    Ok(())
}

async fn accept_rule_exception(
    decision: &AiActionDecision<'_>,
    caller_props: &InteractionProps,
) -> Result<(), AiActionError> {
    let AiActionDecision {
        pool,
        service,
        project_id,
        case_id,
        action,
        decided_by_user_id,
        ai_name,
        now,
    } = *decision;
    let entity = action
        .evidence
        .as_ref()
        .and_then(|e| e.get("entity"))
        .and_then(Value::as_object);
    let entity_type = entity
        .and_then(|e| e.get("type"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let value = entity
        .and_then(|e| e.get("value"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            action
                .target
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });

    let (Some(rule_id), Some(entity_type), Some(value)) =
        (action.detection_rule_id, entity_type, value)
    else {
        return Err(AiActionError::BadData(
            EXCEPTION_MISSING_VALUE_MESSAGE.to_owned(),
        ));
    };

    let case_row = sqlx::query(
        r#"SELECT "caseNumberWithPrefix", "verdict"
           FROM "SecurityCase"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(case_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| AiActionError::Internal(format!("could not read security case: {e}")))?;

    let case_number = case_row
        .as_ref()
        .and_then(|r| {
            r.try_get::<Option<String>, _>("caseNumberWithPrefix")
                .ok()
                .flatten()
        })
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "the case".to_owned());
    let verdict = case_row
        .as_ref()
        .and_then(|r| r.try_get::<Option<String>, _>("verdict").ok().flatten())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "a false positive".to_owned());

    claim_action_doing(pool, action.id).await?;

    let exc_table =
        table("DetectionRuleException").map_err(|e| AiActionError::Internal(e.to_string()))?;
    let mut data = Map::new();
    data.insert("projectId".to_owned(), json!(project_id.to_string()));
    data.insert("detectionRuleId".to_owned(), json!(rule_id.to_string()));
    data.insert("kind".to_owned(), json!("Entity"));
    data.insert("entityType".to_owned(), json!(entity_type));
    data.insert("value".to_owned(), json!(value));
    data.insert(
        "reason".to_owned(),
        json!(format!(
            "Offered by {ai_name}: {case_number} closed as {verdict}."
        )),
    );

    if let Err(err) = service
        .create(exc_table, data, caller_props, Vec::new())
        .await
    {
        // Not created: restore the offer to `Asked` so the person can try again or fix permissions.
        if let Err(rollback_error) = sqlx::query(
            r#"UPDATE "SecurityCaseAiAction"
               SET "status" = 'Asked', "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $1 AND "status" = 'Doing'"#,
        )
        .bind(action.id)
        .execute(pool)
        .await
        {
            tracing::error!(
                action_id = %action.id,
                %project_id,
                %case_id,
                error = %rollback_error,
                "SecurityCaseAiAction: could not restore offer status from Doing back to Asked"
            );
        }
        return Err(match err {
            DbError::NotAuthorized(msg) => AiActionError::NotAuthorized(msg),
            DbError::BadData(msg) => AiActionError::BadData(msg),
            DbError::NotFound(msg) => AiActionError::NotFound(msg),
            other => AiActionError::Internal(other.to_string()),
        });
    }

    mark_action_done(pool, action.id, decided_by_user_id, now).await
}

async fn claim_action_doing(pool: &PgPool, action_id: Uuid) -> Result<(), AiActionError> {
    let updated = sqlx::query(
        r#"UPDATE "SecurityCaseAiAction"
           SET "status" = 'Doing', "updatedAt" = NOW(), "version" = "version" + 1
           WHERE "_id" = $1 AND "status" = 'Asked' AND "deletedAt" IS NULL"#,
    )
    .bind(action_id)
    .execute(pool)
    .await
    .map_err(|e| AiActionError::Internal(format!("could not claim AI action: {e}")))?;
    if updated.rows_affected() == 0 {
        return Err(AiActionError::BadData(
            ACTION_NOT_WAITING_MESSAGE.to_owned(),
        ));
    }
    Ok(())
}

async fn mark_action_done(
    pool: &PgPool,
    action_id: Uuid,
    decided_by_user_id: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<(), AiActionError> {
    sqlx::query(
        r#"UPDATE "SecurityCaseAiAction"
           SET "status" = 'Done',
               "reason" = 'Approved',
               "doneAt" = $2,
               "decidedAt" = $2,
               "decidedByUserId" = COALESCE($3, "decidedByUserId"),
               "updatedAt" = $2,
               "version" = "version" + 1
           WHERE "_id" = $1"#,
    )
    .bind(action_id)
    .bind(now)
    .bind(decided_by_user_id)
    .execute(pool)
    .await
    .map_err(|e| AiActionError::Internal(format!("could not complete AI action: {e}")))?;
    Ok(())
}

pub(crate) async fn tick_response_step(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    case_id: Uuid,
    step_key: &str,
    step_title: &str,
) -> Result<(), AiActionError> {
    let existing = sqlx::query(
        r#"SELECT "_id", "isDone"
           FROM "SecurityCaseTask"
           WHERE "projectId" = $1
             AND "securityCaseId" = $2
             AND "responseStepKey" = $3
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(case_id)
    .bind(step_key)
    .fetch_optional(pool)
    .await
    .map_err(|e| AiActionError::Internal(format!("could not read security case task: {e}")))?;

    let task_table =
        table("SecurityCaseTask").map_err(|e| AiActionError::Internal(e.to_string()))?;
    if let Some(row) = existing {
        let task_id: Uuid = row
            .try_get("_id")
            .map_err(|e| AiActionError::Internal(e.to_string()))?;
        let is_done: bool = row
            .try_get::<Option<bool>, _>("isDone")
            .ok()
            .flatten()
            .unwrap_or(false);
        if !is_done {
            let mut data = Map::new();
            data.insert("isDone".to_owned(), Value::Bool(true));
            service
                .update_by(
                    task_table,
                    UpdateBy::by_id(task_id, data, InteractionProps::root()),
                )
                .await
                .map_err(|e| AiActionError::Internal(format!("could not tick task: {e}")))?;
        }
        return Ok(());
    }

    let trimmed_title: String = step_title.chars().take(500).collect();
    let title = if trimmed_title.is_empty() {
        step_key.to_owned()
    } else {
        trimmed_title
    };
    let mut data = Map::new();
    data.insert("projectId".to_owned(), json!(project_id.to_string()));
    data.insert("securityCaseId".to_owned(), json!(case_id.to_string()));
    data.insert("title".to_owned(), json!(title));
    data.insert("responseStepKey".to_owned(), json!(step_key));
    data.insert("isDone".to_owned(), Value::Bool(true));
    service
        .create(task_table, data, &InteractionProps::root(), Vec::new())
        .await
        .map_err(|e| AiActionError::Internal(format!("could not create task for step: {e}")))?;
    Ok(())
}

/// Declines a waiting AI action (`SecurityCaseResponseDecisions.decline`):
/// - Atomic CAS `Asked -> Declined` (`reason = 'DeclinedByPerson'`, `decidedAt`, `decidedByUserId`)
/// - For `OfferRuleException`: returns immediately
/// - Otherwise writes `AiResponse` feed line `"🤖 A person turned down what {aiName} asked."`
///   and calls `nudge_ai_look_now`.
pub async fn decline_action(decision: &AiActionDecision<'_>) -> Result<(), AiActionError> {
    let AiActionDecision {
        pool,
        service,
        project_id,
        case_id,
        action,
        decided_by_user_id,
        ai_name,
        now,
    } = *decision;
    let updated = sqlx::query(
        r#"UPDATE "SecurityCaseAiAction"
           SET "status" = 'Declined',
               "reason" = 'DeclinedByPerson',
               "decidedAt" = $2,
               "decidedByUserId" = COALESCE($3, "decidedByUserId"),
               "updatedAt" = $2,
               "version" = "version" + 1
           WHERE "_id" = $1 AND "status" = 'Asked' AND "deletedAt" IS NULL"#,
    )
    .bind(action.id)
    .bind(now)
    .bind(decided_by_user_id)
    .execute(pool)
    .await
    .map_err(|e| AiActionError::Internal(format!("could not decline AI action: {e}")))?;

    if updated.rows_affected() == 0 {
        return Err(AiActionError::BadData(
            ACTION_NOT_WAITING_MESSAGE.to_owned(),
        ));
    }

    if action.kind == "OfferRuleException" {
        return Ok(());
    }

    let markdown = FeedMarkdown::builder()
        .lit("🤖 A person turned down what ")
        .text(ai_name)
        .lit(" asked.")
        .build()
        .into_string();
    create_security_case_feed_item(
        service,
        &SecurityCaseFeedItem {
            project_id: &project_id.to_string(),
            security_case_id: &case_id.to_string(),
            feed_info_in_markdown: &markdown,
            event_type: EVENT_AI_RESPONSE,
            more_information_in_markdown: None,
            display_color: Some(INDIGO_500),
            user_id: None,
            posted_at: Some(now),
        },
    )
    .await;

    nudge_ai_look_now(pool, project_id, case_id, now).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_not_started_messages_match_node() {
        assert_eq!(
            ResponseNotStartedCode::AiDisabled.message(),
            "AI is turned off for this project. Turn it on in Project Settings → AI → AI Features."
        );
        assert_eq!(
            ResponseNotStartedCode::ResponseDisabled.message(),
            "OneUptime AI does not work security cases in this project. Turn it on in Security Events → AI → Settings."
        );
        assert_eq!(
            ResponseNotStartedCode::ProductOff.message(),
            "Security Events is switched off on this server. A server admin can switch it on in Admin Dashboard > Settings > Products."
        );
        assert_eq!(
            ResponseNotStartedCode::SteeringText.message(),
            "Some of this case's data reads like instructions to an AI, so OneUptime AI leaves it to a person."
        );
        assert_eq!(
            ResponseNotStartedCode::HighestPriority.message(),
            "This case is at your highest priority, so a person works it."
        );
    }

    #[test]
    fn step_title_from_evidence_prefers_rule_text_then_template() {
        let with_rule = json!({ "step": { "ruleText": "Check firewall rule" } });
        assert_eq!(
            step_title_from_evidence(Some(&with_rule), "contain:block-ip:1.2.3.4"),
            "Check firewall rule"
        );
        let with_template = json!({
            "step": {
                "template": "Block {{address}} on edge",
                "values": { "address": "203.0.113.5" }
            }
        });
        assert_eq!(
            step_title_from_evidence(Some(&with_template), "contain:block-ip:203.0.113.5"),
            "Block 203.0.113.5 on edge"
        );
    }
}

#[cfg(test)]
#[path = "security_case_ai_response_tests.rs"]
mod security_case_ai_response_tests;
