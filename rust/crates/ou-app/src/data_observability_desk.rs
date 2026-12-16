//! A Database Agent's Data Observability conversation (#11148), served on the runbook ingest's
//! `/resource-ai-agent-ingest/data-observability/{work,result}` (and the host agent's twins)
//! with the server's half of Node's `DataObservabilityAgentCollect`
//! (`ou_domain_platform::data_observability::database_agents`).

use async_trait::async_trait;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::PgService;
use ou_domain_platform::data_observability::database_agents::{
    accept_result, hand_out_work, keep_agent_posture, read_database_agent, AgentCollectContext,
};
use ou_domain_platform::data_observability::metric_rows::{
    ClickHouseMetricRowsWriter, MetricCatalog,
};
use ou_domain_platform::data_observability::table_health_ingest::NoWatchedTableLimit;
use ou_runbook::DatabaseAgentDataObservability;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// Why a report comes from no agent of the project.
const NO_SUCH_AGENT: &str = "Data store not found.";

/// The server's half of the conversation: the agent's work handed out of the project's
/// stores, and its reports recorded as a worker's collection is.
#[derive(Debug, Clone)]
pub struct DataObservabilityDesk {
    pool: PgPool,
    service: Arc<PgService>,
    writer: ClickHouseMetricRowsWriter,
}

impl DataObservabilityDesk {
    /// Answers on `pool`, writing through `service`, metric rows to `clickhouse`.
    pub fn new(
        pool: PgPool,
        service: Arc<PgService>,
        clickhouse: ClickHouseClient,
        valkey: Option<Arc<ou_cache::ValkeyCacheBackend>>,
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
            pool,
            service,
            writer,
        }
    }

    fn context(&self) -> AgentCollectContext<'_> {
        AgentCollectContext {
            pool: &self.pool,
            service: &self.service,
            writer: &self.writer,
            watched_tables: &NoWatchedTableLimit,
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

    async fn keep_posture(&self, agent_id: Uuid, posture: Option<&Value>) {
        keep_agent_posture(&self.pool, agent_id, posture).await;
    }
}
