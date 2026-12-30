//! What a project's AI has used today, against its own daily limits and its lanes' autonomous
//! budgets, as Node's `AIService` reads it: from the day's running counters in Valkey
//! ([`AiDailyUsageCounter`]), which sum the AI Logs at most once a minute, or from the AI Logs
//! themselves without Valkey.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use uuid::Uuid;

use crate::daily_limits::{
    day_start, get_limits, get_reached_limit, has_limit, next_reset, reached_sentence, to_en_us,
    who_can_change_sentence, ProjectAiDailyLimit, ProjectAiDailyLimitValues, ProjectAiDailyUsage,
};
use crate::daily_usage::AiDailyUsageCounter;
use crate::governance::{
    AiDailyUsageLane, AUTONOMOUS_AI_FEATURES, LEGACY_ALERT_LANE_FEATURES,
    LEGACY_INCIDENT_LANE_FEATURES,
};
use crate::store::{
    provider_for_project, tokens_used_by_model_since, AiLogStore, LlmProviderRecord,
    LlmProviderStore, ProjectAiRow, ProjectAiStore, TokensUsedQuery,
};
use crate::tokens::count_all;

/// Asking about an incident and an alert at once (`assertSingleSubject`).
pub const BOTH_SUBJECTS_MESSAGE: &str =
    "An AI request cannot belong to both an incident and an alert.";

/// What the project's AI has used today, for Settings → AI to show (`POST /ai/daily-usage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectDailyUsageReport {
    /// The project's daily limits.
    pub limits: ProjectAiDailyLimitValues,
    /// What it used today.
    pub usage: ProjectAiDailyUsage,
    /// The limit it reached, if any: a spend limit reached stops every billed call.
    pub reached_limit: Option<ProjectAiDailyLimit>,
    /// When the day began (UTC midnight).
    pub day_started_at: DateTime<Utc>,
    /// When the limits reset.
    pub resets_at: DateTime<Utc>,
}

/// Where a project stands against its daily limits for one piece of AI work
/// (`ProjectAiDailyLimitStatus`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectAiDailyLimitStatus {
    /// The project's daily limits.
    pub limits: ProjectAiDailyLimitValues,
    /// The limit the work would pass, if any.
    pub reached_limit: Option<ProjectAiDailyLimit>,
    /// Today's usage; read only when a limit applies to the work.
    pub usage: ProjectAiDailyUsage,
    /// Whether the spend limit applies: the work is billed to the AI credits.
    pub is_spend_counted: bool,
    /// When the limits reset.
    pub resets_at: DateTime<Utc>,
    /// When the reached limit last stopped the project's AI, as its row says.
    pub last_reached_at: Option<DateTime<Utc>>,
}

/// The one sentence saying the project's own daily AI limit stopped some AI work
/// (`getProjectDailyLimitMessage`): which limit and how much of it was used, when AI starts
/// again, and who can change the limit, and where. It is said to whoever asked, who may not be
/// one of the people who can, so it names them.
pub fn project_daily_limit_message(status: &ProjectAiDailyLimitStatus) -> String {
    format!(
        "{} OneUptime AI starts again at midnight UTC. {}",
        reached_sentence(status.reached_limit, &status.limits, &status.usage),
        who_can_change_sentence()
    )
}

/// Whether a lane's daily autonomous token budget is used up (`AutonomousBudgetStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutonomousBudgetStatus {
    /// Whether it is.
    pub exhausted: bool,
    /// The lane's limit; `None` is no limit.
    pub limit_in_tokens: Option<i64>,
    /// The lane's tokens today, counted.
    pub used_tokens_today: u64,
}

/// Which records' automatic AI work a lane's daily token limit stops (`RecordAiTokenLimitKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordAiTokenLimitKind {
    /// Incidents' (the Daily Incident AI Token Limit).
    Incident,
    /// Alerts' (the Daily Alert AI Token Limit).
    Alert,
}

/// Why a lane's automatic AI work stopped, as its run's error and its AI Log say it
/// (`getRecordAiTokenLimitRunError`): a limit of 0 or less pauses the work until someone raises
/// it; one that today's work used up says how much, and lifts at midnight UTC. The run's
/// failure is read back from these words.
pub fn record_ai_token_limit_run_error(
    kind: RecordAiTokenLimitKind,
    status: &AutonomousBudgetStatus,
) -> String {
    let (records, limit_name, location) = match kind {
        RecordAiTokenLimitKind::Incident => (
            "incidents",
            "Daily Incident AI Token Limit",
            "Incidents → AI → Settings → More settings",
        ),
        RecordAiTokenLimitKind::Alert => (
            "alerts",
            "Daily Alert AI Token Limit",
            "Alerts → AI → Settings → More settings",
        ),
    };
    match status.limit_in_tokens {
        Some(limit) if limit <= 0 => format!(
            "The {limit_name} is set to 0, which pauses automatic AI work for {records}. Raise it above 0 under {location}, or clear it, then try again."
        ),
        limit => format!(
            "Automatic AI work for {records} used {} of its {limit_name} of {} tokens today. Raise or clear it under {location}, or wait until midnight UTC, when it resets. Then try again.",
            to_en_us(status.used_tokens_today),
            to_en_us(limit.and_then(|limit| u64::try_from(limit).ok()).unwrap_or(0)),
        ),
    }
}

/// What a limit check's caller already read (Node's optional arguments): `None` is not read
/// yet, `Some(None)` read and not there.
#[derive(Debug, Clone, Copy, Default)]
pub struct AlreadyRead<'a> {
    /// The project's row.
    pub project: Option<Option<&'a ProjectAiRow>>,
    /// Whether the work is billed to the project's AI credits.
    pub is_billed: Option<bool>,
    /// The provider the work would use.
    pub llm_provider: Option<Option<&'a LlmProviderRecord>>,
}

/// Whether a call on `provider` is billed to the project's AI credits (`shouldBill`): billing
/// is on, and the provider is a global one with a per-token cost.
pub fn is_billed_on(provider: Option<&LlmProviderRecord>, is_billing_enabled: bool) -> bool {
    is_billing_enabled
        && provider.is_some_and(|provider| {
            provider.is_global_llm && provider.cost_per_million_tokens_in_usd_cents.unwrap_or(0) > 0
        })
}

/// A project's AI usage and limits (the reads of `AIService`).
#[derive(Debug, Clone)]
pub struct AiUsage {
    projects: Arc<dyn ProjectAiStore>,
    providers: Arc<dyn LlmProviderStore>,
    logs: Arc<dyn AiLogStore>,
    counter: AiDailyUsageCounter,
    is_billing_enabled: bool,
}

impl AiUsage {
    /// Usage over these stores and counters; `is_billing_enabled` is the server's
    /// `BILLING_ENABLED`.
    pub fn new(
        projects: Arc<dyn ProjectAiStore>,
        providers: Arc<dyn LlmProviderStore>,
        logs: Arc<dyn AiLogStore>,
        counter: AiDailyUsageCounter,
        is_billing_enabled: bool,
    ) -> Self {
        Self {
            projects,
            providers,
            logs,
            counter,
            is_billing_enabled,
        }
    }

    /// Whether AI is billed where this server runs.
    pub fn is_billing_enabled(&self) -> bool {
        self.is_billing_enabled
    }

    /// The day's running counters.
    pub fn counter(&self) -> &AiDailyUsageCounter {
        &self.counter
    }

    /// What the project's AI used today, against its limits (`getProjectDailyUsage`): counted
    /// whether or not a limit is set, spend only where AI is billed. Read from the AI Logs, as
    /// Node reads it for the page.
    pub async fn project_daily_usage(
        &self,
        project_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<ProjectDailyUsageReport, DbError> {
        let day_started_at = day_start(now);
        let read = tokio::try_join!(
            self.projects.project_ai_row(project_id),
            self.logs
                .project_usage_by_model_since(project_id, day_started_at)
        );
        let (project, used) = read?;
        let limits = self.limits_of(project.as_ref());
        let usage = ProjectAiDailyUsage {
            used_tokens_today: count_all(&used.by_model),
            spent_today_in_usd_cents: if self.is_billing_enabled {
                used.billed_cost_in_usd_cents
            } else {
                0
            },
        };
        Ok(ProjectDailyUsageReport {
            reached_limit: get_reached_limit(&limits, &usage, true),
            limits,
            usage,
            day_started_at,
            resets_at: next_reset(now),
        })
    }

    fn limits_of(&self, project: Option<&ProjectAiRow>) -> ProjectAiDailyLimitValues {
        get_limits(
            project.and_then(|project| project.ai_daily_token_limit),
            project.and_then(|project| project.ai_daily_spend_limit_in_usd),
            self.is_billing_enabled,
        )
    }

    /// Whether AI work in the project is billed to its AI credits (`isProjectAiBilled`), on
    /// `llm_provider` when the caller resolved it, else on the provider the project uses.
    pub async fn is_project_ai_billed(
        &self,
        project_id: Uuid,
        llm_provider: Option<Option<&LlmProviderRecord>>,
    ) -> Result<bool, DbError> {
        if !self.is_billing_enabled {
            return Ok(false);
        }
        Ok(match llm_provider {
            Some(provider) => is_billed_on(provider, true),
            None => is_billed_on(
                provider_for_project(self.providers.as_ref(), project_id)
                    .await?
                    .as_ref(),
                true,
            ),
        })
    }

    /// Where the project stands against its own daily limits for one piece of AI work
    /// (`getProjectDailyLimitStatus`). Costs nothing without a limit; today's usage is read only
    /// when a limit applies to the work, and a spend limit applies only to billed work.
    pub async fn project_daily_limit_status(
        &self,
        project_id: Uuid,
        already: AlreadyRead<'_>,
        now: DateTime<Utc>,
    ) -> Result<ProjectAiDailyLimitStatus, DbError> {
        let read;
        let project = match already.project {
            Some(project) => project,
            None => {
                read = self.projects.project_ai_row(project_id).await?;
                read.as_ref()
            }
        };
        let limits = self.limits_of(project);
        let mut status = ProjectAiDailyLimitStatus {
            limits,
            reached_limit: None,
            usage: ProjectAiDailyUsage::default(),
            is_spend_counted: false,
            resets_at: next_reset(now),
            last_reached_at: None,
        };
        if !has_limit(&limits) {
            return Ok(status);
        }
        status.is_spend_counted = limits.spend_limit_in_usd.is_some()
            && match already.is_billed {
                Some(is_billed) => is_billed,
                None => {
                    self.is_project_ai_billed(project_id, already.llm_provider)
                        .await?
                }
            };
        if limits.token_limit.is_none() && !status.is_spend_counted {
            return Ok(status);
        }
        let (used_tokens_today, spent_today_in_usd_cents) =
            self.project_usage_today(project_id, now).await?;
        status.usage = ProjectAiDailyUsage {
            used_tokens_today,
            spent_today_in_usd_cents,
        };
        status.reached_limit = get_reached_limit(&limits, &status.usage, status.is_spend_counted);
        status.last_reached_at = match (status.reached_limit, project) {
            (Some(ProjectAiDailyLimit::Tokens), Some(project)) => {
                project.ai_daily_token_limit_reached_at
            }
            (Some(ProjectAiDailyLimit::Spend), Some(project)) => {
                project.ai_daily_spend_limit_reached_at
            }
            _ => None,
        };
        Ok(status)
    }

    /// Today's counted tokens and billed cents of the project (`getProjectUsageToday`).
    async fn project_usage_today(
        &self,
        project_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<(u64, i64), DbError> {
        let since = day_start(now);
        let logs = Arc::clone(&self.logs);
        let sum = move || async move { logs.project_usage_by_model_since(project_id, since).await };
        if let Some(counted) = self.counter.read_project_day(project_id, now, sum).await? {
            return Ok(counted);
        }
        let used = self
            .logs
            .project_usage_by_model_since(project_id, since)
            .await?;
        Ok((count_all(&used.by_model), used.billed_cost_in_usd_cents))
    }

    /// Whether the lane of `incident_id` or `alert_id` has used its daily autonomous token
    /// allowance (`getAutonomousDailyBudgetStatus`): work about neither has no such limit; a
    /// limit of 0 or less pauses the lane.
    pub async fn autonomous_daily_budget_status(
        &self,
        project_id: Uuid,
        incident_id: Option<Uuid>,
        alert_id: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<AutonomousBudgetStatus, DbError> {
        let no_limit = AutonomousBudgetStatus {
            exhausted: false,
            limit_in_tokens: None,
            used_tokens_today: 0,
        };
        let lane = match (incident_id, alert_id) {
            (Some(_), Some(_)) => return Err(DbError::BadData(BOTH_SUBJECTS_MESSAGE.to_string())),
            (Some(_), None) => AiDailyUsageLane::Incident,
            (None, Some(_)) => AiDailyUsageLane::Alert,
            (None, None) => return Ok(no_limit),
        };
        let project = self.projects.project_ai_row(project_id).await?;
        let limit = project.and_then(|project| match lane {
            AiDailyUsageLane::Incident => project.incident_ai_daily_autonomous_token_limit,
            _ => project.alert_ai_daily_autonomous_token_limit,
        });
        let Some(limit_in_tokens) = limit else {
            return Ok(no_limit);
        };
        if limit_in_tokens <= 0 {
            return Ok(AutonomousBudgetStatus {
                exhausted: true,
                limit_in_tokens: Some(limit_in_tokens),
                used_tokens_today: 0,
            });
        }
        let to_strings = |features: &[&str]| features.iter().map(ToString::to_string).collect();
        let query = TokensUsedQuery {
            project_id,
            since: day_start(now),
            features: to_strings(AUTONOMOUS_AI_FEATURES),
            incident_id,
            alert_id,
            legacy_incident_features: to_strings(LEGACY_INCIDENT_LANE_FEATURES),
            legacy_alert_features: to_strings(LEGACY_ALERT_LANE_FEATURES),
        };
        let logs = Arc::clone(&self.logs);
        let lane_query = query.clone();
        let sum =
            move || async move { tokens_used_by_model_since(logs.as_ref(), &lane_query).await };
        let used_tokens_today = match self
            .counter
            .read_lane_day(project_id, lane, now, sum)
            .await?
        {
            Some(counted) => counted,
            None => count_all(&tokens_used_by_model_since(self.logs.as_ref(), &query).await?),
        };
        Ok(AutonomousBudgetStatus {
            exhausted: used_tokens_today >= u64::try_from(limit_in_tokens).unwrap_or(0),
            limit_in_tokens: Some(limit_in_tokens),
            used_tokens_today,
        })
    }
}
