//! The logs of a source that names nothing but a service, filed under that telemetry service
//! (`OTelIngestService.telemetryServiceFromName`): the syslog a probe forwards, and the logs that
//! OneUptime itself writes for a project, such as those of the SNMP traps it took.
//!
//! There is one way for all of them, which is that of the logs a project sends: its drop filters,
//! its scrub rules and its pipelines read each, in this order ([`NamedLogProcessing::file`]).

use crate::auth::BudgetSignal;
use crate::correlation::{entity_key, EntityType};
use crate::drop_filter_drops::DropFilterSignal;
use crate::entity_registry::{extract_registry_entities, reconcile_entities_in_pg};
use crate::long_readings::{read_now, times_of_mappings, times_read_by, RulesTurn, TO_COMPILE};
use crate::otlp_codec::{
    format_retention_date, LogItemV3, ScalarEntityKeys, SecurityAddressVaultV1, SecurityUserVaultV1,
};
use crate::otlp_http::{
    count_dropped, IngestProcessError, OtlpIngestService, PipelineConfigProvider,
    ProjectPipelineConfig,
};
use crate::pipeline_config::PgPipelineConfigProvider;
use crate::pipelines::{
    bytes_of_log, CompiledDropFilter, CompiledPipeline, CompiledScrubRule, LogDropFilterService,
    LogPipeline, LogPipelineService, LogScrubRuleService, ScrubRuleStore, ScrubSidecars,
};
use crate::scrub_rules::PgScrubRuleStore;
#[cfg(any(test, feature = "testkit"))]
use crate::security_vault::flush_security_vaults;
use crate::security_vault::{
    spawn_bounded_vault_flush, vault_capture_flags, SecurityVaultSignal, VaultStore,
};
use crate::service_resolution::{
    log_severity_retention_bucket, resolve_telemetry_retention_days, PgTelemetryServiceStore,
    ServiceResolutionError, TelemetryPillar, TelemetryServiceResolver, SERVICE_ENTITY_TYPE,
    SERVICE_NAME_STAMP,
};
use crate::syslog_raw_copies;
use crate::telemetry_config::TelemetryConfigVersions;
use crate::ttl_cache::{CacheClock, SystemClock};
use chrono::{DateTime, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend, PubSubBackend, ValkeyCacheBackend};
use ou_db_ch::ClickHouseClient;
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
    fn file(&self, log: &mut LogItemV3) {
        log.primary_entity_id = self.service_id.clone();
        log.primary_entity_type = Some(SERVICE_ENTITY_TYPE.to_string());
        log.entity_keys = vec![self.entity_key.clone()];
        log.scalar_entity_keys = ScalarEntityKeys {
            service_entity_key: self.entity_key.clone(),
            ..ScalarEntityKeys::default()
        };
        log.attributes
            .insert("oneuptime.service.id".to_string(), self.service_id.clone());
        log.attributes
            .insert(SERVICE_NAME_STAMP.to_string(), self.service_name.clone());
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

/// Files the logs that name nothing but a service, as their project keeps the logs it sends.
#[derive(Clone)]
pub struct NamedLogFiler {
    services: Arc<TelemetryServiceResolver>,
    projects: Arc<dyn PipelineConfigProvider>,
    scrub_rules: Arc<dyn ScrubRuleStore>,
    encryption_secret: String,
    vaults: Arc<dyn VaultStore>,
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
            scrub_rules: Arc::clone(&ingest.scrub_store),
            encryption_secret: ingest.encryption_secret.clone(),
            vaults: ingest.wal_writer.clone(),
        }
    }

    /// One for a process that takes no telemetry itself.
    pub fn new(
        pool: PgPool,
        valkey: Option<Arc<ValkeyCacheBackend>>,
        clickhouse: ClickHouseClient,
        encryption_secret: String,
        dashboard_url: DashboardUrl,
    ) -> Self {
        let clock: Arc<dyn CacheClock> = Arc::new(SystemClock);
        let cache = valkey.clone().map(|valkey| valkey as Arc<dyn CacheBackend>);
        let pubsub = valkey
            .clone()
            .map(|valkey| valkey as Arc<dyn PubSubBackend>);
        let versions = TelemetryConfigVersions::new(cache.clone(), pubsub, Arc::clone(&clock));
        let versions = Arc::new(versions);
        let scrub_rules =
            PgScrubRuleStore::new(pool.clone(), Arc::clone(&versions), Arc::clone(&clock));
        let projects = PgPipelineConfigProvider::new(pool.clone(), Arc::clone(&versions), clock);
        let services = PgTelemetryServiceStore::new(pool)
            .with_valkey(valkey)
            .with_dashboard_url(dashboard_url.clone());
        let shared = cache.unwrap_or_else(|| Arc::new(LocalCacheBackend::new(SHARED_ANSWERS_KEPT)));
        let services =
            TelemetryServiceResolver::new(Arc::new(services), shared).with_names_told_by(versions);
        Self {
            services: Arc::new(services.with_dashboard_url(dashboard_url)),
            projects: Arc::new(projects),
            scrub_rules: Arc::new(scrub_rules),
            encryption_secret,
            vaults: Arc::new(clickhouse),
        }
    }

    /// The service `name` of `project_id`, which is made when there is none.
    pub async fn service(
        &self,
        project_id: &str,
        name: &str,
        now: DateTime<Utc>,
    ) -> Result<NamedService, ServiceResolutionError> {
        self.services
            .telemetry_service_from_name(project_id, name, now)
            .await
    }

    /// How `project_id` has its logs read, for one batch (`getLogProcessingContext`). Refused when
    /// its scrub rules, drop filters, pipelines or retention cannot be read and never were
    /// (#12550, #18869): the project's logs are not stored without them.
    pub async fn processing(
        &self,
        project_id: &str,
    ) -> Result<NamedLogProcessing, IngestProcessError> {
        let scrub_rules =
            LogScrubRuleService::load_compiled(self.scrub_rules.as_ref(), project_id).await?;
        let mut config = self
            .projects
            .get_project_config(project_id, BudgetSignal::Logs)
            .await?;
        let times = times_read_by(&config.log_drop_filters)
            + times_read_by(&scrub_rules)
            + times_read_by(&config.log_pipelines);
        let to_compile = times + times_of_mappings(&config.log_pipelines);
        let turn = RulesTurn::at(project_id, "logs", to_compile, TO_COMPILE).await?;
        let drop_filters = turn.read(|| {
            let filters = config.log_drop_filters.clone();
            LogDropFilterService::compile(filters, config.security_events_reads_logs)
        });
        let pipelines = std::mem::take(&mut config.log_pipelines);
        let pipelines = turn.read(|| LogPipelineService::compile(pipelines));
        drop(turn);
        let (capture_addresses, capture_users) = vault_capture_flags(
            self.services.pg_pool(),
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
            pipelines,
            scrub_rules,
            times,
            encryption_secret: self.encryption_secret.clone(),
            capture_addresses,
            capture_users,
            vault_buffer: Mutex::new(NamedLogVaultBuffer::default()),
            vaults: Arc::clone(&self.vaults),
            pg_pool: self.services.pg_pool().cloned(),
        })
    }

    /// Files `log`, which is stored already, under its project's service `service_name`: for how
    /// many days it is kept there. The rules act as a log arrives, and leave this one as it is.
    pub async fn file_again(
        &self,
        log: &mut LogItemV3,
        service_name: &str,
        now: DateTime<Utc>,
    ) -> Result<i64, IngestProcessError> {
        let service = self.service(&log.project_id, service_name, now).await?;
        let project = self
            .projects
            .get_project_config(&log.project_id, BudgetSignal::Logs)
            .await?;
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
pub struct NamedLogProcessing {
    project_id: String,
    config: ProjectPipelineConfig,
    drop_filters: Vec<CompiledDropFilter>,
    pipelines: Vec<CompiledPipeline<LogPipeline>>,
    scrub_rules: Vec<CompiledScrubRule>,
    /// About how many times they go over the texts of a log.
    times: usize,
    encryption_secret: String,
    capture_addresses: bool,
    capture_users: bool,
    vault_buffer: Mutex<NamedLogVaultBuffer>,
    vaults: Arc<dyn VaultStore>,
    pg_pool: Option<PgPool>,
}

impl fmt::Debug for NamedLogProcessing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NamedLogProcessing")
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

impl NamedLogProcessing {
    /// Files `log` under `service` and reads it as the logs are read that the project sends: its
    /// drop filters (`None` when one discards it), then its scrub rules - the syslog raw copies
    /// put together again from what they left of each part ([`syslog_raw_copies::scrub_log`]) -
    /// then its pipelines. It is kept as long as logs are of the severity it has by then.
    ///
    /// `device` is which network device it is about, in words: what the scrub rules leave of them
    /// completes an event that a pipeline named ([`complete_network_event`]).
    pub fn file(
        &self,
        log: LogItemV3,
        service: &NamedService,
        device: &str,
        now: DateTime<Utc>,
        sidecars: &mut ScrubSidecars,
    ) -> Option<LogItemV3> {
        read_now(self.times, bytes_of_log(&log), || {
            self.file_as_read(log, service, device, now, sidecars)
        })
    }

    /// [`Self::file`], which does it apart from what else the server does when it takes long.
    fn file_as_read(
        &self,
        mut log: LogItemV3,
        service: &NamedService,
        device: &str,
        now: DateTime<Utc>,
        sidecars: &mut ScrubSidecars,
    ) -> Option<LogItemV3> {
        service.file(&mut log);
        if let Some(filter) =
            LogDropFilterService::dropping_filter(&log, &self.drop_filters, rand::random)
        {
            count_dropped(DropFilterSignal::Logs, &self.project_id, filter);
            return None;
        }

        let mut hidden = ScrubSidecars::for_vaults(self.capture_addresses, self.capture_users);
        let mut scrub = |row: &mut LogItemV3| {
            let secret = self.encryption_secret.as_str();
            LogScrubRuleService::scrub_log(row, &self.scrub_rules, secret, now, &mut hidden);
        };
        if !self.scrub_rules.is_empty() {
            syslog_raw_copies::scrub_log(&mut log, &mut scrub);
        }
        if !self.pipelines.is_empty() {
            LogPipelineService::process(&mut log, &self.pipelines);
        }
        let says = |attribute: NetworkEventAttribute| {
            let text = log.attributes.get(attribute.key());
            text.is_some_and(|text| !text.is_empty())
        };
        if says(NetworkEventAttribute::Name) {
            let device = if says(NetworkEventAttribute::Device) {
                None
            } else {
                let key = NetworkEventAttribute::Device.key();
                syslog_raw_copies::scrub_value(&log, key, device, &mut scrub)
            };
            complete_network_event(&mut log, device.as_deref());
        }
        self.keep_hidden(hidden, sidecars);

        let days = log_retention_days(
            &self.config,
            service,
            &log.severity_text,
            log.severity_number,
        );
        log.retention_date = named_log_retention_date(now, days);
        Some(log)
    }

    /// Keeps what the scrub rules counted and hid in a log.
    fn keep_hidden(&self, hidden: ScrubSidecars, sidecars: &mut ScrubSidecars) {
        for counted in hidden.value_counts {
            sidecars.count_values(counted);
        }
        if hidden.address_vault.is_empty() && hidden.user_vault.is_empty() {
            return;
        }
        let mut buffer = self.vault_buffer.lock();
        buffer.address_rows.extend_from_slice(&hidden.address_vault);
        buffer.user_rows.extend_from_slice(&hidden.user_vault);
        sidecars.address_vault.extend(hidden.address_vault);
        sidecars.user_vault.extend(hidden.user_vault);
    }

    /// Explicitly flushes accumulated `SecurityAddressVaultV1` and `SecurityUserVaultV1` rows
    /// for this batch (awaited). Calling this drains the buffer so `Drop` will not flush a second
    /// time.
    #[cfg(any(test, feature = "testkit"))]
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
            self.vaults.as_ref(),
            self.pg_pool.as_ref(),
            &self.project_id,
            SecurityVaultSignal::Log,
            &address_rows,
            &user_rows,
        )
        .await;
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
            Arc::clone(&self.vaults),
            self.pg_pool.clone(),
            self.project_id.clone(),
            SecurityVaultSignal::Log,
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

/// Completes the log of a network device, read by its project's pipelines, as a network event: an
/// event a pipeline named is one like a built-in one ([`mark_network_event`]). `device` is which
/// device it is about.
pub(crate) fn complete_network_event(log: &mut LogItemV3, device: Option<&str>) {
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
}

/// The date a log stored `now` is kept until, `days` from now.
pub fn named_log_retention_date(now: DateTime<Utc>, days: i64) -> String {
    format_retention_date(now, days)
}
