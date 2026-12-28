//! Data Observability's conversations with those who read a customer's databases where the
//! customer runs them: a Database Agent (#11148), on the runbook ingest's
//! `/resource-ai-agent-ingest/data-observability/{work,result}` (and the host agent's twins),
//! with the server's half of Node's `DataObservabilityAgentCollect`
//! (`ou_domain_platform::data_observability::database_agents`), and a custom probe (#17693), on
//! the probe ingest's `/probe/data-observability/work`
//! (`ou_domain_platform::data_observability::probe_collections`), whose reports a worker records
//! from their queue.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_billing::{BillingService, BillingSettings, ProductType};
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::PgService;
use ou_domain_platform::data_observability::database_agents::{
    accept_result, hand_out_work, read_database_agent, AgentCollectContext,
};
use ou_domain_platform::data_observability::metric_rows::{
    ClickHouseMetricRowsWriter, MetricCatalog,
};
use ou_domain_platform::data_observability::probe_collections::{
    hand_out_work_to_probe, next_collection_due_at,
};
use ou_domain_platform::data_observability::watched_tables::{
    PaysAsItGoes, WatchedTableBilling, WatchedTablePricing, WatchedTableRoomOf,
};
use ou_ingest::probe_ingest::ProbeDataObservability;
use ou_runbook::DatabaseAgentDataObservability;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// Why a report comes from no agent of the project.
const NO_SUCH_AGENT: &str = "Data store not found.";

/// What the install charges for Data Observability's watched tables (`WatchedTableLimit`):
/// billing on (`BILLING_ENABLED`), their price named (`WATCHED_TABLE_STRIPE_PRICE_ID`, or on a
/// test key the test one), their rates, and how a project's way to pay is read where billing is
/// on - what the collections, the daily count and the watched tables' page all decide by.
pub fn watched_table_billing(
    env: &EnvSource,
    database: &crate::database::AppDatabase,
) -> WatchedTableBilling {
    let billing_enabled = crate::billing_enabled(env);
    let settings = BillingSettings::new(
        billing_enabled,
        env.get("BILLING_PRIVATE_KEY").unwrap_or_default(),
        env.get("WATCHED_TABLE_STRIPE_PRICE_ID").unwrap_or_default(),
    );
    let mut warnings = Vec::new();
    let pricing = WatchedTablePricing::from_env(env, &mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    WatchedTableBilling {
        billing_enabled,
        has_price: BillingService::new(settings, None)
            .has_metered_plan_price_id(ProductType::WatchedTables),
        pricing,
        pays_as_it_goes: database
            .payg_admission()
            .map(|admission| admission as Arc<dyn PaysAsItGoes>),
    }
}

/// The server's half of both conversations: the work handed out of the project's stores, and an
/// agent's reports recorded as a worker's collection is.
#[derive(Clone)]
pub struct DataObservabilityDesk {
    pool: PgPool,
    service: Arc<PgService>,
    cache: Arc<dyn CacheBackend>,
    writer: ClickHouseMetricRowsWriter,
    watched_tables: WatchedTableRoomOf,
}

impl std::fmt::Debug for DataObservabilityDesk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataObservabilityDesk")
            .finish_non_exhaustive()
    }
}

impl DataObservabilityDesk {
    /// Answers on `pool`, writing through `service`, metric rows to `clickhouse`, adding new
    /// tables as `watched_tables` lets a project add them. Whose turn it is among a database's
    /// tables is kept in `cache`.
    pub fn new(
        pool: PgPool,
        service: Arc<PgService>,
        cache: Arc<dyn CacheBackend>,
        clickhouse: ClickHouseClient,
        valkey: Option<Arc<ou_cache::ValkeyCacheBackend>>,
        watched_tables: WatchedTableBilling,
    ) -> Self {
        let writer = ClickHouseMetricRowsWriter::new(
            clickhouse,
            Some(MetricCatalog {
                pool: pool.clone(),
                service: Arc::clone(&service),
                valkey,
            }),
        );
        Self {
            watched_tables: WatchedTableRoomOf {
                pool: pool.clone(),
                billing: watched_tables,
            },
            pool,
            service,
            cache,
            writer,
        }
    }

    fn context(&self) -> AgentCollectContext<'_> {
        AgentCollectContext {
            pool: &self.pool,
            service: &self.service,
            cache: self.cache.as_ref(),
            writer: &self.writer,
            watched_tables: &self.watched_tables,
        }
    }
}

#[async_trait]
impl DatabaseAgentDataObservability for DataObservabilityDesk {
    async fn work(&self, agent_id: Uuid, project_id: Uuid) -> Result<Value, String> {
        let Some(agent) = read_database_agent(&self.pool, agent_id, project_id)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(json!({ "stores": [] }));
        };
        let work = hand_out_work(&self.context(), &agent).await?;
        Ok(json!({ "stores": work }))
    }

    async fn result(
        &self,
        agent_id: Uuid,
        project_id: Uuid,
        body: &Value,
    ) -> Result<Result<Value, String>, String> {
        let Some(agent) = read_database_agent(&self.pool, agent_id, project_id)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(Err(NO_SUCH_AGENT.to_string()));
        };
        accept_result(&self.context(), &agent, body).await
    }
}

#[async_trait]
impl ProbeDataObservability for DataObservabilityDesk {
    async fn work(&self, probe_id: Uuid, now: DateTime<Utc>) -> Result<Vec<Value>, String> {
        hand_out_work_to_probe(&self.context(), probe_id, now).await
    }

    async fn next_due_at(
        &self,
        probe_id: Uuid,
        after: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>, String> {
        next_collection_due_at(&self.pool, probe_id, after)
            .await
            .map_err(|error| error.to_string())
    }
}
