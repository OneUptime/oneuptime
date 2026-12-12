//! ClickHouse `SETTINGS` clause builder and read-tier guardrails matching
//! `packages/Common/Server/Utils/AnalyticsDatabase/QuerySettingsHelper.ts`.

use std::collections::BTreeMap;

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

impl QueryGuardrailTier {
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
            Self::Str(s) => format!("'{}'", s.replace('\'', "")),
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
    /// Explicit override for `max_bytes_to_read` (`Some(0)` disables tier default).
    pub max_bytes_to_read: Option<u64>,
    /// Explicit override for `max_rows_to_read` (`Some(0)` disables tier default).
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
    /// Interactive read preset (`max_execution_time = 45`, `throw`, Interactive tier).
    pub fn interactive() -> Self {
        Self {
            max_execution_time_secs: Some(INTERACTIVE_MAX_EXECUTION_TIME_SECS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            tier: Some(QueryGuardrailTier::Interactive),
            ..Self::default()
        }
    }

    /// Suggestion lookup preset (`max_execution_time = 10`, `throw`, Suggestion tier).
    pub fn suggestion() -> Self {
        Self {
            max_execution_time_secs: Some(SUGGESTION_MAX_EXECUTION_TIME_SECS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            tier: Some(QueryGuardrailTier::Suggestion),
            ..Self::default()
        }
    }

    /// Export read preset (`max_execution_time = 45`, `throw`, Export tier).
    pub fn export() -> Self {
        Self {
            max_execution_time_secs: Some(INTERACTIVE_MAX_EXECUTION_TIME_SECS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            tier: Some(QueryGuardrailTier::Export),
            ..Self::default()
        }
    }

    /// Background scan preset (`max_execution_time = 45`, `throw`, Background tier).
    pub fn background() -> Self {
        Self {
            max_execution_time_secs: Some(INTERACTIVE_MAX_EXECUTION_TIME_SECS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            tier: Some(QueryGuardrailTier::Background),
            ..Self::default()
        }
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

    /// Preset for `to_count_statement`: `exact = true` uses `throw` + no projection,
    /// `exact = false` uses `break` + projections enabled.
    pub fn for_count(exact: bool) -> Self {
        Self {
            max_execution_time_secs: Some(INTERACTIVE_MAX_EXECUTION_TIME_SECS),
            timeout_overflow_mode: Some(if exact {
                TimeoutOverflowMode::Throw
            } else {
                TimeoutOverflowMode::Break
            }),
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

        let tier_limits = self.tier.map(QueryGuardrailTier::default_limits);

        let max_bytes = self
            .max_bytes_to_read
            .or_else(|| tier_limits.map(|l| l.max_bytes_to_read));
        let max_rows = match self.max_rows_to_read {
            Some(v) => Some(v),
            None if self.stops_at_limit => None,
            None => tier_limits.map(|l| l.max_rows_to_read),
        };
        let max_result = self
            .max_result_rows
            .or_else(|| tier_limits.map(|l| l.max_result_rows));

        if let Some(v) = max_bytes.filter(|&v| v > 0) {
            parts.push(format!("max_bytes_to_read = {v}"));
        }
        if let Some(v) = max_rows.filter(|&v| v > 0) {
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
