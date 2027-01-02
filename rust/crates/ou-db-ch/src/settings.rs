//! ClickHouse `SETTINGS` clause builder and read-tier guardrails matching
//! `packages/Common/Server/Utils/AnalyticsDatabase/QuerySettingsHelper.ts`.

use crate::statement::quote_clickhouse_string;
use ou_config::{ConfigWarning, EnvSource};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// Default maximum partitions allowed per single ClickHouse insert block
/// (matches Node's `TOO_MANY_PARTITIONS_RETRY_MAX_PARTITIONS` = 1,000 days, #12221 / #12509).
pub const DEFAULT_MAX_PARTITIONS_PER_INSERT_BLOCK: u64 = 1_000;
/// Default ClickHouse `async_insert_max_data_size` (100 MiB, matching Node's `TelemetryFanInWriter`).
pub const DEFAULT_ASYNC_INSERT_MAX_DATA_SIZE_BYTES: u64 = 100 * 1024 * 1024;
/// Default ClickHouse `async_insert_busy_timeout_ms` (1,000 ms, matching Node's `TelemetryFanInWriter`).
pub const DEFAULT_ASYNC_INSERT_BUSY_TIMEOUT_MS: u64 = 1_000;
/// Default concurrent table inserts during WAL draining (`TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` = 4).
pub const DEFAULT_MAX_CONCURRENT_INSERTS: usize = 4;
/// Default maximum merged NDJSON payload bytes per ClickHouse insert (`TELEMETRY_FANIN_MAX_BATCH_BYTES` = 32 MiB).
pub const DEFAULT_MAX_MERGED_BATCH_BYTES: usize = 32 * 1024 * 1024;
/// Default maximum rows per merged WAL insert (Node's `TELEMETRY_FANIN_MAX_BATCH_ROWS`).
pub const DEFAULT_MAX_MERGED_BATCH_ROWS: usize = 100_000;

/// 3 GiB default per-query memory ceiling.
pub const DEFAULT_MAX_MEMORY_USAGE_BYTES: u64 = 3_221_225_472;
/// 1.5 GiB spill threshold for GROUP BY.
pub const DEFAULT_MAX_BYTES_BEFORE_EXTERNAL_GROUP_BY: u64 = 1_610_612_736;
/// 1.5 GiB spill threshold for ORDER BY.
pub const DEFAULT_MAX_BYTES_BEFORE_EXTERNAL_SORT: u64 = 1_610_612_736;

/// Scan-side block size for wide-window aggregations.
pub const AGGREGATION_SCAN_MAX_BLOCK_SIZE: u64 = 8_192;
/// 1 MiB preferred block byte cap for wide-window aggregations.
pub const AGGREGATION_SCAN_PREFERRED_BLOCK_SIZE_BYTES: u64 = 1_048_576;
/// Default thread cap for wide-window aggregations.
pub const AGGREGATION_SCAN_MAX_THREADS: u32 = 4;

/// Interactive query execution time limit (under 58s HTTP client timeout).
pub const INTERACTIVE_MAX_EXECUTION_TIME_SECS: u32 = 45;
/// Suggestion lookup execution time limit.
pub const SUGGESTION_MAX_EXECUTION_TIME_SECS: u32 = 10;

/// Interactive tier defaults: 10 GiB read, 500M rows scanned, 100k result rows.
pub const DEFAULT_INTERACTIVE_MAX_BYTES_TO_READ: u64 = 10 * 1024 * 1024 * 1024;
/// Interactive tier max rows scanned.
pub const DEFAULT_INTERACTIVE_MAX_ROWS_TO_READ: u64 = 500_000_000;
/// Interactive tier max result rows.
pub const DEFAULT_INTERACTIVE_MAX_RESULT_ROWS: u64 = 100_000;

/// Suggestion tier defaults: 2 GiB read, 1M rows scanned, 1k result rows.
pub const DEFAULT_SUGGESTION_MAX_BYTES_TO_READ: u64 = 2 * 1024 * 1024 * 1024;
/// Suggestion tier max rows scanned.
pub const DEFAULT_SUGGESTION_MAX_ROWS_TO_READ: u64 = 1_000_000;
/// Suggestion tier max result rows.
pub const DEFAULT_SUGGESTION_MAX_RESULT_ROWS: u64 = 1_000;

/// Export tier defaults: 20 GiB read, 1B rows scanned, 100k result rows.
pub const DEFAULT_EXPORT_MAX_BYTES_TO_READ: u64 = 20 * 1024 * 1024 * 1024;
/// Export tier max rows scanned.
pub const DEFAULT_EXPORT_MAX_ROWS_TO_READ: u64 = 1_000_000_000;
/// Export tier max result rows.
pub const DEFAULT_EXPORT_MAX_RESULT_ROWS: u64 = 100_000;

/// Background tier defaults: 50 GiB read, 2B rows scanned, 500k result rows.
pub const DEFAULT_BACKGROUND_MAX_BYTES_TO_READ: u64 = 50 * 1024 * 1024 * 1024;
/// Background tier max rows scanned.
pub const DEFAULT_BACKGROUND_MAX_ROWS_TO_READ: u64 = 2_000_000_000;
/// Background tier max result rows.
pub const DEFAULT_BACKGROUND_MAX_RESULT_ROWS: u64 = 500_000;

/// Overflow action when ClickHouse hits `max_execution_time` or read limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeoutOverflowMode {
    /// Stop reading and return partial results (only safe for non-exact counts).
    Break,
    /// Abort query with a timeout exception (HTTP 504).
    Throw,
}

impl TimeoutOverflowMode {
    /// Exact ClickHouse SQL literal value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Break => "break",
            Self::Throw => "throw",
        }
    }
}

/// Tiered ClickHouse read-guardrail classes matching `QueryGuardrailTier`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryGuardrailTier {
    /// Dashboard charts, explorer lists, interactive drilldowns.
    Interactive,
    /// Autocomplete/facet suggestion lookups (`@key:` dropdowns).
    Suggestion,
    /// Bulk user exports (CSV/NDJSON/FOCUS).
    Export,
    /// Background workers, cron scanners, monitor evaluations.
    Background,
}

/// Hard read-guardrail limits for a tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueryGuardrailLimits {
    /// `max_bytes_to_read`.
    pub max_bytes_to_read: u64,
    /// `max_rows_to_read`.
    pub max_rows_to_read: u64,
    /// `max_result_rows`.
    pub max_result_rows: u64,
}

/// The limits of each tier this process applies, once
/// [`configure_query_guardrail_tiers`] has read them: the statements carry
/// them in their own `SETTINGS`, so they are the process's, not a client's.
static CONFIGURED_TIER_LIMITS: OnceLock<[QueryGuardrailLimits; 4]> = OnceLock::new();

impl QueryGuardrailTier {
    /// Every tier.
    pub const ALL: [Self; 4] = [
        Self::Interactive,
        Self::Suggestion,
        Self::Export,
        Self::Background,
    ];

    const fn index(self) -> usize {
        match self {
            Self::Interactive => 0,
            Self::Suggestion => 1,
            Self::Export => 2,
            Self::Background => 3,
        }
    }

    /// What this tier's settings are named with: `CLICKHOUSE_INTERACTIVE`
    /// of `CLICKHOUSE_INTERACTIVE_MAX_BYTES_TO_READ`, and so on.
    pub const fn setting_prefix(self) -> &'static str {
        match self {
            Self::Interactive => "CLICKHOUSE_INTERACTIVE",
            Self::Suggestion => "CLICKHOUSE_SUGGESTION",
            Self::Export => "CLICKHOUSE_EXPORT",
            Self::Background => "CLICKHOUSE_BACKGROUND",
        }
    }

    /// The limits `env` sets for this tier, each a whole number above 0
    /// (`{prefix}_MAX_BYTES_TO_READ`, `{prefix}_MAX_ROWS_TO_READ`,
    /// `{prefix}_MAX_RESULT_ROWS`), as the Node.js release read them; one
    /// unset is the default, and one that is no such number is the default
    /// with a warning.
    pub fn limits_from_env(
        self,
        env: &EnvSource,
        warnings: &mut Vec<ConfigWarning>,
    ) -> QueryGuardrailLimits {
        let defaults = self.default_limits();
        let prefix = self.setting_prefix();
        let mut limit = |name: String, default: u64| -> u64 {
            let read = env.parse_int(
                &name,
                i64::try_from(default).unwrap_or(i64::MAX),
                Some(1),
                None,
                warnings,
            );
            u64::try_from(read).unwrap_or(default)
        };
        QueryGuardrailLimits {
            max_bytes_to_read: limit(
                format!("{prefix}_MAX_BYTES_TO_READ"),
                defaults.max_bytes_to_read,
            ),
            max_rows_to_read: limit(
                format!("{prefix}_MAX_ROWS_TO_READ"),
                defaults.max_rows_to_read,
            ),
            max_result_rows: limit(
                format!("{prefix}_MAX_RESULT_ROWS"),
                defaults.max_result_rows,
            ),
        }
    }

    /// The limits this process applies to the tier: those
    /// [`configure_query_guardrail_tiers`] read, else the defaults.
    pub fn limits(self) -> QueryGuardrailLimits {
        CONFIGURED_TIER_LIMITS
            .get()
            .map_or_else(|| self.default_limits(), |all| all[self.index()])
    }

    /// Default guardrail limits for this tier.
    pub const fn default_limits(self) -> QueryGuardrailLimits {
        match self {
            Self::Interactive => QueryGuardrailLimits {
                max_bytes_to_read: DEFAULT_INTERACTIVE_MAX_BYTES_TO_READ,
                max_rows_to_read: DEFAULT_INTERACTIVE_MAX_ROWS_TO_READ,
                max_result_rows: DEFAULT_INTERACTIVE_MAX_RESULT_ROWS,
            },
            Self::Suggestion => QueryGuardrailLimits {
                max_bytes_to_read: DEFAULT_SUGGESTION_MAX_BYTES_TO_READ,
                max_rows_to_read: DEFAULT_SUGGESTION_MAX_ROWS_TO_READ,
                max_result_rows: DEFAULT_SUGGESTION_MAX_RESULT_ROWS,
            },
            Self::Export => QueryGuardrailLimits {
                max_bytes_to_read: DEFAULT_EXPORT_MAX_BYTES_TO_READ,
                max_rows_to_read: DEFAULT_EXPORT_MAX_ROWS_TO_READ,
                max_result_rows: DEFAULT_EXPORT_MAX_RESULT_ROWS,
            },
            Self::Background => QueryGuardrailLimits {
                max_bytes_to_read: DEFAULT_BACKGROUND_MAX_BYTES_TO_READ,
                max_rows_to_read: DEFAULT_BACKGROUND_MAX_ROWS_TO_READ,
                max_result_rows: DEFAULT_BACKGROUND_MAX_RESULT_ROWS,
            },
        }
    }
}

/// Has every query of this process apply the limits of each tier `env`
/// sets (`CLICKHOUSE_{INTERACTIVE,SUGGESTION,EXPORT,BACKGROUND}_MAX_*`,
/// #14400), and answers the warnings for values that are no limit. The
/// first call decides: the process reads its settings once.
pub fn configure_query_guardrail_tiers(env: &EnvSource) -> Vec<ConfigWarning> {
    let mut warnings = Vec::new();
    let limits = QueryGuardrailTier::ALL.map(|tier| tier.limits_from_env(env, &mut warnings));
    let _ = CONFIGURED_TIER_LIMITS.set(limits);
    warnings
}

/// Trusted setting literal emitted verbatim inside `SETTINGS ...`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingValue {
    /// Integer value (e.g. `1`, `4`, `3221225472`).
    Int(u64),
    /// Single-quoted string literal (e.g. `'throw'`).
    Str(String),
}

impl SettingValue {
    fn format_sql(&self) -> String {
        match self {
            Self::Int(v) => v.to_string(),
            Self::Str(s) => quote_clickhouse_string(s),
        }
    }
}

/// Per-query ClickHouse `SETTINGS` configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuerySettings {
    /// Wall-clock cap in seconds (`max_execution_time`).
    pub max_execution_time_secs: Option<u32>,
    /// Overflow behavior on execution timeout (`timeout_overflow_mode`).
    pub timeout_overflow_mode: Option<TimeoutOverflowMode>,
    /// Per-query memory limit (`max_memory_usage`).
    pub max_memory_usage_bytes: u64,
    /// Spill threshold for GROUP BY (`max_bytes_before_external_group_by`).
    pub max_bytes_before_external_group_by: u64,
    /// Spill threshold for ORDER BY (`max_bytes_before_external_sort`).
    pub max_bytes_before_external_sort: u64,
    /// Bounds scan memory (`max_block_size`, `preferred_block_size_bytes`, `max_threads`).
    pub bound_scan_memory: bool,
    /// Optional guardrail tier supplying default byte/row limits.
    pub tier: Option<QueryGuardrailTier>,
    /// Omits the tier's `max_rows_to_read` for queries that stop early at LIMIT.
    pub stops_at_limit: bool,
    /// Explicit override for `max_bytes_to_read`. `Some(0)` is no limit: not the tier's, and not
    /// the one an operator set for reads (`CLICKHOUSE_READ_MAX_BYTES_TO_READ`).
    pub max_bytes_to_read: Option<u64>,
    /// Explicit override for `max_rows_to_read`. `Some(0)` is no limit: not the tier's, and not
    /// the one an operator set for reads (`CLICKHOUSE_READ_MAX_ROWS_TO_READ`).
    pub max_rows_to_read: Option<u64>,
    /// Explicit override for `max_result_rows` (`Some(0)` disables tier default).
    pub max_result_rows: Option<u64>,
    /// Overflow behavior when read byte/row limits are hit (`read_overflow_mode`).
    pub read_overflow_mode: Option<TimeoutOverflowMode>,
    /// Explicit `max_threads` override.
    pub max_threads: Option<u32>,
    /// `optimize_aggregation_in_order` (0 or 1).
    pub optimize_aggregation_in_order: Option<bool>,
    /// `optimize_move_to_prewhere` (0 or 1).
    pub optimize_move_to_prewhere: Option<bool>,
    /// `optimize_use_projections` (0 or 1).
    pub optimize_use_projections: Option<bool>,
    /// Additional trusted ClickHouse settings.
    pub additional_settings: BTreeMap<String, SettingValue>,
}

impl Default for QuerySettings {
    fn default() -> Self {
        Self {
            max_execution_time_secs: None,
            timeout_overflow_mode: None,
            max_memory_usage_bytes: DEFAULT_MAX_MEMORY_USAGE_BYTES,
            max_bytes_before_external_group_by: DEFAULT_MAX_BYTES_BEFORE_EXTERNAL_GROUP_BY,
            max_bytes_before_external_sort: DEFAULT_MAX_BYTES_BEFORE_EXTERNAL_SORT,
            bound_scan_memory: false,
            tier: None,
            stops_at_limit: false,
            max_bytes_to_read: None,
            max_rows_to_read: None,
            max_result_rows: None,
            read_overflow_mode: None,
            max_threads: None,
            optimize_aggregation_in_order: None,
            optimize_move_to_prewhere: None,
            optimize_use_projections: None,
            additional_settings: BTreeMap::new(),
        }
    }
}

impl QuerySettings {
    /// Preset of a read for a page: the time it may take, and nothing else. The range a page
    /// shows holds some hundred million rows in a large project, and ClickHouse counts them all
    /// against a limit before it reads the first. A read that has one names it with
    /// [`Self::with_tier`].
    pub fn interactive() -> Self {
        Self {
            max_execution_time_secs: Some(INTERACTIVE_MAX_EXECUTION_TIME_SECS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            ..Self::default()
        }
    }

    /// Refuses the read once it goes past the bytes, the rows or the answer of `tier`.
    pub fn with_tier(mut self, tier: QueryGuardrailTier) -> Self {
        self.tier = Some(tier);
        self
    }

    /// Preset of a lookup for a list to choose from (`max_execution_time = 10`, `throw`), which
    /// the limits of the Suggestion tier are a budget to: ClickHouse stops there and answers what
    /// it found (`read_overflow_mode = 'break'`). Under `throw` it refuses a read that could
    /// reach more rows before the first one. How long the list is, its statement says.
    pub fn suggestion() -> Self {
        Self {
            max_execution_time_secs: Some(SUGGESTION_MAX_EXECUTION_TIME_SECS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            read_overflow_mode: Some(TimeoutOverflowMode::Break),
            max_result_rows: Some(0),
            bound_scan_memory: true,
            tier: Some(QueryGuardrailTier::Suggestion),
            ..Self::default()
        }
    }

    /// Export read preset (`max_execution_time = 45`, `throw`, Export tier). An export reads the
    /// newest rows and stops at its `LIMIT`, however many more its range holds.
    pub fn export() -> Self {
        Self {
            max_execution_time_secs: Some(INTERACTIVE_MAX_EXECUTION_TIME_SECS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            tier: Some(QueryGuardrailTier::Export),
            stops_at_limit: true,
            ..Self::default()
        }
    }

    /// Preset of a read of a job (`max_execution_time = 45`, `throw`): the time alone, as
    /// [`Self::interactive`].
    pub fn background() -> Self {
        Self::interactive()
    }

    /// Preset for `to_find_statement` (`max_execution_time = 45`, `throw`, `stops_at_limit`).
    pub fn for_find() -> Self {
        Self {
            max_execution_time_secs: Some(INTERACTIVE_MAX_EXECUTION_TIME_SECS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            stops_at_limit: true,
            ..Self::default()
        }
    }

    /// Preset for `to_count_statement`: `exact = true` disables projections,
    /// `exact = false` enables projections. Both use `throw` on timeout so a
    /// timed-out count never silently returns 0 (#21752).
    pub fn for_count(exact: bool) -> Self {
        Self {
            max_execution_time_secs: Some(INTERACTIVE_MAX_EXECUTION_TIME_SECS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            optimize_use_projections: Some(!exact),
            ..Self::default()
        }
    }

    /// Preset for `to_aggregate_statement`.
    pub fn for_aggregate() -> Self {
        Self {
            max_execution_time_secs: Some(INTERACTIVE_MAX_EXECUTION_TIME_SECS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            optimize_aggregation_in_order: Some(true),
            optimize_move_to_prewhere: Some(true),
            max_threads: Some(AGGREGATION_SCAN_MAX_THREADS),
            ..Self::default()
        }
    }

    /// Preset for `to_exists_statement` (`max_execution_time = 45`, stops at LIMIT 1).
    pub fn for_exists() -> Self {
        Self {
            max_execution_time_secs: Some(INTERACTIVE_MAX_EXECUTION_TIME_SECS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            stops_at_limit: true,
            ..Self::default()
        }
    }

    /// Enables `optimize_use_projections = 1` on a copy of these settings.
    pub fn with_projections(mut self, enabled: bool) -> Self {
        self.optimize_use_projections = Some(enabled);
        self
    }

    /// Enables scan-memory bounding for wide-window aggregations.
    pub fn with_bound_scan_memory(mut self, enabled: bool) -> Self {
        self.bound_scan_memory = enabled;
        self
    }

    /// Adds a custom trusted setting.
    pub fn with_additional(mut self, key: impl Into<String>, value: SettingValue) -> Self {
        self.additional_settings.insert(key.into(), value);
        self
    }

    /// Formats the trailing ` SETTINGS ...` SQL clause.
    pub fn to_sql_clause(&self) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(12);

        if let Some(secs) = self.max_execution_time_secs {
            parts.push(format!("max_execution_time = {secs}"));
        }
        if let Some(mode) = self.timeout_overflow_mode {
            parts.push(format!("timeout_overflow_mode = '{}'", mode.as_str()));
        }

        parts.push(format!(
            "max_memory_usage = {}",
            self.max_memory_usage_bytes
        ));
        parts.push(format!(
            "max_bytes_before_external_group_by = {}",
            self.max_bytes_before_external_group_by
        ));
        parts.push(format!(
            "max_bytes_before_external_sort = {}",
            self.max_bytes_before_external_sort
        ));

        if self.bound_scan_memory {
            parts.push(format!(
                "max_block_size = {AGGREGATION_SCAN_MAX_BLOCK_SIZE}"
            ));
            parts.push(format!(
                "preferred_block_size_bytes = {AGGREGATION_SCAN_PREFERRED_BLOCK_SIZE_BYTES}"
            ));
            if self.max_threads.is_none() {
                parts.push(format!("max_threads = {AGGREGATION_SCAN_MAX_THREADS}"));
            }
        }

        let tier_limits = self.tier.map(QueryGuardrailTier::limits);

        // A 0 of the read's own is written: where a statement names no limit, an operator's holds.
        let of_tier = |limit: fn(QueryGuardrailLimits) -> u64| {
            tier_limits.map(limit).filter(|&limit| limit > 0)
        };
        let max_bytes = self
            .max_bytes_to_read
            .or_else(|| of_tier(|limits| limits.max_bytes_to_read));
        let max_rows = match self.max_rows_to_read {
            Some(v) => Some(v),
            None if self.stops_at_limit => None,
            None => of_tier(|limits| limits.max_rows_to_read),
        };
        let max_result = self
            .max_result_rows
            .or_else(|| tier_limits.map(|l| l.max_result_rows));

        if let Some(v) = max_bytes {
            parts.push(format!("max_bytes_to_read = {v}"));
        }
        if let Some(v) = max_rows {
            parts.push(format!("max_rows_to_read = {v}"));
        }
        if let Some(v) = max_result.filter(|&v| v > 0) {
            parts.push(format!("max_result_rows = {v}"));
        }
        if let Some(mode) = self.read_overflow_mode {
            parts.push(format!("read_overflow_mode = '{}'", mode.as_str()));
        }
        if let Some(threads) = self.max_threads.filter(|&t| t > 0) {
            parts.push(format!("max_threads = {threads}"));
        }
        if let Some(v) = self.optimize_aggregation_in_order {
            parts.push(format!("optimize_aggregation_in_order = {}", u8::from(v)));
        }
        if let Some(v) = self.optimize_move_to_prewhere {
            parts.push(format!("optimize_move_to_prewhere = {}", u8::from(v)));
        }
        if let Some(v) = self.optimize_use_projections {
            parts.push(format!("optimize_use_projections = {}", u8::from(v)));
        }

        // Node writes these verbatim. A key that is no setting name is left
        // out and a quote is dropped from a text, so one cannot end the
        // clause.
        for (key, value) in &self.additional_settings {
            if is_valid_setting_key(key) {
                parts.push(format!("{key} = {}", value.format_sql()));
            }
        }

        format!(" SETTINGS {}", parts.join(", "))
    }
}

fn is_valid_setting_key(key: &str) -> bool {
    let mut chars = key.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// How an insert's body goes to ClickHouse: `CLICKHOUSE_INSERT_COMPRESSION`
/// picks gzip (the default), zstd or none, and
/// `CLICKHOUSE_COMPRESSION_REQUEST=false` sends every insert as it is, as
/// the compose files do for the ClickHouse on their own host (#12228).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum InsertCompression {
    /// gzip, level 1.
    #[default]
    Gzip,
    /// Zstandard, at its fastest level.
    Zstd,
    /// The body as it is.
    None,
}

impl InsertCompression {
    /// The compression `env` asks for: none when `CLICKHOUSE_COMPRESSION_REQUEST`
    /// says false, 0 or no, as the Node.js release read it; else
    /// `CLICKHOUSE_INSERT_COMPRESSION`'s gzip, zstd or none, in any case. Unset
    /// is gzip; anything else is gzip, with a warning.
    pub fn from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Self {
        let read = |name: &str| {
            env.get(name)
                .map(|raw| raw.trim().to_ascii_lowercase())
                .unwrap_or_default()
        };
        if matches!(
            read("CLICKHOUSE_COMPRESSION_REQUEST").as_str(),
            "false" | "0" | "no"
        ) {
            return Self::None;
        }
        match read("CLICKHOUSE_INSERT_COMPRESSION").as_str() {
            "" | "gzip" => Self::Gzip,
            "zstd" => Self::Zstd,
            "none" => Self::None,
            other => {
                warnings.push(ConfigWarning {
                    key: "CLICKHOUSE_INSERT_COMPRESSION".to_string(),
                    message: format!(
                        "CLICKHOUSE_INSERT_COMPRESSION=\"{other}\" is none of gzip, zstd and none: inserts go to ClickHouse as gzip."
                    ),
                });
                Self::Gzip
            }
        }
    }

    /// The `Content-Encoding` of a body compressed this way; `None` for one
    /// sent as it is.
    pub const fn content_encoding(self) -> Option<&'static str> {
        match self {
            Self::Gzip => Some("gzip"),
            Self::Zstd => Some("zstd"),
            Self::None => None,
        }
    }
}

/// Per-insert ClickHouse HTTP settings sent with `INSERT INTO ... FORMAT JSONEachRow`
/// (matching Node's `TelemetryFanInWriter` and `ClickhouseDatabase.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClickHouseInsertSettings {
    /// `max_partitions_per_insert_block` (default `1000` so collectors backfilling
    /// more than 100 daily partitions are stored rather than permanently refused).
    pub max_partitions_per_insert_block: u64,
    /// `async_insert` (`true` => `1`, `false` => `0`; default `true`).
    pub async_insert: bool,
    /// `wait_for_async_insert` (`true` => `1`, `false` => `0`; default `true`).
    /// Ignored when `async_insert` is `false`.
    pub wait_for_async_insert: bool,
    /// `async_insert_max_data_size` in bytes (default `100 MiB`).
    /// Ignored when `async_insert` is `false`.
    pub async_insert_max_data_size_bytes: u64,
    /// `async_insert_busy_timeout_ms` in milliseconds (default `1000`).
    /// Ignored when `async_insert` is `false`.
    pub async_insert_busy_timeout_ms: u64,
    /// Maximum number of concurrent per-table ClickHouse inserts during WAL drain (default `4`).
    pub max_concurrent_inserts: usize,
    /// Maximum merged NDJSON payload size per ClickHouse insert during WAL drain (default `32 MiB`).
    pub max_merged_batch_bytes: usize,
    /// Maximum rows per ClickHouse insert during WAL drain
    /// (`TELEMETRY_FANIN_MAX_BATCH_ROWS`, default `100000`, Node's
    /// `TelemetryFanInWriter` batch): records are merged up to it, and one
    /// holding more is split.
    pub max_merged_batch_rows: usize,
    /// Additional validated ClickHouse HTTP settings appended as query parameters.
    pub additional_settings: BTreeMap<String, String>,
    /// `TELEMETRY_METRICS_DISTRIBUTED_FOREGROUND_INSERT`: inserts into the
    /// metric table carry `distributed_foreground_insert = 1`, so a Distributed
    /// table delivers them to its shards before the insert answers (default
    /// off: ClickHouse batches the delivery in the background, #11741).
    pub metrics_distributed_foreground_insert: bool,
}

/// The table OTLP metrics are kept in, whose inserts
/// `TELEMETRY_METRICS_DISTRIBUTED_FOREGROUND_INSERT` delivers to the shards
/// as they are made.
pub const METRIC_TABLE: &str = "MetricItemV3";

/// The table the call stacks of profiles are kept in. Their samples go without the frames of a
/// stack once an insert into it is answered.
const PROFILE_STACK_TABLE: &str = "ProfileStackV1";

/// The table that says how many values each scrub rule changed. Its rows have no id: two requests
/// of one second in which a rule changed as many values are two equal rows.
const SCRUB_RULE_VALUE_COUNT_TABLE: &str = "ScrubRuleValueCountV1";

impl Default for ClickHouseInsertSettings {
    fn default() -> Self {
        Self {
            max_partitions_per_insert_block: DEFAULT_MAX_PARTITIONS_PER_INSERT_BLOCK,
            async_insert: true,
            wait_for_async_insert: true,
            async_insert_max_data_size_bytes: DEFAULT_ASYNC_INSERT_MAX_DATA_SIZE_BYTES,
            async_insert_busy_timeout_ms: DEFAULT_ASYNC_INSERT_BUSY_TIMEOUT_MS,
            max_concurrent_inserts: DEFAULT_MAX_CONCURRENT_INSERTS,
            max_merged_batch_bytes: DEFAULT_MAX_MERGED_BATCH_BYTES,
            max_merged_batch_rows: DEFAULT_MAX_MERGED_BATCH_ROWS,
            additional_settings: BTreeMap::new(),
            metrics_distributed_foreground_insert: false,
        }
    }
}

impl ClickHouseInsertSettings {
    /// Builds insert settings from `env`, reading Node's registered telemetry
    /// ClickHouse async-insert and fan-in concurrency settings through `EnvSource`.
    pub fn from_env(env: &EnvSource) -> Self {
        let mut warnings = Vec::new();
        let does_every_insert_wait = env.is_switch_on("TELEMETRY_WAIT_FOR_ASYNC_INSERT");
        // The telemetry writer's own, where it is set, decides for its inserts.
        let wait_for_async_insert = env.parse_switch(
            "TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT",
            does_every_insert_wait,
            false,
            &mut warnings,
        );
        let max_data_size = u64::try_from(env.parse_int(
            "TELEMETRY_ASYNC_INSERT_MAX_DATA_SIZE_BYTES",
            i64::try_from(DEFAULT_ASYNC_INSERT_MAX_DATA_SIZE_BYTES).unwrap_or(i64::MAX),
            Some(1),
            None,
            &mut warnings,
        ))
        .unwrap_or(DEFAULT_ASYNC_INSERT_MAX_DATA_SIZE_BYTES);
        let busy_timeout_ms = u64::try_from(env.parse_int(
            "TELEMETRY_ASYNC_INSERT_BUSY_TIMEOUT_MS",
            i64::try_from(DEFAULT_ASYNC_INSERT_BUSY_TIMEOUT_MS).unwrap_or(i64::MAX),
            Some(1),
            None,
            &mut warnings,
        ))
        .unwrap_or(DEFAULT_ASYNC_INSERT_BUSY_TIMEOUT_MS);
        let max_concurrent_inserts = usize::try_from(env.parse_int(
            "TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS",
            i64::try_from(DEFAULT_MAX_CONCURRENT_INSERTS).unwrap_or(4),
            Some(1),
            Some(64),
            &mut warnings,
        ))
        .unwrap_or(DEFAULT_MAX_CONCURRENT_INSERTS);
        let max_merged_batch_bytes = usize::try_from(env.parse_int(
            "TELEMETRY_FANIN_MAX_BATCH_BYTES",
            i64::try_from(DEFAULT_MAX_MERGED_BATCH_BYTES).unwrap_or(i64::MAX),
            Some(1),
            None,
            &mut warnings,
        ))
        .unwrap_or(DEFAULT_MAX_MERGED_BATCH_BYTES);
        let max_merged_batch_rows = usize::try_from(env.parse_int(
            "TELEMETRY_FANIN_MAX_BATCH_ROWS",
            i64::try_from(DEFAULT_MAX_MERGED_BATCH_ROWS).unwrap_or(i64::MAX),
            Some(1),
            None,
            &mut warnings,
        ))
        .unwrap_or(DEFAULT_MAX_MERGED_BATCH_ROWS);
        let metrics_distributed_foreground_insert = env.parse_switch(
            "TELEMETRY_METRICS_DISTRIBUTED_FOREGROUND_INSERT",
            false,
            false,
            &mut warnings,
        );
        for warning in &warnings {
            tracing::warn!(key = %warning.key, "{}", warning.message);
        }
        Self {
            max_partitions_per_insert_block: DEFAULT_MAX_PARTITIONS_PER_INSERT_BLOCK,
            async_insert: true,
            wait_for_async_insert,
            async_insert_max_data_size_bytes: max_data_size,
            async_insert_busy_timeout_ms: busy_timeout_ms,
            max_concurrent_inserts,
            max_merged_batch_bytes,
            max_merged_batch_rows,
            additional_settings: BTreeMap::new(),
            metrics_distributed_foreground_insert,
        }
    }

    /// The ClickHouse HTTP query parameters of an insert into `table`: these
    /// settings, and `distributed_foreground_insert = 1` for the metric table
    /// when `TELEMETRY_METRICS_DISTRIBUTED_FOREGROUND_INSERT` asks for it. An
    /// insert of call stacks always waits: its answer says that they are stored.
    /// An insert of what scrub rules changed is never taken for one stored
    /// before: two equal ones both count, and so does one sent again because no
    /// answer came.
    pub fn http_query_pairs_for(&self, table: &str) -> Vec<(String, String)> {
        let mut settings = Cow::Borrowed(self);
        if table == PROFILE_STACK_TABLE {
            settings.to_mut().wait_for_async_insert = true;
        }
        let mut pairs = settings.to_http_query_pairs();
        if self.metrics_distributed_foreground_insert && table == METRIC_TABLE {
            pairs.push(("distributed_foreground_insert".to_string(), "1".to_string()));
        }
        if table == SCRUB_RULE_VALUE_COUNT_TABLE {
            pairs.push(("deduplicate_insert".to_string(), "disable".to_string()));
        }
        pairs
    }

    /// Returns a synchronous copy (`async_insert = false`) keeping the configured
    /// partition limit and additional settings.
    pub fn synchronous(&self) -> Self {
        Self {
            async_insert: false,
            ..self.clone()
        }
    }

    /// Adds a custom validated ClickHouse HTTP setting.
    pub fn with_additional(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.additional_settings.insert(key.into(), value.into());
        self
    }

    /// Formats these settings as ClickHouse HTTP query parameters.
    pub fn to_http_query_pairs(&self) -> Vec<(String, String)> {
        let mut pairs = Vec::with_capacity(6 + self.additional_settings.len());
        if self.max_partitions_per_insert_block > 0 {
            pairs.push((
                "max_partitions_per_insert_block".to_string(),
                self.max_partitions_per_insert_block.to_string(),
            ));
        }
        pairs.push((
            "async_insert".to_string(),
            if self.async_insert { "1" } else { "0" }.to_string(),
        ));
        if self.async_insert {
            pairs.push((
                "wait_for_async_insert".to_string(),
                if self.wait_for_async_insert { "1" } else { "0" }.to_string(),
            ));
            if self.async_insert_max_data_size_bytes > 0 {
                pairs.push((
                    "async_insert_max_data_size".to_string(),
                    self.async_insert_max_data_size_bytes.to_string(),
                ));
            }
            if self.async_insert_busy_timeout_ms > 0 {
                pairs.push((
                    "async_insert_busy_timeout_ms".to_string(),
                    self.async_insert_busy_timeout_ms.to_string(),
                ));
            }
        }
        for (key, value) in &self.additional_settings {
            if is_valid_setting_key(key) {
                pairs.push((key.clone(), value.clone()));
            }
        }
        pairs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metric_inserts_are_delivered_to_the_shards_as_they_are_made_when_asked() {
        let pairs = |settings: &ClickHouseInsertSettings, table: &str| {
            settings
                .http_query_pairs_for(table)
                .into_iter()
                .any(|(key, value)| key == "distributed_foreground_insert" && value == "1")
        };
        // Unset: ClickHouse delivers in the background, as Node did by default.
        let unset = ClickHouseInsertSettings::from_env(&EnvSource::new());
        assert!(!unset.metrics_distributed_foreground_insert);
        assert!(!pairs(&unset, METRIC_TABLE));
        let on = ClickHouseInsertSettings::from_env(&EnvSource::from_pairs([(
            "TELEMETRY_METRICS_DISTRIBUTED_FOREGROUND_INSERT",
            " True ",
        )]));
        assert!(pairs(&on, "MetricItemV3"));
        // The metric table only, and its synchronous retry too.
        assert!(!pairs(&on, "LogItemV3"));
        assert!(pairs(&on.synchronous(), METRIC_TABLE));
        let off = ClickHouseInsertSettings::from_env(&EnvSource::from_pairs([(
            "TELEMETRY_METRICS_DISTRIBUTED_FOREGROUND_INSERT",
            "yes",
        )]));
        assert!(!pairs(&off, METRIC_TABLE));
        assert!(ou_config::invalid_settings()
            .contains(&"TELEMETRY_METRICS_DISTRIBUTED_FOREGROUND_INSERT".to_string()));
    }

    /// A sample goes without its frames once the insert of its stack is answered.
    #[test]
    fn an_insert_of_call_stacks_waits_until_they_are_stored() {
        let settings = ClickHouseInsertSettings::from_env(&EnvSource::from_pairs([(
            "TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT",
            "false",
        )]));
        let waits = |table: &str| {
            let mut pairs = settings.http_query_pairs_for(table).into_iter();
            let pair = pairs.find(|(key, _)| key == "wait_for_async_insert");
            pair.map(|(_, value)| value)
        };
        assert_eq!(waits("ProfileStackV1").as_deref(), Some("1"));
        assert_eq!(waits("ProfileSampleItemV3").as_deref(), Some("0"));
        assert!(!settings.wait_for_async_insert);
    }

    #[test]
    fn insert_settings_defaults_and_from_env() {
        let defaults = ClickHouseInsertSettings::default();
        assert_eq!(defaults.max_partitions_per_insert_block, 1_000);
        assert!(defaults.async_insert);
        assert!(defaults.wait_for_async_insert);
        assert_eq!(defaults.async_insert_max_data_size_bytes, 100 * 1024 * 1024);
        assert_eq!(defaults.async_insert_busy_timeout_ms, 1_000);

        let pairs = defaults
            .clone()
            .with_additional("insert_quorum", "2")
            .with_additional("bad;key", "1")
            .to_http_query_pairs();
        assert!(pairs.contains(&(
            "max_partitions_per_insert_block".to_string(),
            "1000".to_string()
        )));
        assert!(pairs.contains(&("async_insert".to_string(), "1".to_string())));
        assert!(pairs.contains(&("wait_for_async_insert".to_string(), "1".to_string())));
        assert!(pairs.contains(&(
            "async_insert_max_data_size".to_string(),
            "104857600".to_string()
        )));
        assert!(pairs.contains(&(
            "async_insert_busy_timeout_ms".to_string(),
            "1000".to_string()
        )));
        assert!(pairs.contains(&("insert_quorum".to_string(), "2".to_string())));
        assert!(!pairs.iter().any(|(k, _)| k == "bad;key"));

        let sync_pairs = defaults.synchronous().to_http_query_pairs();
        assert!(sync_pairs.contains(&("async_insert".to_string(), "0".to_string())));
        assert!(!sync_pairs.iter().any(|(k, _)| k == "wait_for_async_insert"));

        let env = EnvSource::from_pairs([
            ("TELEMETRY_WAIT_FOR_ASYNC_INSERT", "false"),
            ("TELEMETRY_ASYNC_INSERT_MAX_DATA_SIZE_BYTES", "52428800"),
            ("TELEMETRY_ASYNC_INSERT_BUSY_TIMEOUT_MS", "2500"),
        ]);
        let parsed = ClickHouseInsertSettings::from_env(&env);
        assert!(!parsed.wait_for_async_insert);
        assert_eq!(parsed.async_insert_max_data_size_bytes, 52_428_800);
        assert_eq!(parsed.async_insert_busy_timeout_ms, 2_500);

        let env_writer_override = EnvSource::from_pairs([
            ("TELEMETRY_WAIT_FOR_ASYNC_INSERT", "false"),
            ("TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT", " True "),
        ]);
        let overridden = ClickHouseInsertSettings::from_env(&env_writer_override);
        assert!(overridden.wait_for_async_insert);
    }
}
