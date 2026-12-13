//! The projects' log and trace scrub rules on PostgreSQL, read as Node's
//! `LogScrubRuleService.loadScrubRules` and `TraceScrubRuleService.loadScrubRules`
//! read them (`App/FeatureSet/Telemetry/Services`): a project's enabled rules
//! of its `LogScrubRule` or `TraceScrubRule` rows, in the list's order, kept
//! as Node keeps them ([`crate::telemetry_config`]).
//!
//! A project known to have no rules (no enabled row, [`ConfiguredProjects`])
//! is not read, and has none. A project whose rules cannot be read gets what
//! was read of them last. A project known to have rules this process never
//! read and cannot read now is refused with [`ScrubRulesUnreadableError`]: its
//! telemetry is not stored without them (#12550). A project whose rules
//! cannot be read while which projects have rules was never read either
//! (Postgres down since the process started) goes without them, as on Node:
//! refusing every project's telemetry would lose that of the many that have
//! no rules.

use crate::pipelines::{
    compared_scrub_rule_key, trim_js, ScrubActionType, ScrubFieldsTarget, ScrubPatternType,
    ScrubRule, ScrubRuleStore, ScrubRulesUnreadableError,
};
use crate::telemetry_config::{
    ConfigReadError, ConfiguredProjects, PipelineCache, ProjectSetRead, TelemetryConfigKind,
    TelemetryConfigVersions, CONFIG_CACHE_TTL, MAX_CACHED_PROJECTS,
};
use crate::ttl_cache::CacheClock;
use async_trait::async_trait;
use futures::FutureExt;
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// The most keys a rule names (`MAX_SCRUB_RULE_KEYS`).
pub const MAX_SCRUB_RULE_KEYS: usize = 50;
/// The longest key a rule names, in UTF-16 units (`MAX_SCRUB_RULE_KEY_LENGTH`).
pub const MAX_SCRUB_RULE_KEY_LENGTH: usize = 256;
/// How often, at most, a surface says a project's telemetry went without its
/// rules (`FAILED_LOAD_LOG_INTERVAL_MS`).
pub const FAILED_LOAD_LOG_INTERVAL: Duration = Duration::from_secs(60);

/// A project's enabled rules, as `findBy` reads them: the list's order, two
/// rules at one number the older first, then by id, at most `LIMIT_MAX`.
fn rules_sql(table: &str) -> String {
    format!(
        r#"SELECT _id::text AS id, "name", "patternType" AS pattern_type, "customRegex" AS custom_regex, "scrubAction" AS scrub_action, "fieldsToScrub" AS fields_to_scrub, "sortOrder" AS sort_order, "serviceId"::text AS service_id, "attributeKeys" AS attribute_keys FROM "{table}" WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL ORDER BY "sortOrder" ASC, "createdAt" ASC, _id ASC LIMIT 10000"#
    )
}

/// Every project with an enabled rule (`ConfiguredProjects.readProjectIds`).
fn projects_sql(table: &str) -> String {
    format!(
        r#"SELECT DISTINCT "projectId"::text AS project_id FROM "{table}" WHERE "isEnabled" = true AND "deletedAt" IS NULL"#
    )
}

/// The signal a set of rules is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Signal {
    Logs,
    Traces,
}

impl Signal {
    const fn table(self) -> &'static str {
        match self {
            Self::Logs => "LogScrubRule",
            Self::Traces => "TraceScrubRule",
        }
    }

    const fn kind(self) -> TelemetryConfigKind {
        match self {
            Self::Logs => TelemetryConfigKind::LogScrubRules,
            Self::Traces => TelemetryConfigKind::TraceScrubRules,
        }
    }

    const fn what(self) -> &'static str {
        self.kind().what()
    }

    /// Its name in [`ScrubRulesUnreadableError`].
    const fn name(self) -> &'static str {
        match self {
            Self::Logs => "logs",
            Self::Traces => "traces",
        }
    }
}

/// One signal's rules: which projects have some, and each project's.
struct SignalRules {
    signal: Signal,
    rules_sql: Arc<str>,
    configured: ConfiguredProjects,
    cache: PipelineCache<Vec<ScrubRule>>,
}

/// When a project's telemetry last went without its rules, and how often since.
#[derive(Debug, Clone, Copy)]
struct WithoutLog {
    logged_at: Instant,
    not_logged: u64,
}

/// The log and trace scrub rules on PostgreSQL.
pub struct PgScrubRuleStore {
    pool: PgPool,
    logs: SignalRules,
    traces: SignalRules,
    clock: Arc<dyn CacheClock>,
    without: Mutex<HashMap<&'static str, WithoutLog>>,
}

impl fmt::Debug for PgScrubRuleStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgScrubRuleStore")
            .field("logs", &self.logs.configured)
            .field("traces", &self.traces.configured)
            .finish_non_exhaustive()
    }
}

impl PgScrubRuleStore {
    /// The rules on `pool`, kept while `versions` say nothing of them changed.
    pub fn new(
        pool: PgPool,
        versions: Arc<TelemetryConfigVersions>,
        clock: Arc<dyn CacheClock>,
    ) -> Self {
        let rules = |signal: Signal| SignalRules {
            signal,
            rules_sql: rules_sql(signal.table()).into(),
            configured: ConfiguredProjects::new(
                signal.kind(),
                Arc::clone(&versions),
                read_project_ids(pool.clone(), projects_sql(signal.table())),
                Arc::clone(&clock),
            ),
            cache: PipelineCache::new(
                signal.what(),
                signal.kind(),
                Arc::clone(&versions),
                MAX_CACHED_PROJECTS,
                CONFIG_CACHE_TTL,
                crate::telemetry_config::reads_only_its_kind,
                Arc::clone(&clock),
            ),
        };
        Self {
            logs: rules(Signal::Logs),
            traces: rules(Signal::Traces),
            pool,
            clock,
            without: Mutex::new(HashMap::new()),
        }
    }

    async fn load(
        &self,
        rules: &SignalRules,
        project_id: &str,
    ) -> Result<Vec<ScrubRule>, ScrubRulesUnreadableError> {
        let key = project_id.trim().to_lowercase();
        let has_some = rules.configured.has(&key).await;
        if has_some == Some(false) {
            // What was read last is not answered once it has some again (#12532).
            rules.cache.forget(&key);
            return Ok(Vec::new());
        }
        let pool = self.pool.clone();
        let sql = Arc::clone(&rules.rules_sql);
        let signal = rules.signal;
        let project = key.clone();
        let read = rules
            .cache
            .get_or_load(&key, move || {
                async move { read_rules(&pool, &sql, signal, &project).await }.boxed()
            })
            .await;
        match read {
            Ok(found) => Ok(found),
            // Known to have some, never read here: not stored without them.
            Err(err) if has_some == Some(true) => Err(ScrubRulesUnreadableError {
                project_id: project_id.to_string(),
                signal: signal.name().to_string(),
                reason: err.0,
            }),
            Err(err) => {
                self.log_without(signal, project_id, &err);
                Ok(Vec::new())
            }
        }
    }

    /// Says a project's telemetry goes without its rules: once a minute at
    /// most for each signal, with how many more did since (`logFailedLoad`).
    fn log_without(&self, signal: Signal, project_id: &str, err: &ConfigReadError) {
        let now = self.clock.now();
        let not_logged = {
            let mut without = self.without.lock();
            if let Some(last) = without.get_mut(signal.what()) {
                if now.saturating_duration_since(last.logged_at) < FAILED_LOAD_LOG_INTERVAL {
                    last.not_logged += 1;
                    return;
                }
            }
            let not_logged = without.get(signal.what()).map_or(0, |last| last.not_logged);
            without.insert(
                signal.what(),
                WithoutLog {
                    logged_at: now,
                    not_logged: 0,
                },
            );
            not_logged
        };
        let what = signal.what();
        let since = if not_logged > 0 {
            format!(" ({not_logged} more batches went without their {what} since the last report)")
        } else {
            String::new()
        };
        let message = format!(
            "Telemetry ingest: could not load the {what} of project {project_id}; this batch is ingested without them{since}"
        );
        tracing::error!(error = %err, "{message}");
    }
}

#[async_trait]
impl ScrubRuleStore for PgScrubRuleStore {
    async fn load_log_scrub_rules(
        &self,
        project_id: &str,
    ) -> Result<Vec<ScrubRule>, ScrubRulesUnreadableError> {
        self.load(&self.logs, project_id).await
    }

    async fn load_trace_scrub_rules(
        &self,
        project_id: &str,
    ) -> Result<Vec<ScrubRule>, ScrubRulesUnreadableError> {
        self.load(&self.traces, project_id).await
    }
}

/// Reads which projects have an enabled row of `sql`'s table: their ids in
/// lower case.
fn read_project_ids(pool: PgPool, sql: String) -> ProjectSetRead {
    let sql: Arc<str> = sql.into();
    Arc::new(move || {
        let pool = pool.clone();
        let sql = Arc::clone(&sql);
        async move {
            let ids: Vec<Option<String>> = sqlx::query_scalar(&sql).fetch_all(&pool).await?;
            Ok(ids
                .into_iter()
                .flatten()
                .map(|id| id.to_lowercase())
                .collect::<HashSet<String>>())
        }
        .boxed()
    })
}

/// `project_id`'s enabled rules of `signal`, as ingest runs them: a rule no
/// engine knows the pattern or the scope of scrubs nothing, and is left out.
async fn read_rules(
    pool: &PgPool,
    sql: &str,
    signal: Signal,
    project_id: &str,
) -> Result<Vec<ScrubRule>, ConfigReadError> {
    // No row's project is anything but an id.
    let Ok(project) = Uuid::parse_str(project_id) else {
        return Ok(Vec::new());
    };
    let rows = sqlx::query(sql).bind(project).fetch_all(pool).await?;
    let mut rules = Vec::with_capacity(rows.len());
    for row in &rows {
        if let Some(rule) = scrub_rule(row, signal)? {
            rules.push(rule);
        }
    }
    Ok(rules)
}

/// A rule row as the engine runs it, or `None` for one that scrubs nothing.
fn scrub_rule(row: &PgRow, signal: Signal) -> Result<Option<ScrubRule>, sqlx::Error> {
    let Some(pattern_type) = pattern_type(row.try_get::<Option<String>, _>("pattern_type")?) else {
        return Ok(None);
    };
    let saved_fields = row.try_get::<Option<String>, _>("fields_to_scrub")?;
    let Some(fields_to_scrub) = fields_to_scrub(signal, pattern_type, saved_fields.as_deref())
    else {
        return Ok(None);
    };
    Ok(Some(ScrubRule {
        id: row.try_get("id")?,
        name: row
            .try_get::<Option<String>, _>("name")?
            .unwrap_or_default(),
        pattern_type,
        custom_regex: row.try_get("custom_regex")?,
        scrub_action: match row.try_get::<Option<String>, _>("scrub_action")?.as_deref() {
            Some("mask") => ScrubActionType::Mask,
            Some("hash") => ScrubActionType::Hash,
            // `ScrubAction.apply`: anything else redacts.
            _ => ScrubActionType::Redact,
        },
        fields_to_scrub,
        service_id: row.try_get("service_id")?,
        attribute_keys: read_scrub_rule_keys(
            row.try_get::<Option<Value>, _>("attribute_keys")?.as_ref(),
        ),
        // The rows come in the list's order, which a stable sort keeps.
        sort_order: row
            .try_get::<Option<i32>, _>("sort_order")?
            .unwrap_or(i32::MAX),
    }))
}

/// A saved pattern type, or `None` for one no engine knows
/// (`compileBuiltInScrubPattern` answers null).
fn pattern_type(saved: Option<String>) -> Option<ScrubPatternType> {
    Some(match saved.as_deref()? {
        "email" => ScrubPatternType::Email,
        "creditCard" => ScrubPatternType::CreditCard,
        "ssn" => ScrubPatternType::Ssn,
        "phoneNumber" => ScrubPatternType::PhoneNumber,
        "ipAddress" => ScrubPatternType::IpAddress,
        "postalCode" => ScrubPatternType::PostalCode,
        "coordinates" => ScrubPatternType::Coordinates,
        "sensitiveKeys" => ScrubPatternType::SensitiveKeys,
        "namedKeys" => ScrubPatternType::NamedKeys,
        "custom" => ScrubPatternType::Custom,
        _ => return None,
    })
}

/// What a rule reads of a record, as saved: a log rule's body, attributes or
/// both (both when none is saved); a trace rule's name, attributes, events or
/// all (all when none is saved). `None` for a scope the engine reads nothing
/// under: a rule that reads values scrubs nothing then, nor does a Named
/// Attributes rule of a trace, while a log's key-targeted rule reads the
/// attributes whatever its scope says, and a trace's Sensitive Attribute Keys
/// rule everything (`LogScrubEngine`, `TraceScrubEngine`).
fn fields_to_scrub(
    signal: Signal,
    pattern_type: ScrubPatternType,
    saved: Option<&str>,
) -> Option<ScrubFieldsTarget> {
    let saved = saved.filter(|saved| !saved.is_empty());
    let read = match (signal, saved) {
        (Signal::Logs, None | Some("both")) => Some(ScrubFieldsTarget::Both),
        (Signal::Logs, Some("body")) => Some(ScrubFieldsTarget::Body),
        (Signal::Logs, Some("attributes")) | (Signal::Traces, Some("attributes")) => {
            Some(ScrubFieldsTarget::Attributes)
        }
        (Signal::Traces, None | Some("all")) => Some(ScrubFieldsTarget::All),
        (Signal::Traces, Some("name")) => Some(ScrubFieldsTarget::Name),
        (Signal::Traces, Some("events")) => Some(ScrubFieldsTarget::Events),
        _ => None,
    };
    read.or(match (signal, pattern_type) {
        (Signal::Logs, ScrubPatternType::SensitiveKeys | ScrubPatternType::NamedKeys) => {
            Some(ScrubFieldsTarget::Attributes)
        }
        (Signal::Traces, ScrubPatternType::SensitiveKeys) => Some(ScrubFieldsTarget::All),
        _ => None,
    })
}

/// The keys a rule keeps of what was saved (`readScrubRuleKeys`): a list of
/// texts, or one text of keys each on a line or between commas, each
/// trimmed, kept when it has some text, no line break or tab and is not too
/// long, once by how a rule compares it, at most [`MAX_SCRUB_RULE_KEYS`].
pub fn read_scrub_rule_keys(saved: Option<&Value>) -> Vec<String> {
    let texts: Vec<&str> = match saved {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(text)) => text.split(['\n', ',']).collect(),
        _ => Vec::new(),
    };
    let mut keys = Vec::new();
    let mut seen = HashSet::new();
    for text in texts {
        let key = trim_js(text);
        let length = key.encode_utf16().count();
        if length == 0 || length > MAX_SCRUB_RULE_KEY_LENGTH || key.contains(['\r', '\n', '\t']) {
            continue;
        }
        let compared = compared_scrub_rule_key(key);
        if compared.is_empty() || !seen.insert(compared) {
            continue;
        }
        keys.push(key.to_string());
        if keys.len() >= MAX_SCRUB_RULE_KEYS {
            break;
        }
    }
    keys
}
