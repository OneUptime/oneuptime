//! The limits of one OneUptime AI run, read from its project (Node's `AIRunLimitsReader`,
//! issue #6440): the caps the project set for every run (Project Settings → AI → AI Features →
//! More settings → Limits per run), and the most specific time limit — the lane's for an
//! incident or alert investigation, then the project's, then the default.
//!
//! Read once when a run starts, so a limit changed mid-run applies from the next run on. A
//! project that cannot be read runs with the defaults — no cap, the default time limit —
//! rather than not at all: the caps are opt-in, and the time limit still holds (#14466).

use std::fmt;

use async_trait::async_trait;
use sqlx::PgPool;
use uuid::Uuid;

use crate::governance::{
    AIAgentRunLimits, AIRunLane, AIRunStopReason, AIRunTimeLimitSource, AiRunLimitSettings,
};

/// The Dashboard page of a project's limits per run, under the project's own route.
pub const PROJECT_AI_RUN_LIMITS_SETTINGS_PATH: &str = "settings/ai-features";
/// The card of the limits per run on that page.
pub const PROJECT_AI_RUN_LIMITS_CARD_ANCHOR: &str = "LimitsPerRun";
/// The Dashboard page of the incident lane's AI settings.
pub const INCIDENT_AI_SETTINGS_PATH: &str = "incidents/ai/settings";
/// The Dashboard page of the alert lane's AI settings.
pub const ALERT_AI_SETTINGS_PATH: &str = "alerts/ai/settings";
/// The card of an investigation lane's limits on its page.
pub const AI_LANE_INVESTIGATION_LIMITS_CARD_ANCHOR: &str = "InvestigationLimits";

/// Where a run's limits come from: every agentic run reads them when it starts, unless its
/// caller gave its own (Node's `request.runLimits ?? AIRunLimitsReader.read(...)`).
#[async_trait]
pub trait AiRunLimitsSource: Send + Sync + fmt::Debug {
    /// The limits of a run of `project_id`, for an investigation of `lane` or of none. Never
    /// fails: a project that cannot be read runs with the defaults.
    async fn read(&self, project_id: &str, lane: Option<AIRunLane>) -> AIAgentRunLimits;

    /// The Dashboard page of the setting that stopped a run, at its card, or `None` when the
    /// limit is no setting or the server does not know the Dashboard's address
    /// (`AIRunLimitsReader.getSettingsUrl`).
    fn settings_url(
        &self,
        project_id: &str,
        reason: AIRunStopReason,
        limits: &AIAgentRunLimits,
    ) -> Option<String>;
}

/// The Dashboard page of the setting that stopped a run of `project_id`, at its card
/// (`AIRunLimitsReader.getSettingsUrl`): the lane's settings for a lane's time limit, else the
/// project's limits per run; `None` for a limit that is no setting (loop detection, a chat app's
/// answer window) or without the Dashboard's address.
pub fn run_limits_settings_url(
    dashboard_url: Option<&str>,
    project_id: &str,
    reason: AIRunStopReason,
    limits: &AIAgentRunLimits,
) -> Option<String> {
    limits.setting_location(reason)?;
    let base = dashboard_url
        .map(str::trim)
        .filter(|url| !url.is_empty())?
        .trim_end_matches('/');
    let (path, anchor) = match (reason, limits.time_limit_source) {
        (AIRunStopReason::TimeLimit, AIRunTimeLimitSource::IncidentInvestigation) => (
            INCIDENT_AI_SETTINGS_PATH,
            AI_LANE_INVESTIGATION_LIMITS_CARD_ANCHOR,
        ),
        (AIRunStopReason::TimeLimit, AIRunTimeLimitSource::AlertInvestigation) => (
            ALERT_AI_SETTINGS_PATH,
            AI_LANE_INVESTIGATION_LIMITS_CARD_ANCHOR,
        ),
        _ => (
            PROJECT_AI_RUN_LIMITS_SETTINGS_PATH,
            PROJECT_AI_RUN_LIMITS_CARD_ANCHOR,
        ),
    };
    Some(format!("{base}/{project_id}/{path}#{anchor}"))
}

/// The limits per run each project set, read from its `Project` row.
#[derive(Clone)]
pub struct PgAiRunLimitsReader {
    pool: PgPool,
    dashboard_url: Option<String>,
}

impl fmt::Debug for PgAiRunLimitsReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgAiRunLimitsReader")
            .field("dashboard_url", &self.dashboard_url)
            .finish_non_exhaustive()
    }
}

/// A `Project` row's limits per run, as stored.
type LimitColumns = (
    Option<f64>,
    Option<f64>,
    Option<f64>,
    Option<f64>,
    Option<f64>,
    Option<f64>,
    Option<f64>,
);

impl PgAiRunLimitsReader {
    /// A reader on `pool`, whose stop notes do not link the setting.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            dashboard_url: None,
        }
    }

    /// The Dashboard's address (`{protocol}://{host}/dashboard`), so a stop note links the
    /// setting that stopped the run.
    pub fn with_dashboard_url(mut self, dashboard_url: Option<String>) -> Self {
        self.dashboard_url = dashboard_url;
        self
    }

    /// What the project set, or `None` when there is no such project.
    pub async fn settings(
        &self,
        project_id: Uuid,
    ) -> Result<Option<AiRunLimitSettings>, sqlx::Error> {
        let row: Option<LimitColumns> = sqlx::query_as(
            r#"SELECT "aiRunMaxModelCalls"::float8,
                      "aiRunMaxToolCalls"::float8,
                      "aiRunMaxTokens"::float8,
                      "aiRunTimeLimitInMinutes"::float8,
                      "aiRunCommandTimeLimitInMinutes"::float8,
                      "incidentAiInvestigationTimeLimitInMinutes"::float8,
                      "alertAiInvestigationTimeLimitInMinutes"::float8
                 FROM "Project"
                WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(
            |(
                max_model_calls,
                max_tool_calls,
                max_tokens,
                time_limit_in_minutes,
                command_time_limit_in_minutes,
                incident_investigation_time_limit_in_minutes,
                alert_investigation_time_limit_in_minutes,
            )| AiRunLimitSettings {
                max_model_calls,
                max_tool_calls,
                max_tokens,
                time_limit_in_minutes,
                command_time_limit_in_minutes,
                incident_investigation_time_limit_in_minutes,
                alert_investigation_time_limit_in_minutes,
            },
        ))
    }
}

#[async_trait]
impl AiRunLimitsSource for PgAiRunLimitsReader {
    async fn read(&self, project_id: &str, lane: Option<AIRunLane>) -> AIAgentRunLimits {
        let Ok(project) = Uuid::parse_str(project_id.trim()) else {
            tracing::error!(
                project_id,
                "AI: a run's project is not an id; running with the default limits"
            );
            return AIAgentRunLimits::default();
        };
        match self.settings(project).await {
            Ok(settings) => AIAgentRunLimits::from_settings(&settings.unwrap_or_default(), lane),
            Err(error) => {
                tracing::error!(
                    %project,
                    %error,
                    "AI: could not read the run limits of a project; running with the defaults"
                );
                AIAgentRunLimits::default()
            }
        }
    }

    fn settings_url(
        &self,
        project_id: &str,
        reason: AIRunStopReason,
        limits: &AIAgentRunLimits,
    ) -> Option<String> {
        run_limits_settings_url(self.dashboard_url.as_deref(), project_id, reason, limits)
    }
}
