//! The telemetry pipeline's service as other routes need it to file what they take in under the
//! project's services: over services made up as they are named, or over PostgreSQL's.

use async_trait::async_trait;
use ou_cache::LocalCacheBackend;
use ou_db_ch::WalConfig;
use ou_telemetry::auth::{
    InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder, InMemoryRpmLimiter,
    TelemetryIngestionSwitch,
};
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{
    ServiceResolution, ServiceResolutionError, TelemetryServiceResolver, TelemetryServiceStore,
};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use parking_lot::Mutex;
use std::sync::Arc;
use tempfile::TempDir;
use uuid::Uuid;

pub struct Pipeline {
    pub service: Arc<OtlpIngestService>,
    /// The ingestion keys OTLP requests are sent with: none, until the test adds one.
    pub keys: Arc<InMemoryKeyStore>,
    /// What each project says of its telemetry: nothing, until the test sets it.
    pub projects: Arc<InMemoryPipelineConfigProvider>,
    /// What each project hides in it: nothing, until the test sets it.
    pub scrub_rules: Arc<InMemoryScrubRuleStore>,
    _log: TempDir,
}

impl Pipeline {
    pub fn over(
        services: Arc<dyn TelemetryServiceStore>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let log = tempfile::tempdir()?;
        let keys = Arc::new(InMemoryKeyStore::default());
        let projects = Arc::new(InMemoryPipelineConfigProvider::new());
        let scrub_rules = Arc::new(InMemoryScrubRuleStore::new());
        let service = OtlpIngestService {
            switch: Arc::new(TelemetryIngestionSwitch::new(false)),
            key_lookup: Arc::clone(&keys) as _,
            rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
            shedder: Arc::new(InMemoryQueueShedder::new()),
            budget_gate: Arc::new(InMemoryBudgetGate::new()),
            scrub_store: Arc::clone(&scrub_rules) as _,
            pipeline_config: Arc::clone(&projects) as _,
            wal_writer: Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
                WalConfig::new(log.path()),
            ))?),
            encryption_secret: "pipeline-of-a-test".to_string(),
            max_wire_bytes: 16 * 1024 * 1024,
            max_decompressed_bytes: 64 * 1024 * 1024,
            service_resolver: Arc::new(TelemetryServiceResolver::new(
                services,
                Arc::new(LocalCacheBackend::new(1_000)),
            )),
        };
        Ok(Self {
            service: Arc::new(service),
            keys,
            projects,
            scrub_rules,
            _log: log,
        })
    }

    /// Over [`NamedServices`].
    pub fn in_memory() -> Result<Self, Box<dyn std::error::Error>> {
        Self::over(Arc::new(NamedServices::default()))
    }
}

/// Services made as they are named, without settings of their own.
#[derive(Default)]
pub struct NamedServices(Mutex<Vec<(String, String)>>);

impl NamedServices {
    fn at(index: usize) -> ServiceResolution {
        ServiceResolution {
            service_id: Uuid::from_u128(index as u128 + 1).to_string(),
            retain_telemetry_data_for_days: None,
            telemetry_retention_config: None,
        }
    }
}

#[async_trait]
impl TelemetryServiceStore for NamedServices {
    async fn find_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        let named = self.0.lock();
        let index = named
            .iter()
            .position(|(project, name)| project == project_id && name == service_name);
        Ok(index.map(Self::at))
    }

    async fn create_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        let mut named = self.0.lock();
        named.push((project_id.to_string(), service_name.to_string()));
        Ok(Self::at(named.len() - 1))
    }
}
