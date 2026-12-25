//! The logs of a source that names nothing but a service, filed under that telemetry service
//! (`OTelIngestService.telemetryServiceFromName`): the syslog a probe forwards, read by its
//! project's drop filters, scrub rules and pipelines, as Node's `ProbeSyslogIngestService` read it
//! (`getLogProcessingContext`, `buildLogRow`), and what OneUptime itself writes ([`NamedLogFiler`]).

use crate::auth::BudgetSignal;
use crate::correlation::{entity_key, EntityType};
use crate::drop_filter_drops::DropFilterSignal;
use crate::entity_registry::{extract_registry_entities, reconcile_entities_in_pg};
use crate::otlp_codec::{
    format_retention_date, LogItemV3, ScalarEntityKeys, SecurityAddressVaultV1, SecurityUserVaultV1,
};
use crate::otlp_http::{
    count_dropped, OtlpIngestService, PipelineConfigProvider, ProjectPipelineConfig,
};
use crate::pipeline_config::PgPipelineConfigProvider;
use crate::pipelines::{
    CompiledDropFilter, CompiledScrubRule, LogDropFilterService, LogPipelineService,
    LogScrubRuleService, ScrubRulesUnreadableError, ScrubSidecars,
};
use crate::security_vault::{
    flush_security_vaults, spawn_bounded_vault_flush, SecurityVaultSignal,
};
use crate::service_resolution::{
    log_severity_retention_bucket, resolve_telemetry_retention_days, PgTelemetryServiceStore,
    ServiceResolutionError, TelemetryPillar, TelemetryServiceResolver, SERVICE_ENTITY_TYPE,
};
use crate::syslog_raw_copies;
use crate::telemetry_config::TelemetryConfigVersions;
use crate::ttl_cache::{CacheClock, SystemClock};
use crate::wal_writer::WalBatchWriter;
use chrono::{DateTime, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend, PubSubBackend, ValkeyCacheBackend};
use ou_model_hooks::DashboardUrl;
use ou_network_events::{mark_network_event, NetworkEventAttribute};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

/// How many answers a process without a Valkey keeps of what it would share.
const SHARED_ANSWERS_KEPT: u64 = 20_000;

/// The telemetry service a name-only source's logs are filed under (`TelemetryServiceMetadata`):
/// its `Service` row, the one entity key such a source can see, and how long its logs are kept.
#[derive(Debug, Clone, PartialEq)]
pub struct NamedService {
    /// The `Service` row's id.
    pub service_id: String,
    /// The name the logs are filed under.
    pub service_name: String,
    /// `keyForService`: the service's own entity key.
    pub entity_key: String,
    /// The service's own retention, in days.
    pub retain_telemetry_data_for_days: Option<i64>,
    /// The service's own per-signal retention.
    pub telemetry_retention_config: Option<Value>,
}

impl NamedService {
    /// Files `log` under the service: the service as its entity, the service's entity key as
    /// its only one, and `oneuptime.service.id` and `oneuptime.service.name` among its
    /// attributes (`getAttributesForServiceIdAndServiceName`).
    pub fn file(&self, log: &mut LogItemV3) {
        log.primary_entity_id = self.service_id.clone();
        log.primary_entity_type = Some(SERVICE_ENTITY_TYPE.to_string());
        log.entity_keys = vec![self.entity_key.clone()];
        log.scalar_entity_keys = ScalarEntityKeys {
            service_entity_key: self.entity_key.clone(),
            ..ScalarEntityKeys::default()
        };
        log.attributes
            .insert("oneuptime.service.id".to_string(), self.service_id.clone());
        log.attributes.insert(
            "oneuptime.service.name".to_string(),
            self.service_name.clone(),
        );
        log.attribute_keys = log.attributes.keys().cloned().collect();
    }
}

/// How many days a log of `service` at `severity_text` (`severity_number`) is kept in `project`
/// (`resolveTelemetryRetentionInDays` for the logs pillar, by the log's severity): the service's
/// own setting, else the project's, held to the project's cap.
fn log_retention_days(
    project: &ProjectPipelineConfig,
    service: &NamedService,
    severity_text: &str,
    severity_number: i32,
) -> i64 {
    let bucket = log_severity_retention_bucket(severity_text, severity_number);
    resolve_telemetry_retention_days(
        TelemetryPillar::Logs,
        Some(bucket),
        service.telemetry_retention_config.as_ref(),
        service.retain_telemetry_data_for_days,
        project.project_retention_config.as_ref(),
        (project.retention_days > 0).then_some(project.retention_days),
        project.max_retention_days,
    )
}

/// Files the logs that OneUptime itself writes, such as those of the SNMP traps it took, under a
/// service.
#[derive(Clone)]
pub struct NamedLogFiler {
    services: Arc<TelemetryServiceResolver>,
    projects: Arc<dyn PipelineConfigProvider>,
}

impl fmt::Debug for NamedLogFiler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NamedLogFiler").finish_non_exhaustive()
    }
}

impl NamedLogFiler {
    /// One that knows what `ingest` knows of the services and the projects.
    pub fn of(ingest: &OtlpIngestService) -> Self {
        Self {
            services: Arc::clone(&ingest.service_resolver),
            projects: Arc::clone(&ingest.pipeline_config),
        }
    }

    /// One for a process that takes no telemetry itself.
    pub fn new(
        pool: PgPool,
        valkey: Option<Arc<ValkeyCacheBackend>>,
        dashboard_url: DashboardUrl,
    ) -> Self {
        let clock: Arc<dyn CacheClock> = Arc::new(SystemClock);
        let cache = valkey.clone().map(|valkey| valkey as Arc<dyn CacheBackend>);
        let pubsub = valkey
            .clone()
            .map(|valkey| valkey as Arc<dyn PubSubBackend>);
        let versions = TelemetryConfigVersions::new(cache.clone(), pubsub, Arc::clone(&clock));
        let projects = PgPipelineConfigProvider::new(pool.clone(), Arc::new(versions), clock);
        let services = PgTelemetryServiceStore::new(pool)
            .with_valkey(valkey)
            .with_dashboard_url(dashboard_url.clone());
        let shared = cache.unwrap_or_else(|| Arc::new(LocalCacheBackend::new(SHARED_ANSWERS_KEPT)));
        let services = TelemetryServiceResolver::new(Arc::new(services), shared);
        Self {
            services: Arc::new(services.with_dashboard_url(dashboard_url)),
            projects: Arc::new(projects),
        }
    }

    /// Files `log` under its project's service `service_name`, which is made when there is none:
    /// for how many days it is kept there.
    pub async fn file(
        &self,
        log: &mut LogItemV3,
        service_name: &str,
        now: DateTime<Utc>,
    ) -> Result<i64, ServiceResolutionError> {
        let service = self
            .services
            .telemetry_service_from_name(&log.project_id, service_name, now)
            .await?;
        let project = self
            .projects
            .get_project_config(&log.project_id, BudgetSignal::Logs)
            .await;
        service.file(log);
        Ok(log_retention_days(
            &project,
            &service,
            &log.severity_text,
            log.severity_number,
        ))
    }
}

#[derive(Debug, Default)]
struct NamedLogVaultBuffer {
    address_rows: Vec<SecurityAddressVaultV1>,
    user_rows: Vec<SecurityUserVaultV1>,
}

/// A project's log processing for one batch (`LogProcessingContext`): its drop filters, its
/// scrub rules and its pipelines, read once, and how long its logs are kept.
#[derive(Debug)]
pub struct NamedLogProcessing {
    project_id: String,
    config: ProjectPipelineConfig,
    drop_filters: Vec<CompiledDropFilter>,
    scrub_rules: Vec<CompiledScrubRule>,
    capture_addresses: bool,
    capture_users: bool,
    vault_buffer: Mutex<NamedLogVaultBuffer>,
    wal_writer: Arc<WalBatchWriter>,
    pg_pool: Option<PgPool>,
}

impl NamedLogProcessing {
    /// Explicitly flushes accumulated `SecurityAddressVaultV1` and `SecurityUserVaultV1` rows
    /// for this batch into the WAL writer (awaited). Calling this drains the buffer so `Drop`
    /// will not flush a second time.
    pub async fn flush_vaults(&self) {
        let (address_rows, user_rows) = {
            let mut guard = self.vault_buffer.lock();
            (
                std::mem::take(&mut guard.address_rows),
                std::mem::take(&mut guard.user_rows),
            )
        };
        if address_rows.is_empty() && user_rows.is_empty() {
            return;
        }
        flush_security_vaults(
            self.wal_writer.as_ref(),
            self.pg_pool.as_ref(),
            &self.project_id,
            &address_rows,
            &user_rows,
        )
        .await;
    }

    /// How many days a log of `service` at `severity_text` (`severity_number`) is kept.
    pub fn retention_days(
        &self,
        service: &NamedService,
        severity_text: &str,
        severity_number: i32,
    ) -> i64 {
        log_retention_days(&self.config, service, severity_text, severity_number)
    }
}

impl Drop for NamedLogProcessing {
    fn drop(&mut self) {
        let (address_rows, user_rows) = {
            let guard = self.vault_buffer.get_mut();
            (
                std::mem::take(&mut guard.address_rows),
                std::mem::take(&mut guard.user_rows),
            )
        };
        if address_rows.is_empty() && user_rows.is_empty() {
            return;
        }
        spawn_bounded_vault_flush(
            Arc::clone(&self.wal_writer),
            self.pg_pool.clone(),
            self.project_id.clone(),
            address_rows,
            user_rows,
        );
    }
}

impl TelemetryServiceResolver {
    /// The service `service_name` of `project_id` that a name-only source files its logs under
    /// (`telemetryServiceFromName`): found or created and seen, its single entity reconciled
    /// into the project's inventory at most once a fence's window.
    pub async fn telemetry_service_from_name(
        &self,
        project_id: &str,
        service_name: &str,
        now: DateTime<Utc>,
    ) -> Result<NamedService, ServiceResolutionError> {
        let resolution = self.resolve_named_service(project_id, service_name).await?;
        let identity = BTreeMap::from([("service.name".to_string(), service_name.to_string())]);
        let key = entity_key(project_id, EntityType::Service, &identity);
        // Name-only sources never go through the resource resolver, which registers the
        // entities a batch names: the service is registered here, on the same fence.
        if let Some(pool) = self.pg_pool() {
            let entities = extract_registry_entities(
                project_id,
                &identity,
                &[],
                SERVICE_ENTITY_TYPE,
                &resolution.service_id,
                &BTreeMap::new(),
            );
            if !entities.is_empty() && self.claim_entity_registry_fence(project_id, &key).await {
                reconcile_entities_in_pg(pool, project_id, &entities, &[], now).await;
            }
        }
        Ok(NamedService {
            service_id: resolution.service_id,
            service_name: service_name.to_string(),
            entity_key: key,
            retain_telemetry_data_for_days: resolution.retain_telemetry_data_for_days,
            telemetry_retention_config: resolution.telemetry_retention_config,
        })
    }
}

impl OtlpIngestService {
    /// `project_id`'s drop filters, scrub rules and pipelines for logs, read for one batch
    /// (`getLogProcessingContext`). Refused when the project's scrub rules cannot be read
    /// (#12550): its logs are not stored without them. Drop filters and pipelines that cannot be
    /// read are none, as on Node.
    pub async fn named_log_processing(
        &self,
        project_id: &str,
    ) -> Result<NamedLogProcessing, ScrubRulesUnreadableError> {
        let scrub_rules =
            LogScrubRuleService::load_compiled(self.scrub_store.as_ref(), project_id).await?;
        let config = self
            .pipeline_config
            .get_project_config(project_id, BudgetSignal::Logs)
            .await;
        let drop_filters = LogDropFilterService::compile(
            config.log_drop_filters.clone(),
            config.security_events_reads_logs,
        );
        let (capture_addresses, capture_users) = self
            .vault_capture_flags(
                project_id,
                SecurityVaultSignal::Log,
                &scrub_rules,
                config.security_events_reads_logs,
            )
            .await;
        Ok(NamedLogProcessing {
            project_id: project_id.to_string(),
            config,
            drop_filters,
            scrub_rules,
            capture_addresses,
            capture_users,
            vault_buffer: Mutex::new(NamedLogVaultBuffer::default()),
            wal_writer: Arc::clone(&self.wal_writer),
            pg_pool: self.service_resolver.pg_pool().cloned(),
        })
    }

    /// The processing stage of `buildLogRow`, in the order the OTLP and HTTP syslog paths read
    /// a log: its project's drop filters (`None` when one discards it), then its scrub rules -
    /// the syslog raw copies put together again from what they left of each part
    /// ([`syslog_raw_copies::scrub_log`]) - then its pipelines.
    pub fn process_named_log(
        &self,
        processing: &NamedLogProcessing,
        mut log: LogItemV3,
        now: DateTime<Utc>,
        sidecars: &mut ScrubSidecars,
    ) -> Option<LogItemV3> {
        if let Some(filter) =
            LogDropFilterService::dropping_filter(&log, &processing.drop_filters, rand::random)
        {
            count_dropped(DropFilterSignal::Logs, &processing.project_id, filter);
            return None;
        }
        if !processing.scrub_rules.is_empty() {
            let secret = self.encryption_secret.as_str();
            let mut row_sidecars =
                ScrubSidecars::for_vaults(processing.capture_addresses, processing.capture_users);
            syslog_raw_copies::scrub_log(&mut log, &mut |row: &mut LogItemV3| {
                LogScrubRuleService::scrub_log(
                    row,
                    &processing.scrub_rules,
                    secret,
                    now,
                    &mut row_sidecars,
                );
            });
            sidecars.value_counts.extend(row_sidecars.value_counts);
            if !row_sidecars.address_vault.is_empty() || !row_sidecars.user_vault.is_empty() {
                let mut buf = processing.vault_buffer.lock();
                for entry in &row_sidecars.address_vault {
                    buf.address_rows.push(entry.clone());
                }
                for entry in &row_sidecars.user_vault {
                    buf.user_rows.push(entry.clone());
                }
                sidecars.address_vault.extend(row_sidecars.address_vault);
                sidecars.user_vault.extend(row_sidecars.user_vault);
            }
        }
        if !processing.config.log_pipelines.is_empty() {
            LogPipelineService::process_log(&mut log, &processing.config.log_pipelines);
        }
        log.attribute_keys = log.attributes.keys().cloned().collect();
        Some(log)
    }
}

/// Completes the log of a network device, read by its project's pipelines, as a network event: an
/// event a pipeline named is one like a built-in one ([`mark_network_event`]). `device` is which
/// device it is about.
pub fn complete_network_event(log: &mut LogItemV3, device: Option<&str>) {
    if !log
        .attributes
        .contains_key(NetworkEventAttribute::Name.key())
    {
        return;
    }
    let mut attributes: Map<String, Value> = log
        .attributes
        .iter()
        .map(|(key, text)| (key.clone(), Value::from(text.as_str())))
        .collect();
    if !mark_network_event(&mut attributes, device) {
        return;
    }
    for (key, value) in attributes {
        if let Value::String(text) = value {
            log.attributes.insert(key, text);
        }
    }
    log.attribute_keys = log.attributes.keys().cloned().collect();
}

/// The date a log stored `now` is kept until, `days` from now.
pub fn named_log_retention_date(now: DateTime<Utc>, days: i64) -> String {
    format_retention_date(now, days)
}
