//! The projects' pipelines, drop filters, metric pipeline rules and LLM
//! model prices on PostgreSQL, read as Node's `LogPipelineService`,
//! `TracePipelineService`, `LogDropFilterService`, `TraceDropFilterService`,
//! `MetricPipelineRuleService` and `LlmModelPriceService` read them for a
//! batch: only for a project with an enabled row (`ConfiguredProjects`),
//! kept until a write says they changed (`PipelineCache`), and none of a
//! kind that cannot be read, said once a minute (`loadProjectConfigOrNone`).

use crate::auth::BudgetSignal;
use crate::otlp_http::{PipelineConfigProvider, ProjectPipelineConfig};
use crate::pipelines::{
    compiled_grok_cached, is_openstack_default_drop_filter, resolve_key_value_parser_options,
    trim_js, CategoryRule, DropFilterAction, DropFilterRule, LlmModelPrice, LogPipeline,
    LogPipelineProcessor, MetricFilterCheckOn, MetricFilterCombinator, MetricFilterConditionType,
    MetricPipelineRule, MetricPipelineRuleType, MetricRuleFilter, SeverityMapping, SpanKindMapping,
    SpanNameMapping, SpanStatusMapping, TracePipeline, TracePipelineProcessor,
};
use crate::telemetry_config::{
    pg_project_set_read, reads_only_its_kind, ConfigLoad, ConfigReadError, ConfiguredProjects,
    FailedLoads, PipelineCache, TelemetryConfigKind, TelemetryConfigVersions, CONFIG_CACHE_TTL,
    MAX_CACHED_PROJECTS,
};
use crate::ttl_cache::{CacheClock, TtlCache};
use async_trait::async_trait;
use futures::FutureExt;
use ou_config::js;
use parking_lot::Mutex;
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// How long whether Security Events reads a project's logs is kept
/// (`SECURITY_EVENTS_READS_CACHE_TTL_MS`).
pub const SECURITY_EVENTS_READS_TTL: Duration = Duration::from_secs(60);
/// How long a read of it that failed answers no (`SECURITY_EVENTS_READS_FAILURE_TTL_MS`).
pub const SECURITY_EVENTS_READS_FAILURE_TTL: Duration = Duration::from_secs(10);
/// How many processors' wrong settings are remembered as said before all are
/// forgotten (`MAX_LOGGED_INVALID_KEY_VALUE_CONFIGS`, `MAX_LOGGED_INVALID_GROK_PATTERNS`).
const MAX_LOGGED_INVALID_PROCESSORS: usize = 1000;

/// The columns of a list Node keeps in the order people put it in, read in
/// that order (`getListOrderReadSort`, then the primary key), at most
/// `LIMIT_MAX`.
fn list_sql(columns: &str, table: &str, scope: &str) -> String {
    format!(
        r#"SELECT {columns} FROM "{table}" WHERE {scope} AND "isEnabled" = true AND "deletedAt" IS NULL ORDER BY "sortOrder" ASC, "createdAt" ASC, _id ASC LIMIT 10000"#
    )
}

const DROP_FILTER_COLUMNS: &str = r#"_id::text AS id, name, "filterQuery" AS filter_query, action, "samplePercentage"::float8 AS sample_percentage, "sortOrder" AS sort_order"#;
const PIPELINE_COLUMNS: &str = r#"_id::text AS id, _id AS pipeline_uuid, name, "filterQuery" AS filter_query, "sortOrder" AS sort_order"#;
/// The most rows one read returns (`LIMIT_MAX`).
const READ_LIMIT: usize = 10_000;
const METRIC_RULE_COLUMNS: &str = r#"_id::text AS id, "serviceId"::text AS service_id, "ruleType" AS rule_type, "filterCondition" AS filter_condition, filters, "renameFromKey" AS rename_from_key, "renameToKey" AS rename_to_key, "addAttributeKey" AS add_attribute_key, "addAttributeValue" AS add_attribute_value, "redactReplacement" AS redact_replacement, "samplePercentage"::float8 AS sample_percentage, "sortOrder" AS sort_order"#;
/// A project's prices, as the text Node's decimalTransformer reads (`parseFloat`).
fn llm_prices_sql(table: &str) -> String {
    format!(
        r#"SELECT "modelPrefix" AS model_prefix, "inputPricePerMillionTokensInUSD"::text AS input_price, "outputPricePerMillionTokensInUSD"::text AS output_price FROM "{table}" WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL ORDER BY "modelPrefix" ASC, _id ASC LIMIT 10000"#
    )
}
const SECURITY_LOG_SOURCE_SQL: &str = r#"SELECT _id::text FROM "SecurityLogSource" WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL LIMIT 1"#;

/// One of a pipeline's processors, as read before it is understood.
struct ProcessorRow {
    id: String,
    pipeline_id: String,
    name: String,
    processor_type: String,
    configuration: Value,
}

/// Which processors were said not to run, for delimiters that do not validate or a Grok pattern
/// that does not compile: each such setting once (`logInvalidKeyValueConfigOnce`,
/// `logInvalidGrokPatternOnce`).
#[derive(Debug, Default)]
struct InvalidProcessors {
    said: Mutex<HashSet<String>>,
}

impl InvalidProcessors {
    /// Whether `setting` was not said yet.
    fn is_new(&self, setting: String) -> bool {
        let mut said = self.said.lock();
        if said.contains(&setting) {
            return false;
        }
        if said.len() >= MAX_LOGGED_INVALID_PROCESSORS {
            said.clear();
        }
        said.insert(setting)
    }

    /// Each processor's pattern is said once: the same one in another is another to edit.
    fn say_pattern(&self, processor: &ProcessorRow, pattern: &str, reason: &str) {
        if self.is_new(format!("{} {pattern}", processor.id)) {
            let ProcessorRow { id, name, .. } = processor;
            tracing::error!(
                "Grok processor \"{name}\" ({id}) has a pattern that does not compile and will not run: {reason}"
            );
        }
    }

    fn say_delimiters(&self, processor_name: &str, saved: &[Option<&Value>; 2], reason: &str) {
        let key = Value::Array(
            saved
                .iter()
                .map(|value| value.cloned().unwrap_or(Value::Null))
                .collect(),
        )
        .to_string();
        if !self.is_new(key) {
            return;
        }
        let message = format!(
            "Key=value processor \"{processor_name}\" has delimiters that do not validate and will not run: {reason}"
        );
        tracing::error!("{message}");
    }
}

/// A project's log drop filters, and whether Security Events reads its logs
/// (asked only of a project with one of OneUptime's own filters).
#[derive(Debug, Clone, Default)]
struct LogDropFilters {
    rules: Vec<DropFilterRule>,
    security_events_reads_logs: bool,
}

/// What was read of a project with one of OneUptime's own filters depends on
/// Security Events too, which no write of a filter says changed: kept a
/// minute (`readsOnlyFilters`).
fn reads_only_log_drop_filters(filters: &LogDropFilters) -> bool {
    !filters.rules.iter().any(is_openstack_default_drop_filter)
}

/// A kind of a project's configuration: which projects have some, and each
/// one's.
struct Kind<T> {
    configured: ConfiguredProjects,
    cache: PipelineCache<T>,
}

impl<T: Clone + Default + Send + Sync + 'static> Kind<T> {
    fn new(
        kind: TelemetryConfigKind,
        pool: &PgPool,
        versions: &Arc<TelemetryConfigVersions>,
        reads_only_its_kind: fn(&T) -> bool,
        clock: &Arc<dyn CacheClock>,
    ) -> Self {
        Self {
            configured: ConfiguredProjects::new(
                kind,
                Arc::clone(versions),
                pg_project_set_read(pool.clone(), kind.table()),
                Arc::clone(clock),
            ),
            cache: PipelineCache::new(
                kind.what(),
                kind,
                Arc::clone(versions),
                MAX_CACHED_PROJECTS,
                CONFIG_CACHE_TTL,
                reads_only_its_kind,
                Arc::clone(clock),
            ),
        }
    }

    /// The project's, as `read` reads it; none for a project with none.
    async fn load(
        &self,
        key: &str,
        read: impl FnOnce() -> ConfigLoad<T>,
    ) -> Result<T, ConfigReadError> {
        if !self.configured.may_have(key).await {
            // What was read last is not answered once it has some again (#12532).
            self.cache.forget(key);
            return Ok(T::default());
        }
        self.cache.get_or_load(key, read).await
    }
}

/// Whether Security Events reads a project's logs
/// (`SecurityEventsReadTelemetry.readsProjectTelemetry`), kept a minute.
struct SecurityEventsReads {
    pool: PgPool,
    clock: Arc<dyn CacheClock>,
    kept: Mutex<TtlCache<bool>>,
}

impl SecurityEventsReads {
    async fn reads_logs(&self, project: Uuid) -> bool {
        let key = format!("{project}:log");
        if let Some(reads) = self.kept.lock().get(&key, self.clock.now()) {
            return reads;
        }
        let found = sqlx::query_scalar::<_, String>(SECURITY_LOG_SOURCE_SQL)
            .bind(project)
            .fetch_optional(&self.pool)
            .await;
        let (reads, ttl) = match found {
            Ok(found) => (found.is_some(), SECURITY_EVENTS_READS_TTL),
            Err(err) => {
                let message = format!(
                    "SecurityEventsReadTelemetry: could not read whether Security Events reads the logs of project {project}; its hashed addresses are not kept for Security Events for now."
                );
                tracing::warn!(error = %err, "{message}");
                (false, SECURITY_EVENTS_READS_FAILURE_TTL)
            }
        };
        self.kept.lock().set(&key, reads, ttl, self.clock.now());
        reads
    }
}

const PROJECT_RETENTION_TTL: Duration = Duration::from_secs(5 * 60);
/// A project's retention, and the longest it may keep telemetry: its own exception, where 0 is no
/// limit, else the installation's limit (`resolveEffectiveTelemetryRetentionMaximum`).
const PROJECT_RETENTION_SQL: &str = r#"SELECT "defaultTelemetryRetentionInDays", "telemetryRetentionConfig",
        CASE WHEN "maxTelemetryRetentionInDays" >= 0 THEN "maxTelemetryRetentionInDays"
             ELSE (SELECT "maxTelemetryRetentionInDays" FROM "GlobalConfig"
                   WHERE _id = '00000000-0000-0000-0000-000000000000' AND "deletedAt" IS NULL)
        END
   FROM "Project" WHERE _id = $1::uuid AND "deletedAt" IS NULL LIMIT 1"#;

#[derive(Debug, Clone, Default)]
struct ProjectRetention {
    default_days: i64,
    config: Option<Value>,
    max_days: Option<i64>,
}

/// The projects' pipelines, drop filters, metric pipeline rules, retention
/// settings, and LLM model prices in OneUptime's PostgreSQL database.
pub struct PgPipelineConfigProvider {
    pool: PgPool,
    clock: Arc<dyn CacheClock>,
    log_pipelines: Kind<Vec<LogPipeline>>,
    trace_pipelines: Kind<Vec<TracePipeline>>,
    log_drop_filters: Kind<LogDropFilters>,
    trace_drop_filters: Kind<Vec<DropFilterRule>>,
    metric_rules: Kind<Vec<MetricPipelineRule>>,
    llm_prices: Kind<Vec<LlmModelPrice>>,
    security_events: Arc<SecurityEventsReads>,
    project_retention: Mutex<TtlCache<ProjectRetention>>,
    invalid_processors: Arc<InvalidProcessors>,
    failed_loads: FailedLoads,
}

impl fmt::Debug for PgPipelineConfigProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgPipelineConfigProvider")
            .finish_non_exhaustive()
    }
}

impl PgPipelineConfigProvider {
    /// The configuration on `pool`, kept under `versions` (the process's
    /// one, which the scrub rules share).
    pub fn new(
        pool: PgPool,
        versions: Arc<TelemetryConfigVersions>,
        clock: Arc<dyn CacheClock>,
    ) -> Self {
        Self {
            log_pipelines: Kind::new(
                TelemetryConfigKind::LogPipelines,
                &pool,
                &versions,
                reads_only_its_kind,
                &clock,
            ),
            trace_pipelines: Kind::new(
                TelemetryConfigKind::TracePipelines,
                &pool,
                &versions,
                reads_only_its_kind,
                &clock,
            ),
            log_drop_filters: Kind::new(
                TelemetryConfigKind::LogDropFilters,
                &pool,
                &versions,
                reads_only_log_drop_filters,
                &clock,
            ),
            trace_drop_filters: Kind::new(
                TelemetryConfigKind::TraceDropFilters,
                &pool,
                &versions,
                reads_only_its_kind,
                &clock,
            ),
            metric_rules: Kind::new(
                TelemetryConfigKind::MetricPipelineRules,
                &pool,
                &versions,
                reads_only_its_kind,
                &clock,
            ),
            llm_prices: Kind::new(
                TelemetryConfigKind::LlmModelPrices,
                &pool,
                &versions,
                reads_only_its_kind,
                &clock,
            ),
            security_events: Arc::new(SecurityEventsReads {
                pool: pool.clone(),
                clock: Arc::clone(&clock),
                kept: Mutex::new(TtlCache::new(MAX_CACHED_PROJECTS)),
            }),
            project_retention: Mutex::new(TtlCache::new(MAX_CACHED_PROJECTS)),
            invalid_processors: Arc::default(),
            failed_loads: FailedLoads::new(Arc::clone(&clock)),
            clock,
            pool,
        }
    }

    async fn load_project_retention(&self, project_id: &str) -> ProjectRetention {
        let key = project_id.trim().to_lowercase();
        let Ok(project) = Uuid::parse_str(&key) else {
            return ProjectRetention::default();
        };
        let now = self.clock.now();
        if let Some(cached) = self.project_retention.lock().get(&key, now) {
            return cached;
        }
        let fetched = match sqlx::query_as::<_, (Option<i32>, Option<Value>, Option<i32>)>(
            PROJECT_RETENTION_SQL,
        )
        .bind(project)
        .fetch_optional(&self.pool)
        .await
        {
            Ok(Some((default_days, config, max_days))) => ProjectRetention {
                default_days: default_days.map(i64::from).filter(|&d| d > 0).unwrap_or(15),
                config,
                max_days: max_days.map(i64::from).filter(|&d| d > 0),
            },
            Ok(None) => ProjectRetention {
                default_days: 15,
                config: None,
                max_days: None,
            },
            Err(err) => {
                tracing::warn!(
                    project_id,
                    error = %err,
                    "Project retention read failed; using 15-day default"
                );
                return ProjectRetention {
                    default_days: 15,
                    config: None,
                    max_days: None,
                };
            }
        };
        self.project_retention
            .lock()
            .set(&key, fetched.clone(), PROJECT_RETENTION_TTL, now);
        fetched
    }

    /// `kind`'s of the project, or none, said once a minute, when it cannot
    /// be read (`loadProjectConfigOrNone`).
    async fn load_or_none<T: Clone + Default + Send + Sync + 'static>(
        &self,
        surface: &str,
        what: &str,
        kind: &Kind<T>,
        project_id: &str,
        read: impl FnOnce(PgPool, Uuid) -> ConfigLoad<T>,
    ) -> T {
        let key = project_id.trim().to_lowercase();
        // No row's project is anything but an id.
        let Ok(project) = Uuid::parse_str(&key) else {
            return T::default();
        };
        let pool = self.pool.clone();
        match kind.load(&key, move || read(pool, project)).await {
            Ok(found) => found,
            Err(err) => {
                self.failed_loads.without(surface, what, project_id, &err);
                T::default()
            }
        }
    }
}

#[async_trait]
impl PipelineConfigProvider for PgPipelineConfigProvider {
    async fn get_project_config(
        &self,
        project_id: &str,
        signal: BudgetSignal,
    ) -> ProjectPipelineConfig {
        let mut config = ProjectPipelineConfig::default();
        let retention = self.load_project_retention(project_id).await;
        config.retention_days = retention.default_days;
        config.project_retention_config = retention.config;
        config.max_retention_days = retention.max_days;
        match signal {
            BudgetSignal::Logs => {
                let surface = "OTLP logs";
                let security_events = Arc::clone(&self.security_events);
                let invalid = Arc::clone(&self.invalid_processors);
                let (pipelines, filters) = tokio::join!(
                    self.load_or_none(
                        surface,
                        "log pipelines",
                        &self.log_pipelines,
                        project_id,
                        move |pool, project| read_log_pipelines(pool, project, invalid).boxed(),
                    ),
                    self.load_or_none(
                        surface,
                        "log drop filters",
                        &self.log_drop_filters,
                        project_id,
                        move |pool, project| {
                            read_log_drop_filters(pool, project, security_events).boxed()
                        },
                    ),
                );
                config.log_pipelines = pipelines;
                config.log_drop_filters = filters.rules;
                config.security_events_reads_logs = filters.security_events_reads_logs;
            }
            BudgetSignal::Traces => {
                let surface = "OTLP traces";
                let (pipelines, filters, prices) = tokio::join!(
                    self.load_or_none(
                        surface,
                        "trace pipelines",
                        &self.trace_pipelines,
                        project_id,
                        |pool, project| read_trace_pipelines(pool, project).boxed(),
                    ),
                    self.load_or_none(
                        surface,
                        "trace drop filters",
                        &self.trace_drop_filters,
                        project_id,
                        |pool, project| {
                            read_drop_filters(pool, project, TelemetryConfigKind::TraceDropFilters)
                                .boxed()
                        },
                    ),
                    self.load_or_none(
                        surface,
                        "LLM model prices",
                        &self.llm_prices,
                        project_id,
                        |pool, project| read_llm_prices(pool, project).boxed(),
                    ),
                );
                config.trace_pipelines = pipelines;
                config.trace_drop_filters = filters;
                config.llm_price_overrides = prices;
            }
            BudgetSignal::Metrics => {
                config.metric_rules = self
                    .load_or_none(
                        "OTLP metrics",
                        "metric pipeline rules",
                        &self.metric_rules,
                        project_id,
                        |pool, project| read_metric_rules(pool, project).boxed(),
                    )
                    .await;
            }
            BudgetSignal::Profiles | BudgetSignal::SecurityEvents => {}
        }
        config
    }
}

fn text_column(row: &PgRow, column: &str) -> Result<String, sqlx::Error> {
    Ok(row
        .try_get::<Option<String>, _>(column)?
        .unwrap_or_default())
}

/// A drop filter as Node runs it; none for an action no engine knows, which
/// drops nothing.
fn drop_filter(row: &PgRow) -> Result<Option<DropFilterRule>, sqlx::Error> {
    let action = match text_column(row, "action")?.as_str() {
        "drop" => DropFilterAction::Drop,
        "sample" => DropFilterAction::Sample,
        _ => return Ok(None),
    };
    Ok(Some(DropFilterRule {
        id: row.try_get("id")?,
        name: text_column(row, "name")?,
        filter_query: text_column(row, "filter_query")?,
        action,
        sample_percentage: row.try_get("sample_percentage")?,
        sort_order: row.try_get("sort_order")?,
    }))
}

async fn read_drop_filters(
    pool: PgPool,
    project: Uuid,
    kind: TelemetryConfigKind,
) -> Result<Vec<DropFilterRule>, ConfigReadError> {
    let sql = list_sql(DROP_FILTER_COLUMNS, kind.table(), r#""projectId" = $1"#);
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project)
        .fetch_all(&pool)
        .await?;
    let mut filters = Vec::new();
    for row in &rows {
        filters.extend(drop_filter(row)?);
    }
    Ok(filters)
}

async fn read_log_drop_filters(
    pool: PgPool,
    project: Uuid,
    security_events: Arc<SecurityEventsReads>,
) -> Result<LogDropFilters, ConfigReadError> {
    let rules = read_drop_filters(pool, project, TelemetryConfigKind::LogDropFilters).await?;
    // Asked only of a project with one of OneUptime's own filters.
    let security_events_reads_logs = rules.iter().any(is_openstack_default_drop_filter)
        && security_events.reads_logs(project).await;
    Ok(LogDropFilters {
        rules,
        security_events_reads_logs,
    })
}

/// A project's enabled pipelines, each with its enabled processors in their
/// order: one read for all of them, or one for each pipeline should the one
/// read come back full (`loadProcessors`).
async fn read_pipeline_rows(
    pool: &PgPool,
    project: Uuid,
    kind: TelemetryConfigKind,
    pipeline_column: &str,
) -> Result<(Vec<PgRow>, HashMap<String, Vec<ProcessorRow>>), ConfigReadError> {
    let &[pipeline_table, processor_table] = kind.tables() else {
        return Err(ConfigReadError(format!(
            "{} have no processors.",
            kind.what()
        )));
    };
    let pipelines = sqlx::query(sqlx::AssertSqlSafe(list_sql(
        PIPELINE_COLUMNS,
        pipeline_table,
        r#""projectId" = $1"#,
    )))
    .bind(project)
    .fetch_all(pool)
    .await?;
    let mut by_pipeline: HashMap<String, Vec<ProcessorRow>> = HashMap::new();
    let mut ids = Vec::with_capacity(pipelines.len());
    for pipeline in &pipelines {
        ids.push(pipeline.try_get::<Uuid, _>("pipeline_uuid")?);
    }
    let columns = format!(
        r#"_id::text AS id, name, "processorType" AS processor_type, configuration, "{pipeline_column}"::text AS pipeline_id"#
    );
    let all = sqlx::query(sqlx::AssertSqlSafe(list_sql(
        &columns,
        processor_table,
        &format!(r#""{pipeline_column}" = ANY($1)"#),
    )))
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    let rows = if all.len() < READ_LIMIT {
        all
    } else {
        let one = list_sql(
            &columns,
            processor_table,
            &format!(r#""{pipeline_column}" = $1"#),
        );
        let mut each = Vec::new();
        for id in &ids {
            each.extend(
                sqlx::query(sqlx::AssertSqlSafe(one.as_str()))
                    .bind(id)
                    .fetch_all(pool)
                    .await?,
            );
        }
        each
    };
    for row in &rows {
        let processor = ProcessorRow {
            id: row.try_get("id")?,
            pipeline_id: row.try_get("pipeline_id")?,
            name: text_column(row, "name")?,
            processor_type: text_column(row, "processor_type")?,
            configuration: row.try_get("configuration")?,
        };
        by_pipeline
            .entry(processor.pipeline_id.clone())
            .or_default()
            .push(processor);
    }
    Ok((pipelines, by_pipeline))
}

async fn read_log_pipelines(
    pool: PgPool,
    project: Uuid,
    invalid: Arc<InvalidProcessors>,
) -> Result<Vec<LogPipeline>, ConfigReadError> {
    let (pipelines, mut processors) = read_pipeline_rows(
        &pool,
        project,
        TelemetryConfigKind::LogPipelines,
        "logPipelineId",
    )
    .await?;
    let mut read = Vec::with_capacity(pipelines.len());
    for row in &pipelines {
        let id: String = row.try_get("id")?;
        let processors = processors.remove(&id).unwrap_or_default();
        read.push(LogPipeline {
            name: text_column(row, "name")?,
            filter_query: text_column(row, "filter_query")?,
            sort_order: row.try_get("sort_order")?,
            processors: processors
                .iter()
                .filter_map(|processor| log_processor(processor, &invalid))
                .collect(),
            id,
        });
    }
    Ok(read)
}

async fn read_trace_pipelines(
    pool: PgPool,
    project: Uuid,
) -> Result<Vec<TracePipeline>, ConfigReadError> {
    let (pipelines, mut processors) = read_pipeline_rows(
        &pool,
        project,
        TelemetryConfigKind::TracePipelines,
        "tracePipelineId",
    )
    .await?;
    let mut read = Vec::with_capacity(pipelines.len());
    for row in &pipelines {
        let id: String = row.try_get("id")?;
        let processors = processors.remove(&id).unwrap_or_default();
        read.push(TracePipeline {
            name: text_column(row, "name")?,
            filter_query: text_column(row, "filter_query")?,
            sort_order: row.try_get("sort_order")?,
            processors: processors
                .iter()
                .filter_map(|processor| {
                    trace_processor(&processor.processor_type, &processor.configuration)
                })
                .collect(),
            id,
        });
    }
    Ok(read)
}

/// A processor's configuration as Node reads it (`getPipelineProcessorConfig`):
/// the object saved, or the object the text saved holds; else nothing.
fn configuration_of(saved: &Value) -> Map<String, Value> {
    let parsed = match saved {
        Value::String(text) => serde_json::from_str(text).unwrap_or_default(),
        saved => saved.clone(),
    };
    match parsed {
        Value::Object(configuration) => configuration,
        _ => Map::new(),
    }
}

/// A value as JavaScript's `String()` writes it; none for none.
fn text_of(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(text.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

fn text(configuration: &Map<String, Value>, key: &str) -> String {
    text_of(configuration.get(key)).unwrap_or_default()
}

/// Whether JavaScript takes a value as true.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

/// The objects of a list in a configuration; none when it holds no list.
fn objects<'a>(
    configuration: &'a Map<String, Value>,
    key: &str,
) -> impl Iterator<Item = &'a Map<String, Value>> {
    configuration
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
}

/// The status a mapping sets, a number or its digits, as the API takes both; Unset for anything
/// else.
fn status_code(saved: Option<&Value>) -> i32 {
    let code = match saved {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(digits)) => Some(js::number(digits)),
        _ => None,
    };
    code.filter(|code| js::is_safe_integer(*code))
        .and_then(|code| i32::try_from(code as i64).ok())
        .unwrap_or_default()
}

/// A mapping's value to match: text alone, which only text equals.
fn match_value(mapping: &Map<String, Value>) -> Option<String> {
    mapping
        .get("matchValue")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// A key=value processor's delimiters, as text, as Node takes them; what
/// Node tells the person who configured them when they do not validate.
fn key_value_delimiters(
    configuration: &Map<String, Value>,
) -> Result<(Option<String>, Option<String>), String> {
    let text = |key: &str, name: &str| match configuration.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(format!("{name} must be text.")),
    };
    let pair = text("pairDelimiter", "Pair delimiter")?;
    let key_value = text("keyValueDelimiter", "Key-value delimiter")?;
    resolve_key_value_parser_options(pair.as_deref(), key_value.as_deref())?;
    Ok((pair, key_value))
}

/// A log pipeline processor as Node runs it; none for one it does not run: a
/// type it does not know, or delimiters or a pattern that is wrong, said once.
fn log_processor(
    processor: &ProcessorRow,
    invalid: &InvalidProcessors,
) -> Option<LogPipelineProcessor> {
    let c = configuration_of(&processor.configuration);
    Some(match processor.processor_type.as_str() {
        "AttributeRemapper" => LogPipelineProcessor::AttributeRemapper {
            source_key: text(&c, "sourceKey"),
            target_key: text(&c, "targetKey"),
            preserve_source: truthy(c.get("preserveSource")),
            override_on_conflict: c.get("overrideOnConflict") != Some(&Value::Bool(false)),
        },
        "SeverityRemapper" => {
            let mut mappings = Vec::new();
            for mapping in c
                .get("mappings")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                // Node lower-cases each mapping's text in turn: one without
                // any throws, and the mappings after it are never reached.
                let Some(match_value) = mapping.get("matchValue").and_then(Value::as_str) else {
                    break;
                };
                mappings.push(SeverityMapping {
                    match_value: match_value.to_string(),
                    severity_text: mapping
                        .get("severityText")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                });
            }
            LogPipelineProcessor::SeverityRemapper {
                source_key: text(&c, "sourceKey"),
                mappings,
            }
        }
        "CategoryProcessor" => LogPipelineProcessor::CategoryProcessor {
            target_key: text(&c, "targetKey"),
            categories: categories(&c),
        },
        "GrokParser" => {
            let pattern = text(&c, "pattern");
            let written = trim_js(&pattern);
            // One without a pattern reads nothing, and nothing is wrong with it.
            if !written.is_empty() {
                if let Err(reason) = compiled_grok_cached(written) {
                    invalid.say_pattern(processor, written, &reason);
                    return None;
                }
            }
            LogPipelineProcessor::GrokParser {
                source: text(&c, "source"),
                pattern,
                target_prefix: text_of(c.get("targetPrefix")),
            }
        }
        "KeyValueParser" => match key_value_delimiters(&c) {
            Ok((pair_delimiter, kv_delimiter)) => LogPipelineProcessor::KeyValueParser {
                source: text(&c, "source"),
                pair_delimiter,
                kv_delimiter,
                target_prefix: text_of(c.get("targetPrefix")),
                override_on_conflict: c.get("overrideOnConflict") == Some(&Value::Bool(true)),
            },
            Err(reason) => {
                invalid.say_delimiters(
                    &processor.name,
                    &[c.get("pairDelimiter"), c.get("keyValueDelimiter")],
                    &reason,
                );
                return None;
            }
        },
        _ => return None,
    })
}

fn categories(configuration: &Map<String, Value>) -> Vec<CategoryRule> {
    objects(configuration, "categories")
        .map(|category| CategoryRule {
            name: text(category, "name"),
            filter_query: text(category, "filterQuery"),
        })
        .collect()
}

/// A trace pipeline processor as Node runs it; none for a type it does not
/// know, which changes nothing.
fn trace_processor(processor_type: &str, saved: &Value) -> Option<TracePipelineProcessor> {
    let c = configuration_of(saved);
    Some(match processor_type {
        "AttributeRemapper" => TracePipelineProcessor::AttributeRemapper {
            source_key: text(&c, "sourceKey"),
            target_key: text(&c, "targetKey"),
            preserve_source: truthy(c.get("preserveSource")),
            override_on_conflict: c.get("overrideOnConflict") != Some(&Value::Bool(false)),
        },
        "SpanNameRemapper" => TracePipelineProcessor::SpanNameRemapper {
            source_key: text(&c, "sourceKey"),
            mappings: objects(&c, "mappings")
                .filter_map(|mapping| {
                    Some(SpanNameMapping {
                        match_value: match_value(mapping)?,
                        new_name: text(mapping, "newName"),
                    })
                })
                .collect(),
        },
        "StatusRemapper" => TracePipelineProcessor::StatusRemapper {
            source_key: text(&c, "sourceKey"),
            mappings: objects(&c, "mappings")
                .filter_map(|mapping| {
                    Some(SpanStatusMapping {
                        match_value: match_value(mapping)?,
                        status_code: status_code(mapping.get("statusCode")),
                        status_message: text_of(mapping.get("statusMessage")),
                    })
                })
                .collect(),
        },
        "SpanKindRemapper" => TracePipelineProcessor::SpanKindRemapper {
            source_key: text(&c, "sourceKey"),
            mappings: objects(&c, "mappings")
                .filter_map(|mapping| {
                    Some(SpanKindMapping {
                        match_value: match_value(mapping)?,
                        kind: text(mapping, "kind"),
                    })
                })
                .collect(),
        },
        "CategoryProcessor" => TracePipelineProcessor::CategoryProcessor {
            target_key: text(&c, "targetKey"),
            categories: categories(&c),
        },
        _ => return None,
    })
}

/// A metric rule's filter as Node evaluates it (`evaluateFilter`): one
/// whose check or condition it does not know never holds.
fn metric_filter(filter: &Value) -> MetricRuleFilter {
    let empty = Map::new();
    let filter = filter.as_object().unwrap_or(&empty);
    let check_on = match filter.get("checkOn").and_then(Value::as_str) {
        Some("Metric Name") => Some(MetricFilterCheckOn::MetricName),
        Some("Attribute") => Some(MetricFilterCheckOn::Attribute),
        _ => None,
    };
    let condition_type = match filter.get("conditionType").and_then(Value::as_str) {
        Some("Equal To") => MetricFilterConditionType::Equals,
        Some("Not Equal To") => MetricFilterConditionType::NotEquals,
        Some("Contains") => MetricFilterConditionType::Contains,
        Some("Not Contains") => MetricFilterConditionType::NotContains,
        Some("Starts With") => MetricFilterConditionType::StartsWith,
        Some("Ends With") => MetricFilterConditionType::EndsWith,
        Some("Matches Regex") => MetricFilterConditionType::MatchesRegex,
        Some("Does Not Match Regex") => MetricFilterConditionType::DoesNotMatchRegex,
        Some("Matches Pattern Type") => MetricFilterConditionType::MatchesPatternType,
        Some("Is Present") => MetricFilterConditionType::IsPresent,
        Some("Is Not Present") => MetricFilterConditionType::IsNotPresent,
        Some("Is Empty") => MetricFilterConditionType::IsEmpty,
        Some("Is Not Empty") => MetricFilterConditionType::IsNotEmpty,
        _ => MetricFilterConditionType::Never,
    };
    MetricRuleFilter {
        check_on: check_on.unwrap_or(MetricFilterCheckOn::MetricName),
        attribute_key: text_of(filter.get("attributeKey")),
        condition_type: if check_on.is_some() {
            condition_type
        } else {
            MetricFilterConditionType::Never
        },
        value: text_of(filter.get("value")),
    }
}

/// A metric pipeline rule as Node runs it; none for a type it does not
/// know, which changes nothing.
fn metric_rule(row: &PgRow) -> Result<Option<MetricPipelineRule>, sqlx::Error> {
    let rule_type = match text_column(row, "rule_type")?.as_str() {
        "Filter" => MetricPipelineRuleType::Filter,
        "Drop" => MetricPipelineRuleType::Drop,
        "Sample" => MetricPipelineRuleType::Sample,
        "RenameMetric" => MetricPipelineRuleType::RenameMetric,
        "RenameAttribute" => MetricPipelineRuleType::RenameAttribute,
        "AddAttribute" => MetricPipelineRuleType::AddAttribute,
        "RemoveAttribute" => MetricPipelineRuleType::RemoveAttribute,
        "RedactAttribute" => MetricPipelineRuleType::RedactAttribute,
        _ => return Ok(None),
    };
    let filters = match row.try_get::<Option<Value>, _>("filters")? {
        Some(Value::Array(filters)) => filters.iter().map(metric_filter).collect(),
        _ => Vec::new(),
    };
    Ok(Some(MetricPipelineRule {
        id: row.try_get("id")?,
        service_id: row.try_get("service_id")?,
        rule_type,
        filter_condition: match text_column(row, "filter_condition")?.as_str() {
            "Any" => MetricFilterCombinator::Any,
            _ => MetricFilterCombinator::All,
        },
        filters,
        rename_from_key: row.try_get("rename_from_key")?,
        rename_to_key: row.try_get("rename_to_key")?,
        add_attribute_key: row.try_get("add_attribute_key")?,
        add_attribute_value: row.try_get("add_attribute_value")?,
        redact_replacement: row.try_get("redact_replacement")?,
        sample_percentage: row.try_get("sample_percentage")?,
        sort_order: row.try_get("sort_order")?,
    }))
}

async fn read_metric_rules(
    pool: PgPool,
    project: Uuid,
) -> Result<Vec<MetricPipelineRule>, ConfigReadError> {
    let sql = list_sql(
        METRIC_RULE_COLUMNS,
        TelemetryConfigKind::MetricPipelineRules.table(),
        r#""projectId" = $1"#,
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project)
        .fetch_all(&pool)
        .await?;
    let mut rules = Vec::new();
    for row in &rows {
        rules.extend(metric_rule(row)?);
    }
    Ok(rules)
}

/// The project's model prices, each that can price a span: a price that is
/// no number, or below nothing, or a prefix of nothing, is left out
/// (`loadModelPricesFromDatabase`).
pub async fn read_llm_prices(
    pool: PgPool,
    project: Uuid,
) -> Result<Vec<LlmModelPrice>, ConfigReadError> {
    let sql = llm_prices_sql(TelemetryConfigKind::LlmModelPrices.table());
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project)
        .fetch_all(&pool)
        .await?;
    let mut prices = Vec::with_capacity(rows.len());
    for row in &rows {
        let model_prefix = trim_js(&text_column(row, "model_prefix")?).to_lowercase();
        let input = price(row.try_get("input_price")?);
        let output = price(row.try_get("output_price")?);
        if let (false, Some(input), Some(output)) = (model_prefix.is_empty(), input, output) {
            prices.push(LlmModelPrice {
                model_prefix,
                input_price_per_million: input,
                output_price_per_million: output,
                ..LlmModelPrice::default()
            });
        }
    }
    Ok(prices)
}

/// A saved price, as `parseFloat` reads PostgreSQL's text of it, when it can
/// price anything: a number, finite, not below nothing.
fn price(saved: Option<String>) -> Option<f64> {
    saved?
        .parse::<f64>()
        .ok()
        .filter(|price| price.is_finite() && *price >= 0.0)
}
