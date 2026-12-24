//! What an investigation is told that `ou-ai` cannot read itself
//! ([`ou_ai::investigation_facts`]): the security cases that name what an incident affects are
//! `ou-domain-platform`'s, and the state of an OpenStack cloud is `ou-domain-core`'s. The server
//! installs them as it starts, in every role (`features::shared_wiring`).

use async_trait::async_trait;
use chrono::Utc;
use ou_ai::investigation_facts::{
    InvestigatedRecord, InvestigationFacts, NamingSecurityCase, OpenStackFacts,
};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{PgService, ReadAudience};
use ou_domain_core::openstack_investigation;
use ou_domain_platform::security_incident_security::cases_naming_what_it_affects;
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// Reads them from the server's own databases.
#[derive(Debug)]
pub struct ServerInvestigationFacts {
    /// Reads records for whoever may see the investigated one.
    pub service: Arc<PgService>,
    /// The database.
    pub pool: PgPool,
    /// The telemetry.
    pub clickhouse: ClickHouseClient,
}

/// A name that somebody else wrote, fit to be put before a model.
fn clean(text: &str, limit: usize) -> String {
    ou_ai::prompt_text::field(Some(text), limit, None)
}

#[async_trait]
impl InvestigationFacts for ServerInvestigationFacts {
    async fn security_cases_naming(
        &self,
        incident_id: Uuid,
        audience: &ReadAudience,
    ) -> Result<Vec<NamingSecurityCase>, String> {
        let props = audience.read_props();
        let cases = cases_naming_what_it_affects(
            &self.service,
            &self.pool,
            audience.project_id,
            incident_id,
            &props,
        );
        let cases = cases.await.map_err(|error| error.to_string())?;
        serde_json::from_value(Value::Array(cases)).map_err(|error| error.to_string())
    }

    async fn openstack(&self, record: InvestigatedRecord<'_>) -> OpenStackFacts {
        let resources: Vec<openstack_investigation::LinkedResource<'_>> = record
            .resources
            .iter()
            .map(|resource| openstack_investigation::LinkedResource {
                model: resource.model,
                id: resource.id,
                name: &resource.name,
                described: &resource.described,
            })
            .collect();
        let reads = openstack_investigation::Reads {
            service: &self.service,
            pool: &self.pool,
            clickhouse: Some(&self.clickhouse),
            clean,
        };
        let about = openstack_investigation::InvestigatedRecord {
            project_id: record.audience.project_id,
            audience: record.audience,
            resources: &resources,
            series_labels: record.series_labels,
            monitor_steps: record.monitor_steps,
        };
        let told = openstack_investigation::read(reads, about, Utc::now()).await;
        OpenStackFacts {
            text: told.text,
            part_id: told.part_id,
        }
    }
}
