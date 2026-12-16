//! The AI stores on PostgreSQL, over Node's tables: the `Project` row's AI columns read and
//! changed as `ProjectService` reads and changes them (its atomic balance statements
//! included), `LlmProvider` read through `PgService` as OneUptime (so its API key is
//! decrypted as Node decrypts it), and `LlmLog` written through `PgService` and summed with
//! `LlmLogService`'s own aggregates.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService, PostgresErrorTranslator};
use ou_schema_ir::PgTableDescriptor;
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::{
    provider_for_project, AiDayUsage, AiLogStore, LlmLogRecord, LlmProviderRecord,
    LlmProviderStore, ProjectAiRow, ProjectAiStore, ProjectBillingDetails, ProjectOwnerRecipient,
    ProjectRunLimitSettings, RunCompletionUsage, TokensUsedQuery,
};
use crate::daily_limits::{day_start, to_iso_string, ProjectAiDailyLimit};
use crate::tokens::AiTokenUsageSum;

/// Every AI store on PostgreSQL.
#[derive(Debug, Clone)]
pub struct PgAiStore {
    pool: PgPool,
    service: Arc<PgService>,
}

impl PgAiStore {
    /// The stores on `pool`, reading and writing models through `service`: the server's one
    /// `PgService`, which runs every model's hooks and holds the encryption secret.
    pub fn new(pool: PgPool, service: Arc<PgService>) -> Self {
        Self { pool, service }
    }
}

/// A statement that failed, as `DbError`.
fn failed(table: &'static str) -> impl Fn(sqlx::Error) -> DbError {
    move |err| PostgresErrorTranslator::translate_sqlx(&err, Some(table))
}

/// The table `name`.
fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    let missing = DbError::Database(format!("No table is named {name}."));
    ou_db_pg::metadata::find_table(name).ok_or(missing)
}

const PROJECT_AI_ROW: &str = r#"SELECT "enableAi", "aiCurrentBalanceInUSDCents", "enableAutoRechargeAiBalance", "autoAiRechargeByBalanceInUSD", "autoRechargeAiWhenCurrentBalanceFallsInUSD", "lowAiBalanceNotificationSentToOwners", "aiDailyTokenLimit", "aiDailySpendLimitInUSD", "aiDailyTokenLimitReachedAt", "aiDailySpendLimitReachedAt", "incidentAiDailyAutonomousTokenLimit", "alertAiDailyAutonomousTokenLimit" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// What a project set for each of its AI runs (`AIRunLimitsReader.read`).
const PROJECT_RUN_LIMIT_SETTINGS: &str = r#"SELECT "aiRunMaxModelCalls", "aiRunMaxToolCalls", "aiRunMaxTokens", "aiRunTimeLimitInMinutes", "aiRunCommandTimeLimitInMinutes" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

const PROJECT_BILLING_DETAILS: &str = r#"SELECT "name", "paymentProviderCustomerId", "billingMarketplace", "sendInvoicesByEmail", "financeAccountingEmail", "createdOwnerName", "createdOwnerEmail" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// TypeORM's `decrement`, as `atomicDecrementColumnValueBy` runs it: the update's version and
/// time are moved on with it.
const DEDUCT_AI_BALANCE: &str = r#"UPDATE "Project" SET "aiCurrentBalanceInUSDCents" = "aiCurrentBalanceInUSDCents" - $1, "version" = "version" + 1, "updatedAt" = CURRENT_TIMESTAMP WHERE "_id" = $2"#;

/// `atomicAddToColumnsByIdWithoutHooks`, as `AIBillingService.chargeAndCredit` asks it.
const CREDIT_AI_BALANCE: &str = r#"UPDATE "Project" SET "aiCurrentBalanceInUSDCents" = COALESCE("aiCurrentBalanceInUSDCents", 0) + $1, "failedAiBalanceChargeNotificationSentToOwners" = $2, "lowAiBalanceNotificationSentToOwners" = $3, "notEnabledAiNotificationSentToOwners" = $4, "updatedAt" = CURRENT_TIMESTAMP WHERE "_id" = $5"#;

/// Atomic single-winner claim for `lowAiBalanceNotificationSentToOwners`
/// (`ProjectService.claimAiCreditsUsedUpNotice`).
const CLAIM_AI_CREDITS_USED_UP_NOTICE: &str = r#"WITH "updated" AS (UPDATE "Project" SET "lowAiBalanceNotificationSentToOwners" = true WHERE "_id" = $1 AND "deletedAt" IS NULL AND "lowAiBalanceNotificationSentToOwners" = false RETURNING "_id") SELECT "_id" FROM "updated""#;

/// Atomic single-winner claim for `notEnabledAiNotificationSentToOwners`.
const CLAIM_NOT_ENABLED_AI_NOTICE: &str = r#"WITH "updated" AS (UPDATE "Project" SET "notEnabledAiNotificationSentToOwners" = true WHERE "_id" = $1 AND "deletedAt" IS NULL AND "notEnabledAiNotificationSentToOwners" = false RETURNING "_id") SELECT "_id" FROM "updated""#;

/// Atomic single-winner daily claim for `aiDailyTokenLimitReachedAt`
/// (`ProjectService.markAiDailyLimitReached`).
const MARK_AI_DAILY_TOKEN_LIMIT_REACHED: &str = r#"WITH "updated" AS (UPDATE "Project" SET "aiDailyTokenLimitReachedAt" = $1 WHERE "_id" = $2 AND "deletedAt" IS NULL AND ("aiDailyTokenLimitReachedAt" IS NULL OR "aiDailyTokenLimitReachedAt" < $3) RETURNING "_id") SELECT "_id" FROM "updated""#;

/// Atomic single-winner daily claim for `aiDailySpendLimitReachedAt`
/// (`ProjectService.markAiDailyLimitReached`).
const MARK_AI_DAILY_SPEND_LIMIT_REACHED: &str = r#"WITH "updated" AS (UPDATE "Project" SET "aiDailySpendLimitReachedAt" = $1 WHERE "_id" = $2 AND "deletedAt" IS NULL AND ("aiDailySpendLimitReachedAt" IS NULL OR "aiDailySpendLimitReachedAt" < $3) RETURNING "_id") SELECT "_id" FROM "updated""#;

/// Marks `failedAiBalanceChargeNotificationSentToOwners = true` when the 24h throttle lets an
/// auto-recharge failure email through (`AIBillingService.tellOwnersAutoRechargeFailed`).
const MARK_FAILED_AI_BALANCE_CHARGE_NOTIFIED: &str = r#"UPDATE "Project" SET "failedAiBalanceChargeNotificationSentToOwners" = true WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// Accepted `ProjectOwner` members not blocked by any accepted team's block permission
/// (`ProjectService.getOwners`).
const PROJECT_OWNER_RECIPIENTS: &str = r#"SELECT DISTINCT u."_id", u."email", u."name"
FROM "User" u
INNER JOIN "TeamMember" tm ON tm."userId" = u."_id"
INNER JOIN "TeamPermission" tp ON tp."teamId" = tm."teamId" AND tp."projectId" = tm."projectId"
WHERE tm."projectId" = $1
  AND tm."hasAcceptedInvitation" = true
  AND tm."deletedAt" IS NULL
  AND tp."deletedAt" IS NULL
  AND tp."permission" = 'ProjectOwner'
  AND tp."isBlockPermission" = false
  AND u."deletedAt" IS NULL
  AND u."email" IS NOT NULL
  AND btrim(u."email") <> ''
  AND NOT EXISTS (
    SELECT 1
    FROM "TeamMember" btm
    INNER JOIN "TeamPermission" btp ON btp."teamId" = btm."teamId" AND btp."projectId" = btm."projectId"
    WHERE btm."projectId" = $1
      AND btm."userId" = u."_id"
      AND btm."hasAcceptedInvitation" = true
      AND btm."deletedAt" IS NULL
      AND btp."deletedAt" IS NULL
      AND btp."permission" = 'ProjectOwner'
      AND btp."isBlockPermission" = true
  )
ORDER BY u."email" ASC"#;

#[async_trait]
impl ProjectAiStore for PgAiStore {
    async fn project_ai_row(&self, project_id: Uuid) -> Result<Option<ProjectAiRow>, DbError> {
        let row = sqlx::query(PROJECT_AI_ROW)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("Project"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let whole = |column: &str| {
            row.try_get::<Option<i32>, _>(column)
                .map(|value| value.map(i64::from))
        };
        let read = || -> Result<ProjectAiRow, sqlx::Error> {
            Ok(ProjectAiRow {
                enable_ai: row.try_get("enableAi")?,
                ai_current_balance_in_usd_cents: whole("aiCurrentBalanceInUSDCents")?.unwrap_or(0),
                enable_auto_recharge_ai_balance: row.try_get("enableAutoRechargeAiBalance")?,
                auto_ai_recharge_by_balance_in_usd: whole("autoAiRechargeByBalanceInUSD")?
                    .unwrap_or(0),
                auto_recharge_ai_when_current_balance_falls_in_usd: whole(
                    "autoRechargeAiWhenCurrentBalanceFallsInUSD",
                )?
                .unwrap_or(0),
                low_ai_balance_notification_sent_to_owners: row
                    .try_get("lowAiBalanceNotificationSentToOwners")?,
                ai_daily_token_limit: whole("aiDailyTokenLimit")?,
                ai_daily_spend_limit_in_usd: whole("aiDailySpendLimitInUSD")?,
                ai_daily_token_limit_reached_at: row.try_get("aiDailyTokenLimitReachedAt")?,
                ai_daily_spend_limit_reached_at: row.try_get("aiDailySpendLimitReachedAt")?,
                incident_ai_daily_autonomous_token_limit: whole(
                    "incidentAiDailyAutonomousTokenLimit",
                )?,
                alert_ai_daily_autonomous_token_limit: whole("alertAiDailyAutonomousTokenLimit")?,
            })
        };
        read().map(Some).map_err(failed("Project"))
    }

    async fn project_run_limit_settings(
        &self,
        project_id: Uuid,
    ) -> Result<Option<ProjectRunLimitSettings>, DbError> {
        let row = sqlx::query(PROJECT_RUN_LIMIT_SETTINGS)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("Project"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let whole = |column: &str| {
            row.try_get::<Option<i32>, _>(column)
                .map(|value| value.map(i64::from))
        };
        let read = || -> Result<ProjectRunLimitSettings, sqlx::Error> {
            Ok(ProjectRunLimitSettings {
                max_model_calls: whole("aiRunMaxModelCalls")?,
                max_tool_calls: whole("aiRunMaxToolCalls")?,
                max_tokens: whole("aiRunMaxTokens")?,
                time_limit_in_minutes: whole("aiRunTimeLimitInMinutes")?,
                command_time_limit_in_minutes: whole("aiRunCommandTimeLimitInMinutes")?,
            })
        };
        read().map(Some).map_err(failed("Project"))
    }

    async fn project_billing_details(
        &self,
        project_id: Uuid,
    ) -> Result<Option<ProjectBillingDetails>, DbError> {
        let row = sqlx::query(PROJECT_BILLING_DETAILS)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("Project"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let read = || -> Result<ProjectBillingDetails, sqlx::Error> {
            Ok(ProjectBillingDetails {
                name: row.try_get("name")?,
                payment_provider_customer_id: row.try_get("paymentProviderCustomerId")?,
                billing_marketplace: row.try_get("billingMarketplace")?,
                send_invoices_by_email: row.try_get("sendInvoicesByEmail")?,
                finance_accounting_email: row.try_get("financeAccountingEmail")?,
                created_owner_name: row.try_get("createdOwnerName")?,
                created_owner_email: row.try_get("createdOwnerEmail")?,
            })
        };
        read().map(Some).map_err(failed("Project"))
    }

    async fn deduct_ai_balance(
        &self,
        project_id: Uuid,
        amount_in_usd_cents: i64,
    ) -> Result<(), DbError> {
        sqlx::query(DEDUCT_AI_BALANCE)
            .bind(amount_in_usd_cents)
            .bind(project_id)
            .execute(&self.pool)
            .await
            .map_err(failed("Project"))?;
        Ok(())
    }

    async fn credit_ai_balance(
        &self,
        project_id: Uuid,
        amount_in_usd_cents: i64,
    ) -> Result<(), DbError> {
        sqlx::query(CREDIT_AI_BALANCE)
            .bind(amount_in_usd_cents)
            .bind(false)
            .bind(false)
            .bind(false)
            .bind(project_id)
            .execute(&self.pool)
            .await
            .map_err(failed("Project"))?;
        Ok(())
    }

    async fn claim_ai_credits_used_up_notice(&self, project_id: Uuid) -> Result<bool, DbError> {
        let claimed = sqlx::query(CLAIM_AI_CREDITS_USED_UP_NOTICE)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("Project"))?;
        Ok(claimed.is_some())
    }

    async fn mark_ai_daily_limit_reached(
        &self,
        project_id: Uuid,
        limit: ProjectAiDailyLimit,
        now: DateTime<Utc>,
    ) -> Result<bool, DbError> {
        let sql = match limit {
            ProjectAiDailyLimit::Tokens => MARK_AI_DAILY_TOKEN_LIMIT_REACHED,
            ProjectAiDailyLimit::Spend => MARK_AI_DAILY_SPEND_LIMIT_REACHED,
        };
        let claimed = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(now)
            .bind(project_id)
            .bind(day_start(now))
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("Project"))?;
        Ok(claimed.is_some())
    }

    async fn mark_failed_ai_balance_charge_notified(
        &self,
        project_id: Uuid,
    ) -> Result<(), DbError> {
        sqlx::query(MARK_FAILED_AI_BALANCE_CHARGE_NOTIFIED)
            .bind(project_id)
            .execute(&self.pool)
            .await
            .map_err(failed("Project"))?;
        Ok(())
    }

    async fn claim_not_enabled_ai_notice(&self, project_id: Uuid) -> Result<bool, DbError> {
        let claimed = sqlx::query(CLAIM_NOT_ENABLED_AI_NOTICE)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("Project"))?;
        Ok(claimed.is_some())
    }

    async fn project_owner_recipients(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<ProjectOwnerRecipient>, DbError> {
        let rows = sqlx::query(PROJECT_OWNER_RECIPIENTS)
            .bind(project_id)
            .fetch_all(&self.pool)
            .await
            .map_err(failed("User"))?;
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let user_id: Uuid = row.try_get("_id").map_err(failed("User"))?;
            let email: String = row.try_get("email").map_err(failed("User"))?;
            let name: Option<String> = row.try_get("name").map_err(failed("User"))?;
            out.push(ProjectOwnerRecipient {
                user_id,
                email,
                name,
            });
        }
        Ok(out)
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

/// What `LlmProviderService` selects of a provider it calls.
fn provider_select() -> Map<String, Value> {
    [
        "_id",
        "name",
        "description",
        "llmType",
        "apiKey",
        "baseUrl",
        "modelName",
        "fastModelName",
        "requestTimeoutInSeconds",
        "additionalParams",
        "isGlobalLlm",
        "isDefault",
        "projectId",
        "costPerMillionTokensInUSDCents",
        "fastModelCostPerMillionTokensInUSDCents",
    ]
    .into_iter()
    .map(|column| (column.to_string(), Value::Bool(true)))
    .collect()
}

/// A provider as `PgService` read it.
fn provider_of(row: &PgRow) -> Option<LlmProviderRecord> {
    let id_of = |column: &str| {
        row.get(column)
            .and_then(ou_db_pg::relation_id::read)
            .and_then(|id| Uuid::parse_str(&id).ok())
    };
    let text = |column: &str| row.get(column).and_then(Value::as_str).map(str::to_string);
    let whole = |column: &str| row.get(column).and_then(Value::as_i64);
    let flag = |column: &str| row.get(column).and_then(Value::as_bool).unwrap_or(false);
    Some(LlmProviderRecord {
        id: id_of("_id")?,
        project_id: id_of("projectId"),
        name: text("name"),
        description: text("description"),
        llm_type: text("llmType"),
        api_key: text("apiKey"),
        base_url: text("baseUrl"),
        model_name: text("modelName"),
        fast_model_name: text("fastModelName"),
        request_timeout_in_seconds: whole("requestTimeoutInSeconds"),
        additional_params: row
            .get("additionalParams")
            .filter(|v| !v.is_null())
            .cloned(),
        is_global_llm: flag("isGlobalLlm"),
        is_default: flag("isDefault"),
        cost_per_million_tokens_in_usd_cents: whole("costPerMillionTokensInUSDCents"),
        fast_model_cost_per_million_tokens_in_usd_cents: whole(
            "fastModelCostPerMillionTokensInUSDCents",
        ),
    })
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

impl PgAiStore {
    /// The providers `query` names, in `sort`'s order (newest first without one), `limit` at
    /// most, read as OneUptime.
    async fn providers(
        &self,
        query: Value,
        sort: Option<Value>,
        limit: u32,
    ) -> Result<Vec<LlmProviderRecord>, DbError> {
        let sort = sort.map(object);
        let found = self
            .service
            .find_by(
                table("LlmProvider")?,
                object(query),
                Some(&provider_select()),
                sort.as_ref(),
                0,
                limit,
                &InteractionProps::root(),
                false,
            )
            .await?;
        Ok(found.rows.iter().filter_map(provider_of).collect())
    }
}

#[async_trait]
impl LlmProviderStore for PgAiStore {
    async fn project_default_provider(
        &self,
        project_id: Uuid,
    ) -> Result<Option<LlmProviderRecord>, DbError> {
        let query = json!({"projectId": project_id.to_string(), "isDefault": true});
        Ok(self.providers(query, None, 1).await?.into_iter().next())
    }

    async fn unowned_global_provider(&self) -> Result<Option<LlmProviderRecord>, DbError> {
        let query = json!({"projectId": {"_type": "IsNull"}, "isGlobalLlm": true});
        Ok(self.providers(query, None, 1).await?.into_iter().next())
    }

    async fn provider_by_id(&self, id: Uuid) -> Result<Option<LlmProviderRecord>, DbError> {
        let query = json!({"_id": id.to_string()});
        Ok(self.providers(query, None, 1).await?.into_iter().next())
    }

    async fn project_providers(&self, project_id: Uuid) -> Result<Vec<LlmProviderRecord>, DbError> {
        let query = json!({"projectId": project_id.to_string()});
        let sort = json!({"isDefault": "DESC", "name": "ASC"});
        self.providers(query, Some(sort), LIMIT_MAX).await
    }

    async fn unowned_global_providers(&self) -> Result<Vec<LlmProviderRecord>, DbError> {
        let query = json!({"projectId": {"_type": "IsNull"}, "isGlobalLlm": true});
        let sort = json!({"name": "ASC"});
        self.providers(query, Some(sort), LIMIT_MAX).await
    }

    async fn global_providers(&self) -> Result<Vec<LlmProviderRecord>, DbError> {
        self.providers(json!({"isGlobalLlm": true}), None, LIMIT_MAX)
            .await
    }

    async fn project_owned_provider(
        &self,
        project_id: Uuid,
    ) -> Result<Option<LlmProviderRecord>, DbError> {
        if let Some(provider) = self.project_default_provider(project_id).await? {
            return Ok(Some(provider));
        }
        let query = json!({"projectId": project_id.to_string()});
        let sort = json!({"createdAt": "ASC"});
        Ok(self
            .providers(query, Some(sort), 1)
            .await?
            .into_iter()
            .next())
    }
}

/// `log` as the row `LlmLogService.create` writes: only what the call set.
fn log_row(log: &LlmLogRecord) -> PgRow {
    let mut row = Map::new();
    let mut put = |column: &str, value: Option<Value>| {
        if let Some(value) = value {
            row.insert(column.to_string(), value);
        }
    };
    let id = |id: Option<Uuid>| id.map(|id| Value::String(id.to_string()));
    let text = |text: &Option<String>| text.clone().map(Value::String);
    let at = |at: Option<DateTime<Utc>>| at.map(|at| Value::String(to_iso_string(at)));
    put("projectId", id(Some(log.project_id)));
    put("llmProviderId", id(log.llm_provider_id));
    put("llmProviderName", text(&log.llm_provider_name));
    put("llmType", text(&log.llm_type));
    put("modelName", text(&log.model_name));
    put("isGlobalProvider", Some(json!(log.is_global_provider)));
    put("costInUSDCents", Some(json!(log.cost_in_usd_cents)));
    put(
        "costPerMillionTokensInUSDCents",
        log.cost_per_million_tokens_in_usd_cents
            .map(|cost| json!(cost)),
    );
    put("wasBilled", Some(json!(log.was_billed)));
    put("status", Some(json!(log.status.as_str())));
    put("statusMessage", text(&log.status_message));
    put("feature", text(&log.feature));
    put("requestPrompt", text(&log.request_prompt));
    put("responsePreview", text(&log.response_preview));
    put("incidentId", id(log.incident_id));
    put("alertId", id(log.alert_id));
    put("scheduledMaintenanceId", id(log.scheduled_maintenance_id));
    put("userId", id(log.user_id));
    put("aiRunId", id(log.ai_run_id));
    put("requestStartedAt", at(log.request_started_at));
    put("requestCompletedAt", at(log.request_completed_at));
    put("durationMs", log.duration_ms.map(|ms| json!(ms)));
    put("totalTokens", Some(json!(log.total_tokens)));
    put("completionTokens", Some(json!(log.completion_tokens)));
    put("cachedInputTokens", Some(json!(log.cached_input_tokens)));
    put(
        "cacheCreationTokens",
        Some(json!(log.cache_creation_tokens)),
    );
    row
}

/// `LlmLogService`'s sums of a model's cached tokens.
const CACHE_TOKEN_SUMS: &str = r#"COALESCE(SUM("log"."cachedInputTokens"), 0) AS "cacheRead", COALESCE(SUM("log"."cacheCreationTokens"), 0) AS "cacheWrite""#;

/// Whether a log's run is an incident's, or an alert's.
const INCIDENT_RUN_MEMBERSHIP: &str = r#"EXISTS (SELECT 1 FROM "AIRun" AS "run" WHERE "run"."_id" = "log"."aiRunId" AND "run"."triggeredByIncidentId" IS NOT NULL AND "run"."triggeredByAlertId" IS NULL)"#;
const ALERT_RUN_MEMBERSHIP: &str = r#"EXISTS (SELECT 1 FROM "AIRun" AS "run" WHERE "run"."_id" = "log"."aiRunId" AND "run"."triggeredByIncidentId" IS NULL AND "run"."triggeredByAlertId" IS NOT NULL)"#;

/// A model's sums from a row of one of the aggregates.
fn usage_sum(row: &sqlx::postgres::PgRow, total: &str) -> Result<AiTokenUsageSum, sqlx::Error> {
    let count = |column: &str| {
        row.try_get::<i64, _>(column)
            .map(|value| u64::try_from(value).unwrap_or(0))
    };
    Ok(AiTokenUsageSum {
        model_name: row.try_get("modelName")?,
        total_tokens: count(total)?,
        cached_input_tokens: count("cacheRead")?,
        cache_creation_tokens: count("cacheWrite")?,
    })
}

#[async_trait]
impl AiLogStore for PgAiStore {
    async fn create_log(&self, log: LlmLogRecord) -> Result<Uuid, DbError> {
        let created = self
            .service
            .create(
                table("LlmLog")?,
                log_row(&log),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        let unnamed = DbError::Database("The AI Log was written without an id.".to_string());
        created
            .record
            .get("_id")
            .and_then(ou_db_pg::relation_id::read)
            .and_then(|id| Uuid::parse_str(&id).ok())
            .ok_or(unnamed)
    }

    async fn project_usage_by_model_since(
        &self,
        project_id: Uuid,
        since: DateTime<Utc>,
    ) -> Result<AiDayUsage, DbError> {
        let sql = format!(
            r#"SELECT "log"."modelName" AS "modelName", COALESCE(SUM("log"."totalTokens"), 0) AS "totalTokens", {CACHE_TOKEN_SUMS}, COALESCE(SUM(CASE WHEN "log"."wasBilled" = true THEN "log"."costInUSDCents" ELSE 0 END), 0) AS "billedCostInUSDCents" FROM "LlmLog" AS "log" WHERE "log"."projectId" = $1 AND "log"."createdAt" >= $2 AND "log"."deletedAt" IS NULL GROUP BY "log"."modelName""#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_id)
            .bind(since)
            .fetch_all(&self.pool)
            .await
            .map_err(failed("LlmLog"))?;
        let mut usage = AiDayUsage::default();
        for row in &rows {
            usage
                .by_model
                .push(usage_sum(row, "totalTokens").map_err(failed("LlmLog"))?);
            usage.billed_cost_in_usd_cents += row
                .try_get::<i64, _>("billedCostInUSDCents")
                .map_err(failed("LlmLog"))?;
        }
        Ok(usage)
    }

    async fn lane_usage_by_model_since(
        &self,
        query: &TokensUsedQuery,
    ) -> Result<Vec<AiTokenUsageSum>, DbError> {
        // The placeholders each branch reads, bound beside it (see Node's note: a statement's
        // parameters are the highest $n in its text).
        let (subject_clause, lane_features): (String, Vec<&Vec<String>>) = if query
            .incident_id
            .is_some()
        {
            (
                format!(
                    r#"AND (("log"."incidentId" IS NOT NULL AND "log"."alertId" IS NULL) OR ("log"."incidentId" IS NULL AND "log"."alertId" IS NULL AND (("log"."feature" = ANY($4)) OR {INCIDENT_RUN_MEMBERSHIP})))"#
                ),
                vec![&query.legacy_incident_features],
            )
        } else if query.alert_id.is_some() {
            (
                format!(
                    r#"AND (("log"."incidentId" IS NULL AND "log"."alertId" IS NOT NULL) OR ("log"."incidentId" IS NULL AND "log"."alertId" IS NULL AND (("log"."feature" = ANY($4)) OR {ALERT_RUN_MEMBERSHIP})))"#
                ),
                vec![&query.legacy_alert_features],
            )
        } else {
            (
                format!(
                    r#"AND "log"."incidentId" IS NULL AND "log"."alertId" IS NULL AND NOT ("log"."feature" = ANY($4)) AND NOT ("log"."feature" = ANY($5)) AND NOT ({INCIDENT_RUN_MEMBERSHIP}) AND NOT ({ALERT_RUN_MEMBERSHIP})"#
                ),
                vec![
                    &query.legacy_incident_features,
                    &query.legacy_alert_features,
                ],
            )
        };
        let sql = format!(
            r#"SELECT "log"."modelName" AS "modelName", COALESCE(SUM("log"."totalTokens"), 0) AS "total", {CACHE_TOKEN_SUMS} FROM "LlmLog" AS "log" WHERE "log"."projectId" = $1 AND "log"."createdAt" >= $2 AND "log"."feature" = ANY($3) {subject_clause} AND "log"."deletedAt" IS NULL GROUP BY "log"."modelName""#
        );
        let mut statement = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(query.project_id)
            .bind(query.since)
            .bind(&query.features);
        for features in lane_features {
            statement = statement.bind(features);
        }
        let rows = statement
            .fetch_all(&self.pool)
            .await
            .map_err(failed("LlmLog"))?;
        rows.iter()
            .map(|row| usage_sum(row, "total"))
            .collect::<Result<_, _>>()
            .map_err(failed("LlmLog"))
    }

    async fn run_completion_usage(&self, ai_run_id: Uuid) -> Result<RunCompletionUsage, DbError> {
        let sql = format!(
            r#"SELECT "log"."modelName" AS "modelName", COUNT(*) AS "calls", COALESCE(SUM("log"."completionTokens"), 0) AS "outputTokens", COALESCE(SUM("log"."totalTokens"), 0) AS "total", {CACHE_TOKEN_SUMS} FROM "LlmLog" AS "log" WHERE "log"."aiRunId" = $1 AND "log"."deletedAt" IS NULL GROUP BY "log"."modelName""#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(ai_run_id)
            .fetch_all(&self.pool)
            .await
            .map_err(failed("LlmLog"))?;
        let mut usage = RunCompletionUsage::default();
        for row in &rows {
            let count = |column: &str| {
                row.try_get::<i64, _>(column)
                    .map(|value| u64::try_from(value).unwrap_or(0))
                    .map_err(failed("LlmLog"))
            };
            usage.completion_calls = usage.completion_calls.saturating_add(count("calls")?);
            usage.output_tokens = usage.output_tokens.saturating_add(count("outputTokens")?);
            usage
                .by_model
                .push(usage_sum(row, "total").map_err(failed("LlmLog"))?);
        }
        Ok(usage)
    }
}
