//! The AI stores in memory, for tests: what PostgreSQL holds for them ([`super::pg`]),
//! read and written by the same rules.

use std::cmp::Ordering;
use std::collections::HashMap;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use parking_lot::RwLock;
use uuid::Uuid;

use super::{
    provider_for_project, AiDayUsage, AiLogStore, LlmLogRecord, LlmProviderRecord,
    LlmProviderStore, ProjectAiRow, ProjectAiStore, ProjectBillingDetails, ProjectOwnerRecipient,
    RunCompletionUsage, TokensUsedQuery,
};
use crate::daily_limits::{day_start, ProjectAiDailyLimit};
use crate::governance::AiRunLimitSettings;
use crate::owner_notices::{AiDailyLimitNotice, AiRechargeFailedNotice};
use crate::tokens::AiTokenUsageSum;

/// A project, as the AI stores hold it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InMemoryProject {
    /// Its AI columns.
    pub ai: ProjectAiRow,
    /// What charging it reads.
    pub billing: ProjectBillingDetails,
    /// Whether its owners were told an Auto Recharge failed
    /// (`failedAiBalanceChargeNotificationSentToOwners`).
    pub failed_ai_balance_charge_notification_sent_to_owners: bool,
    /// Whether they were told AI is not enabled (`notEnabledAiNotificationSentToOwners`).
    pub not_enabled_ai_notification_sent_to_owners: bool,
    /// Accepted project-owner recipients, for owner notification tests.
    pub owners: Vec<ProjectOwnerRecipient>,
    /// What they are owed about charges of Auto Recharge that failed.
    pub owed_recharge_failures: Vec<AiRechargeFailedNotice>,
}

/// An AI run, as the lanes' usage reads it: which record started it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InMemoryRun {
    /// Whether an incident started it (`triggeredByIncidentId`).
    pub triggered_by_incident: bool,
    /// Whether an alert did (`triggeredByAlertId`).
    pub triggered_by_alert: bool,
}

#[derive(Debug, Default)]
struct Tables {
    projects: HashMap<Uuid, InMemoryProject>,
    /// Oldest first.
    providers: Vec<LlmProviderRecord>,
    logs: Vec<(Uuid, DateTime<Utc>, LlmLogRecord)>,
    runs: HashMap<Uuid, InMemoryRun>,
    /// What each project set for its AI runs.
    run_limits: HashMap<Uuid, AiRunLimitSettings>,
}

/// Every AI store in memory.
#[derive(Debug, Default)]
pub struct InMemoryAiStore {
    tables: RwLock<Tables>,
}

impl InMemoryAiStore {
    /// No projects, providers, logs or runs.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds or replaces the project `id`.
    pub fn put_project(&self, id: Uuid, project: InMemoryProject) {
        self.tables.write().projects.insert(id, project);
    }

    /// The project `id`, as held now.
    pub fn project(&self, id: Uuid) -> Option<InMemoryProject> {
        self.tables.read().projects.get(&id).cloned()
    }

    /// Adds `provider`, the newest.
    pub fn put_provider(&self, provider: LlmProviderRecord) {
        self.tables.write().providers.push(provider);
    }

    /// Sets what the project `id` set for each of its AI runs.
    pub fn put_project_run_limits(&self, id: Uuid, settings: AiRunLimitSettings) {
        self.tables.write().run_limits.insert(id, settings);
    }

    /// Adds the run `id`.
    pub fn put_run(&self, id: Uuid, run: InMemoryRun) {
        self.tables.write().runs.insert(id, run);
    }

    /// Writes `log` as written at `at`; its id.
    pub fn put_log_at(&self, log: LlmLogRecord, at: DateTime<Utc>) -> Uuid {
        let id = Uuid::new_v4();
        self.tables.write().logs.push((id, at, log));
        id
    }

    /// Every log, oldest first.
    pub fn logs(&self) -> Vec<LlmLogRecord> {
        self.tables
            .read()
            .logs
            .iter()
            .map(|(_, _, log)| log.clone())
            .collect()
    }
}

#[async_trait]
impl ProjectAiStore for InMemoryAiStore {
    async fn project_ai_row(&self, project_id: Uuid) -> Result<Option<ProjectAiRow>, DbError> {
        Ok(self.project(project_id).map(|project| project.ai))
    }

    async fn project_run_limit_settings(
        &self,
        project_id: Uuid,
    ) -> Result<Option<AiRunLimitSettings>, DbError> {
        Ok(self.tables.read().run_limits.get(&project_id).copied())
    }

    async fn project_billing_details(
        &self,
        project_id: Uuid,
    ) -> Result<Option<ProjectBillingDetails>, DbError> {
        Ok(self.project(project_id).map(|project| project.billing))
    }

    async fn deduct_ai_balance(
        &self,
        project_id: Uuid,
        amount_in_usd_cents: i64,
    ) -> Result<(), DbError> {
        if let Some(project) = self.tables.write().projects.get_mut(&project_id) {
            project.ai.ai_current_balance_in_usd_cents -= amount_in_usd_cents;
        }
        Ok(())
    }

    async fn credit_ai_balance(
        &self,
        project_id: Uuid,
        amount_in_usd_cents: i64,
    ) -> Result<(), DbError> {
        if let Some(project) = self.tables.write().projects.get_mut(&project_id) {
            project.ai.ai_current_balance_in_usd_cents += amount_in_usd_cents;
            project.ai.low_ai_balance_notification_sent_to_owners = false;
            project.failed_ai_balance_charge_notification_sent_to_owners = false;
            project.not_enabled_ai_notification_sent_to_owners = false;
        }
        Ok(())
    }

    async fn claim_ai_credits_used_up_notice(&self, project_id: Uuid) -> Result<bool, DbError> {
        let mut tables = self.tables.write();
        let Some(project) = tables.projects.get_mut(&project_id) else {
            return Ok(false);
        };
        if project.ai.low_ai_balance_notification_sent_to_owners {
            return Ok(false);
        }
        project.ai.low_ai_balance_notification_sent_to_owners = true;
        Ok(true)
    }

    async fn mark_ai_daily_limit_reached(
        &self,
        reached: &AiDailyLimitNotice,
        now: DateTime<Utc>,
    ) -> Result<bool, DbError> {
        let mut tables = self.tables.write();
        let Some(project) = tables.projects.get_mut(&reached.project_id) else {
            return Ok(false);
        };
        let today = day_start(now);
        let slot = match reached.limit {
            ProjectAiDailyLimit::Tokens => &mut project.ai.ai_daily_token_limit_reached_at,
            ProjectAiDailyLimit::Spend => &mut project.ai.ai_daily_spend_limit_reached_at,
        };
        if slot.is_some_and(|at| at >= today) {
            return Ok(false);
        }
        *slot = Some(now);
        Ok(true)
    }

    async fn owe_recharge_failed_notice(
        &self,
        notice: &AiRechargeFailedNotice,
    ) -> Result<(), DbError> {
        if let Some(project) = self.tables.write().projects.get_mut(&notice.project_id) {
            project.owed_recharge_failures.push(notice.clone());
        }
        Ok(())
    }

    async fn mark_failed_ai_balance_charge_notified(
        &self,
        project_id: Uuid,
    ) -> Result<(), DbError> {
        if let Some(project) = self.tables.write().projects.get_mut(&project_id) {
            project.failed_ai_balance_charge_notification_sent_to_owners = true;
        }
        Ok(())
    }

    async fn claim_not_enabled_ai_notice(&self, project_id: Uuid) -> Result<bool, DbError> {
        let mut tables = self.tables.write();
        let Some(project) = tables.projects.get_mut(&project_id) else {
            return Ok(false);
        };
        if project.not_enabled_ai_notification_sent_to_owners {
            return Ok(false);
        }
        project.not_enabled_ai_notification_sent_to_owners = true;
        Ok(true)
    }

    async fn project_owner_recipients(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<ProjectOwnerRecipient>, DbError> {
        Ok(self
            .project(project_id)
            .map(|project| project.owners)
            .unwrap_or_default())
    }

    async fn resolve_pipeline_provider(
        &self,
        project_id: Uuid,
    ) -> Result<Option<LlmProviderRecord>, DbError> {
        provider_for_project(self, project_id).await
    }

    async fn record_pipeline_llm_log(&self, log: LlmLogRecord) -> Result<Option<Uuid>, DbError> {
        self.create_log(log).await.map(Some)
    }
}

impl InMemoryAiStore {
    /// The providers `keep` keeps, newest first (Node's order when none is asked for).
    fn providers_where(&self, keep: impl Fn(&LlmProviderRecord) -> bool) -> Vec<LlmProviderRecord> {
        let tables = self.tables.read();
        tables
            .providers
            .iter()
            .rev()
            .filter(|provider| keep(provider))
            .cloned()
            .collect()
    }
}

/// Names in PostgreSQL's ascending order: no name last.
fn by_name(a: &LlmProviderRecord, b: &LlmProviderRecord) -> Ordering {
    match (&a.name, &b.name) {
        (Some(a), Some(b)) => a.cmp(b),
        (a, b) => a.is_none().cmp(&b.is_none()),
    }
}

#[async_trait]
impl LlmProviderStore for InMemoryAiStore {
    async fn project_default_provider(
        &self,
        project_id: Uuid,
    ) -> Result<Option<LlmProviderRecord>, DbError> {
        Ok(self
            .providers_where(|p| p.project_id == Some(project_id) && p.is_default)
            .into_iter()
            .next())
    }

    async fn unowned_global_provider(&self) -> Result<Option<LlmProviderRecord>, DbError> {
        Ok(self
            .providers_where(|p| p.project_id.is_none() && p.is_global_llm)
            .into_iter()
            .next())
    }

    async fn provider_by_id(&self, id: Uuid) -> Result<Option<LlmProviderRecord>, DbError> {
        Ok(self.providers_where(|p| p.id == id).into_iter().next())
    }

    async fn project_providers(&self, project_id: Uuid) -> Result<Vec<LlmProviderRecord>, DbError> {
        let mut providers = self.providers_where(|p| p.project_id == Some(project_id));
        providers.sort_by(|a, b| b.is_default.cmp(&a.is_default).then_with(|| by_name(a, b)));
        Ok(providers)
    }

    async fn unowned_global_providers(&self) -> Result<Vec<LlmProviderRecord>, DbError> {
        let mut providers = self.providers_where(|p| p.project_id.is_none() && p.is_global_llm);
        providers.sort_by(by_name);
        Ok(providers)
    }

    async fn global_providers(&self) -> Result<Vec<LlmProviderRecord>, DbError> {
        Ok(self.providers_where(|p| p.is_global_llm))
    }
}

/// The rows' tokens, by model: SQL's `GROUP BY "modelName"`.
fn sum_by_model<'a>(rows: impl Iterator<Item = &'a LlmLogRecord>) -> Vec<AiTokenUsageSum> {
    let mut sums: Vec<AiTokenUsageSum> = Vec::new();
    for row in rows {
        let at = match sums.iter().position(|sum| sum.model_name == row.model_name) {
            Some(at) => at,
            None => {
                sums.push(AiTokenUsageSum {
                    model_name: row.model_name.clone(),
                    ..AiTokenUsageSum::default()
                });
                sums.len() - 1
            }
        };
        let sum = &mut sums[at];
        sum.total_tokens += tokens(row.total_tokens);
        sum.cached_input_tokens += tokens(row.cached_input_tokens);
        sum.cache_creation_tokens += tokens(row.cache_creation_tokens);
    }
    sums
}

/// A column's tokens as a sum reads them: `AiTokenCount.toTokenCount`, none below 0.
fn tokens(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

/// Whether `feature` is one of `features` (`"feature" = ANY($n)`: a row with no feature is in
/// no list).
fn is_one_of(feature: Option<&String>, features: &[String]) -> bool {
    feature.is_some_and(|feature| features.contains(feature))
}

#[async_trait]
impl AiLogStore for InMemoryAiStore {
    async fn create_log(&self, log: LlmLogRecord) -> Result<Uuid, DbError> {
        Ok(self.put_log_at(log, Utc::now()))
    }

    async fn run_completion_usage(&self, ai_run_id: Uuid) -> Result<RunCompletionUsage, DbError> {
        let tables = self.tables.read();
        let rows: Vec<&LlmLogRecord> = tables
            .logs
            .iter()
            .filter(|(_, _, log)| log.ai_run_id == Some(ai_run_id))
            .map(|(_, _, log)| log)
            .collect();
        Ok(RunCompletionUsage {
            completion_calls: u64::try_from(rows.len()).unwrap_or(u64::MAX),
            output_tokens: rows
                .iter()
                .map(|log| u64::try_from(log.completion_tokens).unwrap_or(0))
                .fold(0, u64::saturating_add),
            by_model: sum_by_model(rows.iter().copied()),
        })
    }

    async fn project_usage_by_model_since(
        &self,
        project_id: Uuid,
        since: DateTime<Utc>,
    ) -> Result<AiDayUsage, DbError> {
        let tables = self.tables.read();
        let rows: Vec<&LlmLogRecord> = tables
            .logs
            .iter()
            .filter(|(_, at, log)| log.project_id == project_id && *at >= since)
            .map(|(_, _, log)| log)
            .collect();
        Ok(AiDayUsage {
            by_model: sum_by_model(rows.iter().copied()),
            billed_cost_in_usd_cents: rows
                .iter()
                .filter(|log| log.was_billed)
                .map(|log| log.cost_in_usd_cents)
                .sum(),
        })
    }

    async fn lane_usage_by_model_since(
        &self,
        query: &TokensUsedQuery,
    ) -> Result<Vec<AiTokenUsageSum>, DbError> {
        let tables = self.tables.read();
        let run_of = |log: &LlmLogRecord| {
            log.ai_run_id
                .and_then(|id| tables.runs.get(&id).copied())
                .unwrap_or_default()
        };
        let incident_run = |log: &LlmLogRecord| {
            let run = run_of(log);
            run.triggered_by_incident && !run.triggered_by_alert
        };
        let alert_run = |log: &LlmLogRecord| {
            let run = run_of(log);
            run.triggered_by_alert && !run.triggered_by_incident
        };
        let in_lane = |log: &LlmLogRecord| {
            let about_nothing = log.incident_id.is_none() && log.alert_id.is_none();
            let feature = log.feature.as_ref();
            if query.incident_id.is_some() {
                (log.incident_id.is_some() && log.alert_id.is_none())
                    || (about_nothing
                        && (is_one_of(feature, &query.legacy_incident_features)
                            || incident_run(log)))
            } else if query.alert_id.is_some() {
                (log.incident_id.is_none() && log.alert_id.is_some())
                    || (about_nothing
                        && (is_one_of(feature, &query.legacy_alert_features) || alert_run(log)))
            } else {
                about_nothing
                    && !is_one_of(feature, &query.legacy_incident_features)
                    && !is_one_of(feature, &query.legacy_alert_features)
                    && !incident_run(log)
                    && !alert_run(log)
            }
        };
        Ok(sum_by_model(
            tables
                .logs
                .iter()
                .filter(|(_, at, log)| {
                    log.project_id == query.project_id
                        && *at >= query.since
                        && is_one_of(log.feature.as_ref(), &query.features)
                        && in_lane(log)
                })
                .map(|(_, _, log)| log),
        ))
    }
}
