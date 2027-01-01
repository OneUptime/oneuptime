//! The projects' log and trace scrub rules on PostgreSQL, read as Node's
//! `LogScrubRuleService.loadScrubRules` and `TraceScrubRuleService.loadScrubRules`
//! read them (`App/FeatureSet/Telemetry/Services`): a project's enabled rules
//! of its `LogScrubRule` or `TraceScrubRule` rows, in the list's order, kept
//! as Node keeps them ([`crate::telemetry_config`]).
//!
//! A project known to have no rules (no enabled row, [`ConfiguredProjects`])
//! is not read, and has none. A project whose rules cannot be read gets what
//! was read of them last. One whose rules this process never read and cannot
//! read now is refused with [`ScrubRulesUnreadableError`]: its telemetry is
//! not stored without them, but sent or tried again. That is so for a project
//! known to have some (#12550), and while nobody can say whether it has
//! (#18869): what cannot be read is not an answer. So is the telemetry of one
//! that has more rules on than are read, until some of them are turned off.

use crate::pipelines::{
    compared_scrub_rule_key, trim_js, ScrubActionType, ScrubFieldsTarget, ScrubPatternType,
    ScrubRule, ScrubRuleStore, ScrubRulesUnreadableError,
};
use crate::project_rules::{ReadRules, RuleRows, MAX_KEPT_BYTES};
use crate::service_resolution::same_text;
use crate::telemetry_config::{
    pg_project_set_read, ConfigReadError, ConfiguredProjects, FailedLoads, PipelineCache,
    TelemetryConfigKind, TelemetryConfigVersions, CONFIG_CACHE_TTL, MAX_CACHED_PROJECTS,
};
use crate::ttl_cache::CacheClock;
use async_trait::async_trait;
use futures::FutureExt;
use ou_db_pg::StoredJson;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// The most keys a rule names (`MAX_SCRUB_RULE_KEYS`).
pub const MAX_SCRUB_RULE_KEYS: usize = 50;
/// The longest key a rule names, in UTF-16 units (`MAX_SCRUB_RULE_KEY_LENGTH`).
pub const MAX_SCRUB_RULE_KEY_LENGTH: usize = 256;

/// What is read of a rule.
///
/// A rule for one service comes with the name the service's telemetry comes
/// under: the one the service has, or the one the database wrote on the rule
/// when the service was deleted (`KeepScrubRulesOfDeletedServices`, #20395).
fn rule_columns(table: &str) -> String {
    format!(
        r#"_id::text AS id, "name", "patternType" AS pattern_type, "customRegex" AS custom_regex, "scrubAction" AS scrub_action, "fieldsToScrub" AS fields_to_scrub, "sortOrder" AS sort_order, "serviceId"::text AS service_id, COALESCE("deletedServiceName", (SELECT s."telemetryServiceName" FROM "Service" s WHERE s."_id" = "{table}"."serviceId")) AS service_name, "attributeKeys" AS attribute_keys"#
    )
}

/// The signal a set of rules is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Signal {
    Logs,
    Traces,
}

impl Signal {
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

    /// Where its batches come in, for the log.
    const fn surface(self) -> &'static str {
        match self {
            Self::Logs => "OTLP logs",
            Self::Traces => "OTLP traces",
        }
    }
}

/// One signal's rules: which projects have some, and each project's.
struct SignalRules {
    signal: Signal,
    configured: ConfiguredProjects,
    cache: PipelineCache<Arc<ReadRules<Vec<ScrubRule>>>>,
}

/// The log and trace scrub rules on PostgreSQL.
pub struct PgScrubRuleStore {
    pool: PgPool,
    logs: SignalRules,
    traces: SignalRules,
    failed_loads: FailedLoads,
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
            configured: ConfiguredProjects::new(
                signal.kind(),
                Arc::clone(&versions),
                pg_project_set_read(pool.clone(), signal.kind().table()),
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
            )
            .up_to(MAX_KEPT_BYTES, |kept| kept.memory()),
        };
        Self {
            logs: rules(Signal::Logs),
            traces: rules(Signal::Traces),
            pool,
            failed_loads: FailedLoads::new(clock),
        }
    }

    async fn load(
        &self,
        rules: &SignalRules,
        project_id: &str,
    ) -> Result<Vec<ScrubRule>, ScrubRulesUnreadableError> {
        let key = project_id.trim().to_lowercase();
        if !rules.configured.may_have(&key).await {
            // What was read last is not answered once it has some again (#12532).
            rules.cache.forget(&key);
            return Ok(Vec::new());
        }
        let pool = self.pool.clone();
        let signal = rules.signal;
        let project = key.clone();
        let read = rules
            .cache
            .get_or_load(&key, move || {
                async move { read_rules(&pool, signal, &project).await }.boxed()
            })
            .await
            .and_then(|found| match found.left_out {
                0 => Ok(found),
                left_out => Err(ConfigReadError::Unreadable(format!(
                    "{left_out} more are on than are read"
                ))),
            });
        match read {
            Ok(found) => Ok(found.rules.clone()),
            // Known to have some, never read here: not stored without them.
            // Nor is it when nobody can say whether it has some (#18869).
            Err(err) => {
                self.failed_loads
                    .held_back(signal.surface(), signal.what(), project_id, &err);
                Err(ScrubRulesUnreadableError {
                    project_id: project_id.to_string(),
                    signal: signal.name().to_string(),
                    reason: err.to_string(),
                })
            }
        }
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

/// `project_id`'s enabled rules of `signal`, as ingest runs them: a rule no
/// engine knows the pattern or the scope of scrubs nothing, and is left out.
async fn read_rules(
    pool: &PgPool,
    signal: Signal,
    project_id: &str,
) -> Result<Arc<ReadRules<Vec<ScrubRule>>>, ConfigReadError> {
    // No row's project is anything but an id.
    let Ok(project) = Uuid::parse_str(project_id) else {
        return Ok(Arc::default());
    };
    let list = &signal.kind().lists()[0];
    let columns = rule_columns(list.table);
    let mut counted = RuleRows::default();
    let rows = counted.read(pool, project, list, &columns).await?;
    let mut rules = Vec::with_capacity(rows.len());
    for row in &rows {
        if let Some(rule) = scrub_rule(row, signal)? {
            rules.push(rule);
        }
    }
    Ok(counted.made_into(rules))
}

/// A rule row as the engine runs it, or `None` for one that scrubs nothing.
fn scrub_rule(row: &PgRow, signal: Signal) -> Result<Option<ScrubRule>, sqlx::Error> {
    let saved_type = row.try_get::<Option<String>, _>("pattern_type")?;
    let Some(pattern_type) = saved_type.as_deref().and_then(pattern_type) else {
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
        service_name: row
            .try_get::<Option<String>, _>("service_name")?
            .map(|name| same_text(&name)),
        attribute_keys: read_scrub_rule_keys(
            row.try_get::<Option<StoredJson>, _>("attribute_keys")?
                .map(|keys| keys.0)
                .as_ref(),
        ),
        // The rows come in the list's order, which a stable sort keeps.
        sort_order: row
            .try_get::<Option<i32>, _>("sort_order")?
            .unwrap_or(i32::MAX),
    }))
}

/// The pattern types the engine scrubs with, as rules are saved with them.
pub(crate) const PATTERN_TYPES: [(&str, ScrubPatternType); 10] = [
    ("email", ScrubPatternType::Email),
    ("creditCard", ScrubPatternType::CreditCard),
    ("ssn", ScrubPatternType::Ssn),
    ("phoneNumber", ScrubPatternType::PhoneNumber),
    ("ipAddress", ScrubPatternType::IpAddress),
    ("postalCode", ScrubPatternType::PostalCode),
    ("coordinates", ScrubPatternType::Coordinates),
    ("sensitiveKeys", ScrubPatternType::SensitiveKeys),
    ("namedKeys", ScrubPatternType::NamedKeys),
    ("custom", ScrubPatternType::Custom),
];

/// A saved pattern type, or `None` for one no engine knows
/// (`compileBuiltInScrubPattern` answers null).
pub(crate) fn pattern_type(saved: &str) -> Option<ScrubPatternType> {
    let known = PATTERN_TYPES.iter().find(|(name, _)| *name == saved);
    known.map(|(_, pattern_type)| *pattern_type)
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

/// The keys somebody gave a rule, a text each: those of a list, which may be written as JSON, or
/// what a text has on each line and between commas. Each is trimmed, and an empty one is none.
pub fn scrub_rule_key_texts(given: Option<&Value>) -> Vec<String> {
    let texts: Vec<String> = match given {
        Some(Value::Array(items)) => {
            let texts = items.iter().filter_map(Value::as_str);
            texts.map(str::to_string).collect()
        }
        Some(Value::String(text)) => serde_json::from_str(text)
            .unwrap_or_else(|_| text.split(['\n', ',']).map(str::to_string).collect()),
        _ => Vec::new(),
    };
    let trimmed = texts.iter().map(|text| trim_js(text).to_string());
    trimmed.filter(|text| !text.is_empty()).collect()
}

/// Whether a key is longer than a rule takes one.
fn is_too_long(key: &str) -> bool {
    key.encode_utf16().count() > MAX_SCRUB_RULE_KEY_LENGTH
}

/// Whether a key holds a line break or a tab, which no attribute's key does.
fn breaks_a_line(key: &str) -> bool {
    key.contains(['\r', '\n', '\t'])
}

/// The keys a rule keeps of what was saved (`readScrubRuleKeys`): of
/// [`scrub_rule_key_texts`] those without a line break or a tab that are not
/// too long, once by how a rule compares them, at most
/// [`MAX_SCRUB_RULE_KEYS`].
pub fn read_scrub_rule_keys(saved: Option<&Value>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut keys = scrub_rule_key_texts(saved);
    keys.retain(|key| {
        let compared = compared_scrub_rule_key(key);
        let is_kept = !is_too_long(key) && !breaks_a_line(key) && !compared.is_empty();
        is_kept && seen.insert(compared)
    });
    keys.truncate(MAX_SCRUB_RULE_KEYS);
    keys
}

/// Why a rule cannot be saved with these keys, in words a person can act on
/// (`getScrubRuleKeysRefusal`), if it cannot: the rule would leave out some
/// of them, or names none though it is there to hide what it names.
pub(crate) fn keys_refusal(pattern_type: ScrubPatternType, keys: &[String]) -> Option<String> {
    if keys.iter().any(|key| is_too_long(key)) {
        return Some(format!(
            "An attribute key is at most {MAX_SCRUB_RULE_KEY_LENGTH} characters long."
        ));
    }
    if keys.iter().any(|key| breaks_a_line(key)) {
        let refusal = "An attribute key holds no tab and no line break. Write one key a line.";
        return Some(refusal.to_string());
    }
    let compared = keys.iter().map(|key| compared_scrub_rule_key(key));
    let named: HashSet<_> = compared.filter(|key| !key.is_empty()).collect();
    if named.len() > MAX_SCRUB_RULE_KEYS {
        return Some(format!("A rule names at most {MAX_SCRUB_RULE_KEYS} attributes. Name a prefix they share instead, such as request.headers, or split them into several rules."));
    }
    let hides_nothing = pattern_type == ScrubPatternType::NamedKeys && named.is_empty();
    hides_nothing.then(|| "A Named Attributes rule hides the attributes it names, and this one names none, so it would scrub nothing. Enter at least one attribute key, such as customer_name.".to_string())
}
