//! What an investigation is told that `ou-ai` cannot read itself
//! ([`ou_ai::investigation_facts`]): the security cases that name what an incident affects and what
//! is next to the data of an alert are `ou-domain-platform`'s, the state of an OpenStack cloud and
//! what was changed in a cloud account are `ou-domain-core`'s. The server installs them as it
//! starts, in every role (`features::shared_wiring`).

use async_trait::async_trait;
use chrono::Utc;
use ou_ai::investigation_facts::{
    InvestigatedClouds, InvestigatedRecord, InvestigationFacts, NamingSecurityCase, OpenStackFacts,
};
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{PgService, ReadAudience};
use ou_domain_core::cloud_reads::look_back::{self, LookBackDeps, LOOK_BACK_MAX_DURATION};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::openstack_investigation;
use ou_domain_platform::data_observability::alert_investigation;
use ou_domain_platform::security_incident_security::cases_naming_what_it_affects;
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

use crate::datastores::Datastores;
use crate::keys;

/// Reads them from the server's own databases, and a cloud's changes from the cloud.
#[derive(Debug)]
pub struct ServerInvestigationFacts {
    /// Reads records for whoever may see the investigated one.
    pub service: Arc<PgService>,
    /// The database.
    pub pool: PgPool,
    /// The telemetry.
    pub clickhouse: ClickHouseClient,
    /// Reads the clouds; none on a server without their clients.
    pub clouds: Option<LookBackDeps>,
}

/// What the changes of the projects' clouds are read with, on `datastores` and set up from `env`.
pub(crate) fn cloud_changes(env: &EnvSource, datastores: &Datastores) -> Option<LookBackDeps> {
    let checks = Some(datastores.cache_backend());
    let clouds = Clouds::new(Arc::new(env.clone()), checks).inspect_err(|error| {
        tracing::warn!(%error, "An investigation cannot read what was changed in a cloud account");
    });
    Some(LookBackDeps {
        pool: datastores.postgres.clone(),
        clickhouse: datastores.clickhouse.clone(),
        clouds: clouds.ok()?,
        claims: datastores.atomic_cache(),
        cache: datastores.cache_backend(),
        env: env.clone(),
        encryption_secret: keys::encryption_secret(env),
        previous_encryption_secret: env.previous_encryption_secret(),
        max_duration: LOOK_BACK_MAX_DURATION,
    })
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

    async fn read_cloud_changes(&self, clouds: InvestigatedClouds<'_>) -> bool {
        let Some(deps) = &self.clouds else {
            return false;
        };
        let about = look_back::InvestigatedClouds {
            project_id: clouds.project_id,
            record_id: clouds.record_id,
            cloud_resource_ids: clouds.cloud_resource_ids,
            since: clouds.since,
            until: clouds.until,
        };
        let read = look_back::read_clouds_of_record(deps, about).await;
        tracing::debug!(
            record_id = %clouds.record_id, connections = read.connections, stored = read.recorded,
            "The clouds of an investigated record were read for their changes"
        );
        !read.may_miss_changes
    }

    async fn data_alert(&self, alert_id: Uuid, audience: &ReadAudience) -> Result<String, String> {
        let reads = alert_investigation::Reads {
            service: &self.service,
            pool: &self.pool,
            clickhouse: &self.clickhouse,
        };
        let told = alert_investigation::describe(reads, audience, alert_id, Utc::now()).await;
        told.map_err(|error| error.to_string())
    }
}
