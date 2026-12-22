//! What the AI stores' tests share: the stores in memory and on a PostgreSQL database copied
//! from Node's baseline, with the rows the tests name written as Node writes them.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use ou_ai::store::memory::{InMemoryAiStore, InMemoryProject, InMemoryRun};
use ou_ai::store::pg::PgAiStore;
use ou_ai::store::{
    AiLogStore, LlmLogRecord, LlmLogStatus, LlmProviderRecord, LlmProviderStore, ProjectAiStore,
};
use ou_db_pg::{InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_testkit::TestPgDatabase;
use serde_json::json;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

pub const PROJECT: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);
pub const OTHER_PROJECT: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2222);
pub const USER: Uuid = Uuid::from_u128(0x4444_4444_4444_4444_8444_4444_4444_4444);
pub const OTHER_USER: Uuid = Uuid::from_u128(0x5555_5555_5555_4555_8555_5555_5555_5555);

const INCIDENT_STATE: Uuid = Uuid::from_u128(0x6111_1111_1111_4111_8111_1111_1111_1111);
const INCIDENT_SEVERITY: Uuid = Uuid::from_u128(0x6222_2222_2222_4222_8222_2222_2222_2222);
const ALERT_STATE: Uuid = Uuid::from_u128(0x6333_3333_3333_4333_8333_3333_3333_3333);
const ALERT_SEVERITY: Uuid = Uuid::from_u128(0x6444_4444_4444_4444_8444_4444_4444_4444);

/// The secret the PostgreSQL service encrypts columns with: built at run time.
pub fn encryption_secret() -> String {
    ["ai", "store", "tests"].join("-")
}

/// A `PgService` on `pool`, running `hooks`.
pub fn service_on(pool: &PgPool, hooks: PgHookRegistry) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: encryption_secret(),
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// The stores the tests run against, and how their rows are written.
pub enum Backing {
    Memory(Arc<InMemoryAiStore>),
    Postgres {
        _database: TestPgDatabase,
        pool: PgPool,
        service: Arc<PgService>,
    },
}

pub struct Stores {
    pub projects: Arc<dyn ProjectAiStore>,
    pub providers: Arc<dyn LlmProviderStore>,
    pub logs: Arc<dyn AiLogStore>,
    pub backing: Backing,
}

impl Stores {
    /// The stores in memory.
    pub fn memory() -> Self {
        let store = Arc::new(InMemoryAiStore::new());
        Self {
            projects: store.clone(),
            providers: store.clone(),
            logs: store.clone(),
            backing: Backing::Memory(store),
        }
    }

    /// The stores on a fresh database; `None` when there is no PostgreSQL to test on.
    pub async fn postgres() -> Result<Option<Self>, Box<dyn std::error::Error>> {
        Self::postgres_with(PgHookRegistry::new()).await
    }

    /// The stores on a fresh database, the service running `hooks`.
    pub async fn postgres_with(
        hooks: PgHookRegistry,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        for (id, email) in [(USER, "ada@example.com"), (OTHER_USER, "bo@example.com")] {
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, $2, $2)"#,
            )
            .bind(id)
            .bind(email)
            .execute(&pool)
            .await?;
        }
        let service = service_on(&pool, hooks);
        let store = Arc::new(PgAiStore::new(pool.clone(), service.clone()));
        Ok(Some(Self {
            projects: store.clone(),
            providers: store.clone(),
            logs: store,
            backing: Backing::Postgres {
                _database: database,
                pool,
                service,
            },
        }))
    }

    /// The pool, on PostgreSQL.
    pub fn pool(&self) -> Option<&PgPool> {
        match &self.backing {
            Backing::Postgres { pool, .. } => Some(pool),
            Backing::Memory(_) => None,
        }
    }

    /// Writes the project `id`, as Node's columns hold it.
    pub async fn add_project(&self, id: Uuid, project: &InMemoryProject) -> TestResult {
        match &self.backing {
            Backing::Memory(store) => store.put_project(id, project.clone()),
            Backing::Postgres { pool, .. } => {
                let ai = &project.ai;
                let billing = &project.billing;
                sqlx::query(
                    r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi", "aiCurrentBalanceInUSDCents", "enableAutoRechargeAiBalance", "autoAiRechargeByBalanceInUSD", "autoRechargeAiWhenCurrentBalanceFallsInUSD", "lowAiBalanceNotificationSentToOwners", "aiDailyTokenLimit", "aiDailySpendLimitInUSD", "aiDailyTokenLimitReachedAt", "aiDailySpendLimitReachedAt", "incidentAiDailyAutonomousTokenLimit", "alertAiDailyAutonomousTokenLimit", "paymentProviderCustomerId", "billingMarketplace", "sendInvoicesByEmail", "financeAccountingEmail", "createdOwnerName", "createdOwnerEmail", "failedAiBalanceChargeNotificationSentToOwners", "notEnabledAiNotificationSentToOwners") VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23)"#,
                )
                .bind(id)
                .bind(billing.name.clone().unwrap_or_else(|| "Acme".to_string()))
                .bind(format!("acme-{id}"))
                .bind(ai.enable_ai)
                .bind(i32::try_from(ai.ai_current_balance_in_usd_cents)?)
                .bind(ai.enable_auto_recharge_ai_balance)
                .bind(i32::try_from(ai.auto_ai_recharge_by_balance_in_usd)?)
                .bind(i32::try_from(ai.auto_recharge_ai_when_current_balance_falls_in_usd)?)
                .bind(ai.low_ai_balance_notification_sent_to_owners)
                .bind(ai.ai_daily_token_limit.map(i32::try_from).transpose()?)
                .bind(ai.ai_daily_spend_limit_in_usd.map(i32::try_from).transpose()?)
                .bind(ai.ai_daily_token_limit_reached_at)
                .bind(ai.ai_daily_spend_limit_reached_at)
                .bind(ai.incident_ai_daily_autonomous_token_limit.map(i32::try_from).transpose()?)
                .bind(ai.alert_ai_daily_autonomous_token_limit.map(i32::try_from).transpose()?)
                .bind(billing.payment_provider_customer_id.clone())
                .bind(billing.billing_marketplace.clone())
                .bind(billing.send_invoices_by_email)
                .bind(billing.finance_accounting_email.clone())
                .bind(billing.created_owner_name.clone())
                .bind(billing.created_owner_email.clone())
                .bind(project.failed_ai_balance_charge_notification_sent_to_owners)
                .bind(project.not_enabled_ai_notification_sent_to_owners)
                .execute(pool)
                .await?;
                for (table, state) in [
                    ("IncidentState", INCIDENT_STATE),
                    ("IncidentSeverity", INCIDENT_SEVERITY),
                    ("AlertSeverity", ALERT_SEVERITY),
                ] {
                    sqlx::query(sqlx::AssertSqlSafe(format!(
                        r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1, 1, $2, 'One', $3, '#000000', 1) ON CONFLICT DO NOTHING"#
                    )))
                    .bind(if id == PROJECT { state } else { Uuid::new_v4() })
                    .bind(id)
                    .bind(format!("{table}-{id}"))
                    .execute(pool)
                    .await?;
                }
                sqlx::query(
                    r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order") VALUES ($1, 1, $2, 'One', '#000000', 1) ON CONFLICT DO NOTHING"#,
                )
                .bind(if id == PROJECT { ALERT_STATE } else { Uuid::new_v4() })
                .bind(id)
                .execute(pool)
                .await?;
            }
        }
        Ok(())
    }

    /// Writes `provider` through the service, as Node's `LlmProviderService.create` writes one
    /// (its API key encrypted); a later one is newer.
    pub async fn add_provider(&self, provider: &LlmProviderRecord) -> TestResult {
        match &self.backing {
            Backing::Memory(store) => store.put_provider(provider.clone()),
            Backing::Postgres { service, .. } => {
                let row = json!({
                    "_id": provider.id.to_string(),
                    "projectId": provider.project_id.map(|id| id.to_string()),
                    "name": provider.name,
                    "description": provider.description,
                    "llmType": provider.llm_type,
                    "apiKey": provider.api_key,
                    "baseUrl": provider.base_url,
                    "modelName": provider.model_name,
                    "fastModelName": provider.fast_model_name,
                    "requestTimeoutInSeconds": provider.request_timeout_in_seconds,
                    "additionalParams": provider.additional_params,
                    "isGlobalLlm": provider.is_global_llm,
                    "isDefault": provider.is_default,
                    "costPerMillionTokensInUSDCents": provider.cost_per_million_tokens_in_usd_cents.unwrap_or(0),
                    "fastModelCostPerMillionTokensInUSDCents": provider.fast_model_cost_per_million_tokens_in_usd_cents,
                });
                let row = row
                    .as_object()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|(_, value)| !value.is_null())
                    .collect();
                let table =
                    ou_db_pg::metadata::find_table("LlmProvider").ok_or("no LlmProvider")?;
                service
                    .create(table, row, &InteractionProps::root(), Vec::new())
                    .await?;
                // Each provider is newer than the last.
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        }
        Ok(())
    }

    /// Writes the incident `id` of `project`, on PostgreSQL (an AI Log about it needs it).
    pub async fn add_incident(&self, id: Uuid, project: Uuid) -> TestResult {
        if let Backing::Postgres { pool, .. } = &self.backing {
            sqlx::query(
                r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId") VALUES ($1, 1, $2, 'Down', $3, $4, $5) ON CONFLICT DO NOTHING"#,
            )
            .bind(id)
            .bind(project)
            .bind(format!("incident-{id}"))
            .bind(INCIDENT_STATE)
            .bind(INCIDENT_SEVERITY)
            .execute(pool)
            .await?;
        }
        Ok(())
    }

    /// Writes the alert `id` of `project`, on PostgreSQL.
    pub async fn add_alert(&self, id: Uuid, project: Uuid) -> TestResult {
        if let Backing::Postgres { pool, .. } = &self.backing {
            sqlx::query(
                r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId") VALUES ($1, 1, $2, 'Firing', $3, $4) ON CONFLICT DO NOTHING"#,
            )
            .bind(id)
            .bind(project)
            .bind(ALERT_STATE)
            .bind(ALERT_SEVERITY)
            .execute(pool)
            .await?;
        }
        Ok(())
    }

    /// Writes the AI run `id` of `project`, started by an incident, an alert, both or neither.
    pub async fn add_run(&self, id: Uuid, project: Uuid, run: InMemoryRun) -> TestResult {
        match &self.backing {
            Backing::Memory(store) => store.put_run(id, run),
            Backing::Postgres { pool, .. } => {
                sqlx::query(
                    r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "triggeredByIncidentId", "triggeredByAlertId") VALUES ($1, 1, $2, 'Investigation', $3, $4)"#,
                )
                .bind(id)
                .bind(project)
                .bind(run.triggered_by_incident.then(Uuid::new_v4))
                .bind(run.triggered_by_alert.then(Uuid::new_v4))
                .execute(pool)
                .await?;
            }
        }
        Ok(())
    }

    /// Writes `log` as written at `at`, as Node's columns hold it.
    pub async fn add_log_at(&self, log: &LlmLogRecord, at: DateTime<Utc>) -> TestResult {
        match &self.backing {
            Backing::Memory(store) => {
                store.put_log_at(log.clone(), at);
            }
            Backing::Postgres { pool, .. } => {
                if let Some(incident) = log.incident_id {
                    self.add_incident(incident, log.project_id).await?;
                }
                if let Some(alert) = log.alert_id {
                    self.add_alert(alert, log.project_id).await?;
                }
                sqlx::query(
                    r#"INSERT INTO "LlmLog" ("version", "projectId", "status", "createdAt", "modelName", "totalTokens", "cachedInputTokens", "cacheCreationTokens", "costInUSDCents", "wasBilled", "feature", "incidentId", "alertId", "aiRunId") VALUES (1, $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)"#,
                )
                .bind(log.project_id)
                .bind(log.status.as_str())
                .bind(at)
                .bind(log.model_name.clone())
                .bind(i32::try_from(log.total_tokens)?)
                .bind(i32::try_from(log.cached_input_tokens)?)
                .bind(i32::try_from(log.cache_creation_tokens)?)
                .bind(i32::try_from(log.cost_in_usd_cents)?)
                .bind(log.was_billed)
                .bind(log.feature.clone())
                .bind(log.incident_id)
                .bind(log.alert_id)
                .bind(log.ai_run_id)
                .execute(pool)
                .await?;
            }
        }
        Ok(())
    }

    /// The AI Logs of `project`, oldest first, as their columns hold them.
    pub async fn logs_of(
        &self,
        project: Uuid,
    ) -> Result<Vec<LlmLogRecord>, Box<dyn std::error::Error>> {
        let pool = match &self.backing {
            Backing::Memory(store) => {
                return Ok(store
                    .logs()
                    .into_iter()
                    .filter(|log| log.project_id == project)
                    .collect());
            }
            Backing::Postgres { pool, .. } => pool,
        };
        let rows = sqlx::query(
            r#"SELECT "llmProviderId", "llmProviderName", "llmType", "modelName", "isGlobalProvider", "costInUSDCents", "costPerMillionTokensInUSDCents", "wasBilled", "status", "statusMessage", "feature", "requestPrompt", "responsePreview", "incidentId", "alertId", "scheduledMaintenanceId", "userId", "aiRunId", "requestStartedAt", "requestCompletedAt", "durationMs", "totalTokens", "completionTokens", "cachedInputTokens", "cacheCreationTokens" FROM "LlmLog" WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt""#,
        )
        .bind(project)
        .fetch_all(pool)
        .await?;
        rows.iter().map(|row| log_of_row(project, row)).collect()
    }

    /// Soft-deletes every AI Log of `project`, on PostgreSQL.
    pub async fn delete_logs(&self, project: Uuid) -> TestResult {
        if let Backing::Postgres { pool, .. } = &self.backing {
            sqlx::query(r#"UPDATE "LlmLog" SET "deletedAt" = now() WHERE "projectId" = $1"#)
                .bind(project)
                .execute(pool)
                .await?;
        }
        Ok(())
    }
}

/// An AI Log row of `project`, read back.
fn log_of_row(project: Uuid, row: &PgRow) -> Result<LlmLogRecord, Box<dyn std::error::Error>> {
    let whole = |column: &str| -> Result<i64, sqlx::Error> {
        Ok(i64::from(row.try_get::<i32, _>(column)?))
    };
    let status: String = row.try_get("status")?;
    let status = [
        LlmLogStatus::Success,
        LlmLogStatus::Error,
        LlmLogStatus::InsufficientBalance,
        LlmLogStatus::BudgetExceeded,
    ]
    .into_iter()
    .find(|known| known.as_str() == status)
    .ok_or_else(|| format!("an AI Log status OneUptime does not write: {status}"))?;
    Ok(LlmLogRecord {
        project_id: project,
        llm_provider_id: row.try_get("llmProviderId")?,
        llm_provider_name: row.try_get("llmProviderName")?,
        llm_type: row.try_get("llmType")?,
        model_name: row.try_get("modelName")?,
        is_global_provider: row.try_get("isGlobalProvider")?,
        cost_in_usd_cents: whole("costInUSDCents")?,
        cost_per_million_tokens_in_usd_cents: row
            .try_get::<Option<i32>, _>("costPerMillionTokensInUSDCents")?
            .map(i64::from),
        was_billed: row.try_get("wasBilled")?,
        status,
        status_message: row.try_get("statusMessage")?,
        feature: row.try_get("feature")?,
        request_prompt: row.try_get("requestPrompt")?,
        response_preview: row.try_get("responsePreview")?,
        incident_id: row.try_get("incidentId")?,
        alert_id: row.try_get("alertId")?,
        scheduled_maintenance_id: row.try_get("scheduledMaintenanceId")?,
        user_id: row.try_get("userId")?,
        ai_run_id: row.try_get("aiRunId")?,
        request_started_at: row.try_get("requestStartedAt")?,
        request_completed_at: row.try_get("requestCompletedAt")?,
        duration_ms: row.try_get::<Option<i32>, _>("durationMs")?.map(i64::from),
        total_tokens: whole("totalTokens")?,
        completion_tokens: whole("completionTokens")?,
        cached_input_tokens: whole("cachedInputTokens")?,
        cache_creation_tokens: whole("cacheCreationTokens")?,
    })
}

/// A provider with an id and name.
pub fn provider(name: &str, project_id: Option<Uuid>) -> LlmProviderRecord {
    LlmProviderRecord {
        id: Uuid::new_v4(),
        project_id,
        name: Some(name.to_string()),
        llm_type: Some("OpenAI".to_string()),
        model_name: Some("gpt-test".to_string()),
        ..LlmProviderRecord::default()
    }
}
