//! Sizes the memory limits of OneUptime's services to the server and writes
//! them into `config.env` (`Scripts/Install/MemoryBudget.js`), and offers the
//! low-RAM profile on servers with less than 8 GB (`Scripts/Install/LowRamProfile.js`).

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use crate::compose::{file_name_of, LOW_RAM, NO_OVERLAY, OVERLAY_SETTING};
use crate::console::{listed, Console};
use crate::doctor::finding::{Finding, Level};
use crate::files::{not_written_reason_of, write_file_atomically, PRIVATE_MODE};
use crate::init::gigabytes;
use crate::settings::{last_assignment_of, set_setting, split_line_ending, Environment, Settings};

/// One mebibyte, in bytes.
pub const MEBIBYTE: u64 = 1024 * 1024;
/// One gigabyte (SI), in bytes.
pub const GIGABYTE: u64 = 1_000_000_000;
/// Servers with less memory than this get stock limits.
pub const SIZED_BELOW_BYTES: u64 = 15 * GIGABYTE;
/// Each limit is a whole number of these, rounded down.
pub const STEP_MB: u64 = 64;
/// What the limits may add up to, of Docker's memory, before warning.
pub const MOST_OF_THE_MEMORY: f64 = 0.9;
/// The override that sizes every container itself.
pub const LOW_RAM_OVERRIDE: &str = LOW_RAM;
/// `config.env`'s record of the memory, in bytes, limits were last sized for.
pub const SIZED_FOR_SETTING: &str = "ONEUPTIME_MEMORY_SIZED_FOR";
/// Relative memory change beyond which limits are resized.
pub const RESIZE_BEYOND: f64 = 0.05;
/// A manually set limit below this share of sized budget triggers a warning.
pub const FAR_BELOW: f64 = 0.5;
/// The scale overlay file name.
pub const SCALE_OVERLAY: &str = "docker-compose.scale.yml";
/// Share of memory targeted by the scale overlay.
pub const SCALE_SHARE: f64 = 0.85;
/// The scale overlay's Valkey memory setting.
pub const SCALE_VALKEY_SETTING: &str = "SCALE_VALKEY_MAX_MEMORY";
/// Scale overlay default Valkey memory in MiB.
pub const SCALE_UNSET_VALKEY_MB: f64 = 4096.0;
/// Scale overlay default PostgreSQL shared buffers in MiB.
pub const SCALE_UNSET_POSTGRES_SHARED_BUFFERS_MB: f64 = 1024.0;
/// Stock default PostgreSQL shared buffers in MiB.
pub const UNSET_POSTGRES_SHARED_BUFFERS_MB: f64 = 256.0;
/// Maximum memory share kept for a single OneUptime service in MiB.
pub const MOST_KEPT_MB: u64 = 8096;

const PROFILES_SETTING: &str = "COMPOSE_PROFILES";
const CLICKHOUSE_SETTING: &str = "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE";
const CLICKHOUSE_RATIO_SETTING: &str = "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO";
const UNSET_CLICKHOUSE_RATIO: f64 = 0.8;
const RUNNER_REPLICAS_SETTING: &str = "GLOBAL_RUNNER_REPLICAS";
const POSTGRES_SHARED_BUFFERS_SETTING: &str = "POSTGRES_SHARED_BUFFERS";
const PROBE_1_LIMIT_SETTING: &str = "GLOBAL_PROBE_1_MEMORY_LIMIT";
const PROBE_1_SYNTHETIC_SETTINGS: [&str; 2] = [
    "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY",
    "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES",
];

/// The low-RAM overlay name (`ONEUPTIME_COMPOSE_OVERLAY=low-ram`).
pub const LOW_RAM_NAME: &str = "low-ram";
/// Setting controlling enabled product modules.
pub const PRODUCTS_SETTING: &str = "SERVER_PRODUCTS";
/// Product profile bundled with the low-RAM overlay.
pub const LOW_RAM_PRODUCTS: &str = "monitoring-and-status-pages";
/// What the low-RAM profile runs, in words.
pub const WHAT_IT_RUNS: &str =
    "monitoring, status pages, incidents and on-call in 4 to 8 GB, without telemetry";
/// Prompt shown when offering the low-RAM profile interactively.
pub const LOW_RAM_QUESTION: &str =
    "    Run the low-RAM profile? It runs monitoring, status pages, incidents and on-call in 4 to 8 GB, without telemetry. [Y/n] ";

/// Which Compose stack's memory budgets apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetMode {
    /// Stock `docker-compose.yml`.
    Stock,
    /// `docker-compose.scale.yml` scale overlay.
    Scale,
}

const ALL_MODES: [BudgetMode; 2] = [BudgetMode::Stock, BudgetMode::Scale];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BudgetUnit {
    Bytes,
    Valkey,
    Container,
    Megabytes,
}

#[derive(Debug, Clone, Copy)]
struct ReplicasSpec {
    setting: &'static str,
    unset: u64,
}

#[derive(Debug, Clone, Copy)]
struct BudgetEntry {
    service: Option<&'static str>,
    setting: Option<&'static str>,
    wrote_to: Option<&'static str>,
    divisor: Option<u64>,
    minimum_mb: u64,
    maximum_mb: Option<u64>,
    unit: BudgetUnit,
    unset_mb: Option<f64>,
    counted: bool,
    remainder: bool,
    held_by: &'static [&'static str],
    replicas: Option<ReplicasSpec>,
    profile: Option<&'static str>,
}

const STOCK_BUDGETS: [BudgetEntry; 7] = [
    BudgetEntry {
        service: Some("app"),
        setting: None,
        wrote_to: Some("APP_NODE_MAX_HEAP_MB"),
        divisor: Some(4),
        minimum_mb: 1536,
        maximum_mb: None,
        unit: BudgetUnit::Megabytes,
        unset_mb: None,
        counted: true,
        remainder: false,
        held_by: &[],
        replicas: None,
        profile: None,
    },
    BudgetEntry {
        service: None,
        setting: Some(CLICKHOUSE_SETTING),
        wrote_to: None,
        divisor: Some(3),
        minimum_mb: 1024,
        maximum_mb: None,
        unit: BudgetUnit::Bytes,
        unset_mb: None,
        counted: true,
        remainder: false,
        held_by: &[],
        replicas: None,
        profile: None,
    },
    BudgetEntry {
        service: None,
        setting: Some("VALKEY_MAX_MEMORY"),
        wrote_to: None,
        divisor: Some(16),
        minimum_mb: 256,
        maximum_mb: None,
        unit: BudgetUnit::Valkey,
        unset_mb: Some(2048.0),
        counted: true,
        remainder: false,
        held_by: &[],
        replicas: None,
        profile: None,
    },
    BudgetEntry {
        service: Some("probe-1"),
        setting: None,
        wrote_to: Some("GLOBAL_PROBE_1_NODE_MAX_HEAP_MB"),
        divisor: Some(16),
        minimum_mb: 384,
        maximum_mb: None,
        unit: BudgetUnit::Megabytes,
        unset_mb: None,
        counted: true,
        remainder: false,
        held_by: &[],
        replicas: None,
        profile: None,
    },
    BudgetEntry {
        service: None,
        setting: Some(PROBE_1_LIMIT_SETTING),
        wrote_to: None,
        divisor: None,
        minimum_mb: 2048,
        maximum_mb: None,
        unit: BudgetUnit::Container,
        unset_mb: None,
        counted: false,
        remainder: false,
        held_by: &PROBE_1_SYNTHETIC_SETTINGS,
        replicas: None,
        profile: None,
    },
    BudgetEntry {
        service: Some("ingress"),
        setting: None,
        wrote_to: Some("INGRESS_NODE_MAX_HEAP_MB"),
        divisor: Some(20),
        minimum_mb: 384,
        maximum_mb: None,
        unit: BudgetUnit::Megabytes,
        unset_mb: None,
        counted: true,
        remainder: false,
        held_by: &[],
        replicas: None,
        profile: None,
    },
    BudgetEntry {
        service: Some("global-runner"),
        setting: None,
        wrote_to: Some("GLOBAL_RUNNER_NODE_MAX_HEAP_MB"),
        divisor: Some(20),
        minimum_mb: 384,
        maximum_mb: None,
        unit: BudgetUnit::Megabytes,
        unset_mb: None,
        counted: true,
        remainder: false,
        held_by: &[],
        replicas: Some(ReplicasSpec {
            setting: RUNNER_REPLICAS_SETTING,
            unset: 1,
        }),
        profile: None,
    },
];

const SCALE_BUDGETS: [BudgetEntry; 9] = [
    BudgetEntry {
        service: Some("app"),
        setting: None,
        wrote_to: Some("APP_NODE_MAX_HEAP_MB"),
        divisor: Some(8),
        minimum_mb: 1536,
        maximum_mb: Some(MOST_KEPT_MB),
        unit: BudgetUnit::Megabytes,
        unset_mb: None,
        counted: true,
        remainder: false,
        held_by: &[],
        replicas: None,
        profile: None,
    },
    BudgetEntry {
        service: Some("worker"),
        setting: None,
        wrote_to: Some("WORKER_NODE_MAX_HEAP_MB"),
        divisor: Some(28),
        minimum_mb: 512,
        maximum_mb: Some(MOST_KEPT_MB),
        unit: BudgetUnit::Megabytes,
        unset_mb: None,
        counted: true,
        remainder: false,
        held_by: &[],
        replicas: Some(ReplicasSpec {
            setting: "WORKER_REPLICAS",
            unset: 2,
        }),
        profile: Some("worker"),
    },
    BudgetEntry {
        service: Some("critical-worker"),
        setting: None,
        wrote_to: Some("CRITICAL_WORKER_NODE_MAX_HEAP_MB"),
        divisor: Some(28),
        minimum_mb: 512,
        maximum_mb: Some(MOST_KEPT_MB),
        unit: BudgetUnit::Megabytes,
        unset_mb: None,
        counted: true,
        remainder: false,
        held_by: &[],
        replicas: Some(ReplicasSpec {
            setting: "CRITICAL_WORKER_REPLICAS",
            unset: 2,
        }),
        profile: Some("critical-worker"),
    },
    BudgetEntry {
        service: Some("telemetry-writer"),
        setting: None,
        wrote_to: Some("TELEMETRY_WRITER_NODE_MAX_HEAP_MB"),
        divisor: Some(40),
        minimum_mb: 384,
        maximum_mb: Some(MOST_KEPT_MB),
        unit: BudgetUnit::Megabytes,
        unset_mb: None,
        counted: true,
        remainder: false,
        held_by: &[],
        replicas: Some(ReplicasSpec {
            setting: "TELEMETRY_WRITER_REPLICAS",
            unset: 2,
        }),
        profile: Some("telemetry-writer"),
    },
    BudgetEntry {
        service: None,
        setting: Some(CLICKHOUSE_SETTING),
        wrote_to: None,
        divisor: None,
        minimum_mb: 1024,
        maximum_mb: None,
        unit: BudgetUnit::Bytes,
        unset_mb: None,
        counted: true,
        remainder: true,
        held_by: &[],
        replicas: None,
        profile: None,
    },
    BudgetEntry {
        service: Some("probe-1"),
        setting: None,
        wrote_to: Some("GLOBAL_PROBE_1_NODE_MAX_HEAP_MB"),
        divisor: Some(32),
        minimum_mb: 384,
        maximum_mb: Some(MOST_KEPT_MB),
        unit: BudgetUnit::Megabytes,
        unset_mb: None,
        counted: true,
        remainder: false,
        held_by: &[],
        replicas: None,
        profile: None,
    },
    BudgetEntry {
        service: None,
        setting: Some(PROBE_1_LIMIT_SETTING),
        wrote_to: None,
        divisor: Some(8),
        minimum_mb: 2048,
        maximum_mb: None,
        unit: BudgetUnit::Container,
        unset_mb: None,
        counted: false,
        remainder: false,
        held_by: &PROBE_1_SYNTHETIC_SETTINGS,
        replicas: None,
        profile: None,
    },
    BudgetEntry {
        service: Some("ingress"),
        setting: None,
        wrote_to: Some("INGRESS_NODE_MAX_HEAP_MB"),
        divisor: Some(40),
        minimum_mb: 384,
        maximum_mb: Some(MOST_KEPT_MB),
        unit: BudgetUnit::Megabytes,
        unset_mb: None,
        counted: true,
        remainder: false,
        held_by: &[],
        replicas: None,
        profile: None,
    },
    BudgetEntry {
        service: Some("global-runner"),
        setting: None,
        wrote_to: Some("GLOBAL_RUNNER_NODE_MAX_HEAP_MB"),
        divisor: Some(40),
        minimum_mb: 384,
        maximum_mb: Some(MOST_KEPT_MB),
        unit: BudgetUnit::Megabytes,
        unset_mb: None,
        counted: true,
        remainder: false,
        held_by: &[],
        replicas: Some(ReplicasSpec {
            setting: RUNNER_REPLICAS_SETTING,
            unset: 1,
        }),
        profile: None,
    },
];

fn budgets_of(mode: BudgetMode) -> &'static [BudgetEntry] {
    match mode {
        BudgetMode::Stock => &STOCK_BUDGETS,
        BudgetMode::Scale => &SCALE_BUDGETS,
    }
}

fn budget_of(setting: &str, mode: BudgetMode) -> Option<&'static BudgetEntry> {
    budgets_of(mode)
        .iter()
        .find(|entry| entry.setting == Some(setting))
}

fn written_settings() -> Vec<&'static str> {
    let mut settings = Vec::new();
    for mode in ALL_MODES {
        for entry in budgets_of(mode) {
            if let Some(setting) = entry.setting.or(entry.wrote_to) {
                if !settings.contains(&setting) {
                    settings.push(setting);
                }
            }
        }
    }
    settings
}

fn is_heap_setting(setting: &str) -> bool {
    ALL_MODES.iter().any(|&mode| {
        budgets_of(mode)
            .iter()
            .any(|entry| entry.wrote_to == Some(setting))
    })
}

fn tier_word(profile: &str) -> &'static str {
    match profile {
        "worker" => "workers",
        "critical-worker" => "critical workers",
        "telemetry-writer" => "telemetry writers",
        _ => "containers",
    }
}

/// Whether `compose_file` (split by `separator`) names a file whose basename is `name`.
pub fn names_file(compose_file: Option<&str>, separator: &str, name: &str) -> bool {
    let sep = if separator.is_empty() { ":" } else { separator };
    compose_file.unwrap_or_default().split(sep).any(|entry| {
        let trimmed = entry.trim();
        !trimmed.is_empty() && file_name_of(trimmed) == name
    })
}

/// Whether `COMPOSE_FILE` names `docker-compose.low-ram.yml`.
pub fn uses_low_ram_override(compose_file: Option<&str>, separator: &str) -> bool {
    names_file(compose_file, separator, LOW_RAM_OVERRIDE)
}

/// Which stack `COMPOSE_FILE` starts: `Scale` if `docker-compose.scale.yml` is named, else `Stock`.
pub fn mode_of(compose_file: Option<&str>, separator: &str) -> BudgetMode {
    if names_file(compose_file, separator, SCALE_OVERLAY) {
        BudgetMode::Scale
    } else {
        BudgetMode::Stock
    }
}

/// Whether `COMPOSE_PROFILES` runs `profile`.
pub fn runs_profile(profiles: Option<&str>, profile: &str) -> bool {
    profiles
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .any(|each| each == profile || each == "*")
}

/// Whether the scale overlay starts its Valkey (any non-empty profile listed).
pub fn overlay_runs_valkey(profiles: Option<&str>) -> bool {
    profiles
        .unwrap_or_default()
        .split(',')
        .any(|each| !each.trim().is_empty())
}

/// Whether stock memory limits are sized for `memory_bytes`.
pub fn is_sized(memory_bytes: u64) -> bool {
    memory_bytes > 0 && memory_bytes < SIZED_BELOW_BYTES
}

/// Whether memory limits are sized for `memory_bytes` in `mode`.
pub fn is_sized_in(memory_bytes: u64, mode: BudgetMode) -> bool {
    match mode {
        BudgetMode::Scale => memory_bytes > 0,
        BudgetMode::Stock => is_sized(memory_bytes),
    }
}

/// The memory `ONEUPTIME_MEMORY_SIZED_FOR` records, in bytes.
pub fn sized_for_of(settings: &Settings) -> Option<u64> {
    let text = settings.trimmed(SIZED_FOR_SETTING);
    if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
        text.parse::<u64>().ok().filter(|&v| v > 0)
    } else {
        None
    }
}

/// The target memory size for sizing, keeping `sized_for` within 5%.
pub fn target_of(sized_for: Option<u64>, memory_bytes: u64, mode: BudgetMode) -> Option<u64> {
    if !is_sized_in(memory_bytes, mode) {
        return None;
    }
    if let Some(prev) = sized_for.filter(|&v| is_sized_in(v, mode)) {
        let diff = (memory_bytes as f64 - prev as f64).abs();
        if diff <= prev as f64 * RESIZE_BEYOND {
            return Some(prev);
        }
    }
    Some(memory_bytes)
}

fn replicas_of(entry: &BudgetEntry, settings: &Settings) -> u64 {
    let Some(spec) = entry.replicas else {
        return 1;
    };
    let text = settings.trimmed(spec.setting);
    if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
        text.parse::<u64>().unwrap_or(spec.unset)
    } else {
        spec.unset
    }
}

fn sized_mb_of(entry: &BudgetEntry, memory_bytes: u64) -> u64 {
    let Some(divisor) = entry.divisor else {
        return entry.minimum_mb;
    };
    let share = ((memory_bytes as f64 / MEBIBYTE as f64 / divisor as f64 / STEP_MB as f64).floor()
        as u64)
        .saturating_mul(STEP_MB);
    let floored = share.max(entry.minimum_mb);
    match entry.maximum_mb {
        Some(max) => floored.min(max),
        None => floored,
    }
}

fn written_value_of(unit: BudgetUnit, megabytes: u64) -> String {
    match unit {
        BudgetUnit::Bytes => megabytes.saturating_mul(MEBIBYTE).to_string(),
        BudgetUnit::Valkey => format!("{megabytes}mb"),
        BudgetUnit::Container => format!("{megabytes}m"),
        BudgetUnit::Megabytes => megabytes.to_string(),
    }
}

/// One computed budget share or setting limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetShare {
    /// Service name (for unconfigured service shares).
    pub service: Option<&'static str>,
    /// Setting name (for limits written to `config.env`).
    pub setting: Option<&'static str>,
    /// Legacy heap setting name (written up to 18.7.0).
    pub wrote_to: Option<&'static str>,
    /// Sized amount in MiB.
    pub megabytes: u64,
    /// Formatted value for `config.env`, when `setting` is `Some`.
    pub value: Option<String>,
}

/// Computes every limit and service share for `memory_bytes` in `mode`.
pub fn shares_of(memory_bytes: u64, mode: BudgetMode, valkey_runs: bool) -> Vec<BudgetShare> {
    if !is_sized_in(memory_bytes, mode) {
        return Vec::new();
    }
    let budgets = budgets_of(mode);
    let sized: Vec<Option<u64>> = budgets
        .iter()
        .map(|entry| (!entry.remainder).then(|| sized_mb_of(entry, memory_bytes)))
        .collect();
    let mut others_mb = if valkey_runs {
        SCALE_UNSET_VALKEY_MB
    } else {
        0.0
    } + SCALE_UNSET_POSTGRES_SHARED_BUFFERS_MB;
    for (entry, maybe_mb) in budgets.iter().zip(sized.iter()) {
        if !entry.remainder && entry.counted {
            let mb = maybe_mb.unwrap_or(0) as f64;
            let reps = entry.replicas.map_or(1, |r| r.unset) as f64;
            others_mb += mb * reps;
        }
    }
    budgets
        .iter()
        .zip(sized.iter())
        .map(|(entry, maybe_mb)| {
            let megabytes = if entry.remainder {
                let raw = (((memory_bytes as f64 / MEBIBYTE as f64) * SCALE_SHARE - others_mb)
                    / STEP_MB as f64)
                    .floor()
                    * STEP_MB as f64;
                if raw <= entry.minimum_mb as f64 {
                    entry.minimum_mb
                } else {
                    raw as u64
                }
            } else {
                maybe_mb.unwrap_or(entry.minimum_mb)
            };
            if entry.service.is_some() {
                BudgetShare {
                    service: entry.service,
                    setting: None,
                    wrote_to: entry.wrote_to,
                    megabytes,
                    value: None,
                }
            } else {
                BudgetShare {
                    service: None,
                    setting: entry.setting,
                    wrote_to: None,
                    megabytes,
                    value: Some(written_value_of(entry.unit, megabytes)),
                }
            }
        })
        .collect()
}

/// Only the setting limits written into `config.env` for `memory_bytes`.
pub fn budget_for(memory_bytes: u64, mode: BudgetMode, valkey_runs: bool) -> Vec<BudgetShare> {
    shares_of(memory_bytes, mode, valkey_runs)
        .into_iter()
        .filter(|share| share.setting.is_some())
        .collect()
}

fn written_values_of(
    sized_for: Option<u64>,
    memory_bytes: u64,
    mode: BudgetMode,
) -> HashMap<&'static str, Vec<String>> {
    let mut values: HashMap<&'static str, Vec<String>> = HashMap::new();
    let mut add = |limits: Vec<BudgetShare>| {
        for limit in limits {
            let Some(setting) = limit.setting.or(limit.wrote_to) else {
                continue;
            };
            let value = limit.value.unwrap_or_else(|| limit.megabytes.to_string());
            let list = values.entry(setting).or_default();
            if !list.contains(&value) {
                list.push(value);
            }
        }
    };
    for valkey_runs in [true, false] {
        match sized_for {
            None => add(shares_of(memory_bytes, mode, valkey_runs)),
            Some(prev) => {
                for each in ALL_MODES {
                    add(shares_of(prev, each, valkey_runs));
                }
            }
        }
    }
    values
}

fn parse_valkey_bytes(text: &str) -> Option<f64> {
    let split = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let (digits, suffix) = text.split_at(split);
    if digits.is_empty() || !suffix.bytes().all(|b| b.is_ascii_lowercase()) {
        return None;
    }
    let number: f64 = digits.parse().ok()?;
    let unit: f64 = match suffix {
        "" | "b" => 1.0,
        "k" => 1000.0,
        "kb" => 1024.0,
        "m" => 1_000_000.0,
        "mb" => MEBIBYTE as f64,
        "g" => GIGABYTE as f64,
        "gb" => 1024.0 * MEBIBYTE as f64,
        _ => return None,
    };
    Some(number * unit)
}

fn parse_container_bytes(text: &str) -> Option<f64> {
    let mut num_end = 0;
    let mut saw_dot = false;
    let bytes = text.as_bytes();
    while num_end < bytes.len() {
        let b = bytes[num_end];
        if b.is_ascii_digit() {
            num_end += 1;
        } else if b == b'.' && !saw_dot && num_end > 0 {
            saw_dot = true;
            num_end += 1;
        } else {
            break;
        }
    }
    if num_end == 0 || text[..num_end].ends_with('.') {
        return None;
    }
    let number: f64 = text[..num_end].parse().ok()?;
    let rest = text[num_end..]
        .strip_prefix(' ')
        .unwrap_or(&text[num_end..]);
    let (prefix, tail) = match rest.as_bytes().first() {
        Some(b'k' | b'm' | b'g' | b't') => (&rest[..1], &rest[1..]),
        _ => ("", rest),
    };
    let tail = tail.strip_prefix('i').unwrap_or(tail);
    let tail = tail.strip_prefix('b').unwrap_or(tail);
    if !tail.is_empty() {
        return None;
    }
    let mult: f64 = match prefix {
        "" => 1.0,
        "k" => 1024.0,
        "m" => MEBIBYTE as f64,
        "g" => 1024.0 * MEBIBYTE as f64,
        "t" => 1024.0 * 1024.0 * MEBIBYTE as f64,
        _ => return None,
    };
    Some(number * mult)
}

fn megabytes_of(unit: BudgetUnit, value: Option<&str>) -> Option<f64> {
    let text = value.unwrap_or_default().trim().to_ascii_lowercase();
    if text.is_empty() {
        return None;
    }
    match unit {
        BudgetUnit::Bytes => {
            if text.bytes().all(|b| b.is_ascii_digit()) {
                text.parse::<f64>().ok().map(|v| v / MEBIBYTE as f64)
            } else {
                None
            }
        }
        BudgetUnit::Container => parse_container_bytes(&text).map(|v| v / MEBIBYTE as f64),
        BudgetUnit::Valkey => parse_valkey_bytes(&text).map(|v| v / MEBIBYTE as f64),
        BudgetUnit::Megabytes => text.parse::<f64>().ok(),
    }
}

fn holds_mb_of(unit: BudgetUnit, value: Option<&str>) -> Option<f64> {
    megabytes_of(unit, value).filter(|&v| v > 0.0)
}

/// Parses `POSTGRES_SHARED_BUFFERS` in MiB, falling back to `unset_mb`.
pub fn shared_buffers_mb_of(value: Option<&str>, unset_mb: f64) -> f64 {
    let text = value.unwrap_or_default().trim().to_ascii_lowercase();
    let split = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let (digits, rest) = text.split_at(split);
    let suffix = rest.trim_start();
    if digits.is_empty() || !suffix.bytes().all(|b| b.is_ascii_lowercase()) {
        return unset_mb;
    }
    let Ok(number) = digits.parse::<f64>() else {
        return unset_mb;
    };
    let unit: f64 = match suffix {
        "" => 8.0 * 1024.0,
        "kb" => 1024.0,
        "mb" => MEBIBYTE as f64,
        "gb" => 1024.0 * MEBIBYTE as f64,
        "tb" => 1024.0 * 1024.0 * MEBIBYTE as f64,
        _ => return unset_mb,
    };
    (number * unit) / MEBIBYTE as f64
}

/// Computes the total configured memory budget in MiB (`MemoryBudget.js::limitsTotalMb`).
pub fn limits_total_mb(
    settings: &Settings,
    memory_bytes: u64,
    mode: BudgetMode,
    profiles: Option<&str>,
) -> f64 {
    let memory_mb = memory_bytes as f64 / MEBIBYTE as f64;
    let scale = mode == BudgetMode::Scale;
    let running = profiles.or_else(|| settings.get(PROFILES_SETTING));
    let mut total = shared_buffers_mb_of(
        settings.get(POSTGRES_SHARED_BUFFERS_SETTING),
        if scale {
            SCALE_UNSET_POSTGRES_SHARED_BUFFERS_MB
        } else {
            UNSET_POSTGRES_SHARED_BUFFERS_MB
        },
    );
    if scale && overlay_runs_valkey(running) {
        let valkey = megabytes_of(BudgetUnit::Valkey, settings.get(SCALE_VALKEY_SETTING));
        total += valkey.unwrap_or(SCALE_UNSET_VALKEY_MB);
    }
    for entry in budgets_of(mode) {
        if !entry.counted
            || entry
                .profile
                .is_some_and(|profile| !runs_profile(running, profile))
        {
            continue;
        }
        if entry.service.is_some() {
            total += sized_mb_of(entry, memory_bytes) as f64 * replicas_of(entry, settings) as f64;
            continue;
        }
        let Some(setting) = entry.setting else {
            continue;
        };
        let configured = megabytes_of(entry.unit, settings.get(setting));
        if setting == CLICKHOUSE_SETTING {
            let ratio = settings
                .get(CLICKHOUSE_RATIO_SETTING)
                .and_then(|v| v.trim().parse::<f64>().ok())
                .filter(|&v| v.is_finite() && v > 0.0)
                .unwrap_or(UNSET_CLICKHOUSE_RATIO);
            let by_ratio = memory_mb * ratio;
            total += match configured {
                Some(v) if v > 0.0 => v.min(by_ratio),
                _ => by_ratio,
            };
            continue;
        }
        total += configured.unwrap_or_else(|| entry.unset_mb.unwrap_or(0.0));
    }
    total
}

/// Replaces each key on its last assignment line, or appends non-empty missing keys at end.
pub fn with_values(contents: &str, values: &[(String, String)]) -> String {
    let mut lines: Vec<String> = contents.split('\n').map(str::to_string).collect();
    let mut missing: Vec<(&str, &str)> = Vec::new();
    for (key, value) in values {
        let line_refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        match last_assignment_of(&line_refs, key) {
            Some(index) => {
                let (body, ending) = split_line_ending(&lines[index]);
                let eq = body.find('=').map_or(body.len(), |at| at + 1);
                lines[index] = format!("{}{value}{ending}", &body[..eq]);
            }
            None => {
                if !value.is_empty() {
                    missing.push((key.as_str(), value.as_str()));
                }
            }
        }
    }
    let mut written = lines.join("\n");
    if !missing.is_empty() {
        let newline = if contents.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        if !written.is_empty() && !written.ends_with('\n') {
            written.push_str(newline);
        }
        for (key, value) in missing {
            written.push_str(&format!("{key}={value}{newline}"));
        }
    }
    written
}

/// A newly sized or emptied setting assignment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingChange {
    /// Setting name.
    pub setting: String,
    /// Assigned or previous value.
    pub value: String,
}

/// A limit resized from one auto-sized value to another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResizedLimit {
    /// Setting name.
    pub setting: String,
    /// Previous value.
    pub from: String,
    /// New value.
    pub to: String,
}

/// A limit already set in `config.env` and kept untouched.
#[derive(Debug, Clone, PartialEq)]
pub struct KeptLimit {
    /// Setting name.
    pub setting: String,
    /// Existing value.
    pub value: String,
    /// Parsed megabytes, if valid.
    pub megabytes: Option<f64>,
    /// Value that would have been auto-sized.
    pub sized_value: String,
    /// Megabytes that would have been auto-sized.
    pub sized_megabytes: u64,
}

/// A manually configured limit far below the auto-sized value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BelowLimit {
    /// Setting name.
    pub setting: String,
    /// Configured value.
    pub value: String,
    /// Auto-sized value.
    pub sized_value: String,
}

/// A limit withheld because another setting holds it back (e.g. probe-1 synthetic settings).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldLimit {
    /// Setting name that was not set.
    pub setting: String,
    /// Value that would have been set.
    pub value: String,
    /// Settings holding it back.
    pub by: Vec<SettingChange>,
}

/// Result of `size_memory_budget`.
#[derive(Debug, Clone)]
pub struct SizedBudget {
    /// Updated `config.env` contents.
    pub contents: String,
    /// Limits newly set.
    pub sized: Vec<SettingChange>,
    /// Limits resized after memory changed.
    pub resized: Vec<ResizedLimit>,
    /// Limits emptied (including legacy `*_NODE_MAX_HEAP_MB`).
    pub emptied: Vec<SettingChange>,
    /// Existing limits kept as written.
    pub kept: Vec<KeptLimit>,
    /// Manually set limits below half of sized budget.
    pub below: Vec<BelowLimit>,
    /// Limits held back by another setting.
    pub held: Vec<HeldLimit>,
    /// Previously recorded `ONEUPTIME_MEMORY_SIZED_FOR`, if any.
    pub sized_for: Option<u64>,
    /// New target memory size, if any.
    pub target: Option<u64>,
}

/// Pure port of `MemoryBudget.js::sizeMemoryBudget`.
pub fn size_memory_budget(
    contents: &str,
    memory_bytes: u64,
    mode: BudgetMode,
    compose_profiles: Option<&str>,
) -> SizedBudget {
    let settings = Settings::parse(contents);
    let sized_for = sized_for_of(&settings);
    let mut result = SizedBudget {
        contents: contents.to_string(),
        sized: Vec::new(),
        resized: Vec::new(),
        emptied: Vec::new(),
        kept: Vec::new(),
        below: Vec::new(),
        held: Vec::new(),
        sized_for,
        target: None,
    };
    if memory_bytes == 0 {
        return result;
    }
    let target = target_of(sized_for, memory_bytes, mode);
    let valkey_runs =
        overlay_runs_valkey(compose_profiles.or_else(|| settings.get(PROFILES_SETTING)));
    let budget = match target {
        Some(target_bytes) => budget_for(target_bytes, mode, valkey_runs),
        None => Vec::new(),
    };
    let written = written_values_of(sized_for, memory_bytes, mode);
    let is_written = |setting: &str, value: &str| {
        written
            .get(setting)
            .is_some_and(|list| list.iter().any(|item| item == value.trim()))
    };
    let mut values: Vec<(String, String)> = Vec::new();
    let mut adopted = false;
    result.target = target;

    for limit in &budget {
        let Some(setting) = limit.setting else {
            continue;
        };
        let Some(entry) = budget_of(setting, mode) else {
            continue;
        };
        let limit_value = limit.value.clone().unwrap_or_default();
        let current = settings.get(setting).filter(|v| !v.is_empty());
        let held_by: Vec<SettingChange> = entry
            .held_by
            .iter()
            .filter_map(|&name| {
                settings
                    .get(name)
                    .filter(|v| !v.is_empty())
                    .map(|value| SettingChange {
                        setting: name.to_string(),
                        value: value.to_string(),
                    })
            })
            .collect();

        let Some(value) = current else {
            if !held_by.is_empty() {
                result.held.push(HeldLimit {
                    setting: setting.to_string(),
                    value: limit_value,
                    by: held_by,
                });
            } else {
                values.push((setting.to_string(), limit_value.clone()));
                result.sized.push(SettingChange {
                    setting: setting.to_string(),
                    value: limit_value,
                });
            }
            continue;
        };

        if is_written(setting, value) {
            adopted = true;
            if value.trim() != limit_value {
                values.push((setting.to_string(), limit_value.clone()));
                result.resized.push(ResizedLimit {
                    setting: setting.to_string(),
                    from: value.to_string(),
                    to: limit_value,
                });
                continue;
            }
        }

        let megabytes = megabytes_of(entry.unit, Some(value));
        let holds = holds_mb_of(entry.unit, Some(value));
        result.kept.push(KeptLimit {
            setting: setting.to_string(),
            value: value.to_string(),
            megabytes,
            sized_value: limit_value.clone(),
            sized_megabytes: limit.megabytes,
        });
        if holds.is_some_and(|h| h < limit.megabytes as f64 * FAR_BELOW) {
            result.below.push(BelowLimit {
                setting: setting.to_string(),
                value: value.to_string(),
                sized_value: limit_value,
            });
        }
    }

    for setting in written_settings() {
        let Some(value) = settings.get(setting).filter(|v| !v.is_empty()) else {
            continue;
        };
        let in_budget = budget.iter().any(|limit| limit.setting == Some(setting));
        if !in_budget && is_written(setting, value) {
            values.push((setting.to_string(), String::new()));
            result.emptied.push(SettingChange {
                setting: setting.to_string(),
                value: value.to_string(),
            });
        }
    }

    match target {
        None => {
            if sized_for.is_some() {
                values.push((SIZED_FOR_SETTING.to_string(), String::new()));
            }
        }
        Some(target_bytes) => {
            if Some(target_bytes) != sized_for
                && (!result.sized.is_empty() || !result.resized.is_empty() || adopted)
            {
                values.push((SIZED_FOR_SETTING.to_string(), target_bytes.to_string()));
            }
        }
    }

    if !values.is_empty() {
        result.contents = with_values(contents, &values);
    }
    result
}

fn uncounted_of(settings: &Settings, mode: BudgetMode) -> &'static str {
    let Some(entry) = budget_of(PROBE_1_LIMIT_SETTING, mode) else {
        return "";
    };
    if megabytes_of(entry.unit, settings.get(PROBE_1_LIMIT_SETTING)).is_some_and(|v| v > 0.0) {
        ", not counting probe-1's synthetic checks, which its own limit holds"
    } else {
        ""
    }
}

/// Pure port of `MemoryBudget.js::budgetFindings`.
pub fn budget_findings(
    sized: &SizedBudget,
    memory_bytes: u64,
    mode: BudgetMode,
    settings: &Settings,
    compose_profiles: Option<&str>,
    report_total: bool,
) -> Vec<Finding> {
    let heaps: Vec<&SettingChange> = sized
        .emptied
        .iter()
        .filter(|entry| is_heap_setting(&entry.setting))
        .collect();
    let emptied: Vec<&SettingChange> = sized
        .emptied
        .iter()
        .filter(|entry| !is_heap_setting(&entry.setting))
        .collect();
    let mut findings = Vec::new();
    let assignments = |entries: &[&SettingChange]| -> String {
        let items: Vec<String> = entries
            .iter()
            .map(|e| format!("{}={}", e.setting, e.value))
            .collect();
        listed(&items)
    };

    if !heaps.is_empty() {
        let one = heaps.len() == 1;
        findings.push(Finding::ok(
            "memory-budget-heaps-emptied",
            format!(
                "Emptied {} in config.env, the Node.js {} npm start had sized there: OneUptime's services run no Node.js any more, so nothing reads {}. Delete {} when you like.",
                assignments(&heaps),
                if one { "heap" } else { "heaps" },
                if one { "it" } else { "them" },
                if one { "the line" } else { "the lines" },
            ),
        ));
    }

    if !is_sized_in(memory_bytes, mode) {
        let moved = sized.sized_for.is_some_and(|prev| {
            (memory_bytes as f64 - prev as f64).abs() > prev as f64 * RESIZE_BEYOND
        });
        if !emptied.is_empty() {
            let lead = match (moved, sized.sized_for) {
                (true, Some(prev)) => format!(
                    "Docker has {} now, so npm start emptied the memory limits it had sized for {}",
                    gigabytes(memory_bytes),
                    gigabytes(prev),
                ),
                _ => format!(
                    "Docker has {}, where npm start sizes no memory limit without the scale overlay, so it emptied the ones it had sized",
                    gigabytes(memory_bytes),
                ),
            };
            findings.push(Finding::ok(
                "memory-budget-emptied",
                format!(
                    "{lead} in config.env: {}. Each service takes its own default again, as on any server of 16 GB or more.",
                    assignments(&emptied)
                ),
            ));
        }
        return findings;
    }

    let total_bytes = (limits_total_mb(settings, memory_bytes, mode, compose_profiles)
        * MEBIBYTE as f64)
        .round() as u64;
    let share = ((total_bytes as f64 / memory_bytes as f64) * 100.0).round() as u64;
    let memory = gigabytes(memory_bytes);
    let uncounted = uncounted_of(settings, mode);
    let over_budget = report_total && total_bytes as f64 > memory_bytes as f64 * MOST_OF_THE_MEMORY;

    let mut changes: Vec<String> = sized
        .resized
        .iter()
        .map(|entry| format!("{} from {} to {}", entry.setting, entry.from, entry.to))
        .collect();
    changes.extend(
        sized
            .sized
            .iter()
            .map(|entry| format!("{}={}", entry.setting, entry.value)),
    );
    changes.extend(
        emptied
            .iter()
            .map(|entry| format!("{} emptied (it was {})", entry.setting, entry.value)),
    );

    if !changes.is_empty() {
        let sized_before = sized.sized_for.filter(|&prev| Some(prev) != sized.target);
        let head = match sized_before {
            Some(prev) => format!(
                "Docker has {memory} now, and had {} when npm start sized the memory limits, so it sized them again in config.env: ",
                gigabytes(prev)
            ),
            None => format!("Sized the memory limits to the {memory} Docker has, in config.env: "),
        };
        let total_part = if report_total && !over_budget {
            format!(
                " With {}PostgreSQL's shared buffers and what is kept for OneUptime's own services, the limits come to {}, {share}% of it{uncounted}.",
                if mode == BudgetMode::Scale {
                    "Valkey's memory, "
                } else {
                    ""
                },
                gigabytes(total_bytes),
            )
        } else {
            String::new()
        };
        findings.push(Finding::ok(
            "memory-budget-sized",
            format!(
                "{head}{}.{total_part} npm start sizes them again when Docker's memory changes, and keeps a value you change there: empty it to have it sized again.",
                listed(&changes),
            ),
        ));
    }

    if !sized.below.is_empty() {
        let one = sized.below.len() == 1;
        let below_items: Vec<String> = sized
            .below
            .iter()
            .map(|e| format!("{}={}", e.setting, e.value))
            .collect();
        let sized_items: Vec<String> = sized.below.iter().map(|e| e.sized_value.clone()).collect();
        findings.push(Finding::new(
            "memory-budget-below-recommended",
            Level::Warn,
            format!(
                "{} in config.env {} less than half of what npm start sizes {} to for the {memory} Docker has ({}), so {} may run out of memory when busy. npm start keeps {}: empty {} there to have {} sized.",
                listed(&below_items),
                if one { "is" } else { "are" },
                if one { "it" } else { "them" },
                listed(&sized_items),
                if one { "its service" } else { "their services" },
                if one { "it" } else { "them" },
                if one { "it" } else { "them" },
                if one { "it" } else { "them" },
            ),
            None,
        ));
    }

    if over_budget {
        let mut above: Vec<&KeptLimit> = sized
            .kept
            .iter()
            .filter(|entry| {
                budget_of(&entry.setting, mode).is_some_and(|b| b.counted)
                    && entry
                        .megabytes
                        .is_some_and(|mb| mb > entry.sized_megabytes as f64)
            })
            .collect();
        above.sort_by(|a, b| {
            let da = a.megabytes.unwrap_or(0.0) - a.sized_megabytes as f64;
            let db = b.megabytes.unwrap_or(0.0) - b.sized_megabytes as f64;
            db.total_cmp(&da)
        });
        let running = compose_profiles.or_else(|| settings.get(PROFILES_SETTING));
        let crowded: Vec<&BudgetEntry> = budgets_of(mode)
            .iter()
            .filter(|entry| {
                entry.profile.is_some_and(|p| runs_profile(running, p))
                    && entry
                        .replicas
                        .is_some_and(|r| replicas_of(entry, settings) > r.unset)
            })
            .collect();
        let fix = if !above.is_empty() {
            let one = above.len() == 1;
            let set_items: Vec<String> = above
                .iter()
                .map(|e| format!("{}={}", e.setting, e.value))
                .collect();
            let sized_items: Vec<String> = above.iter().map(|e| e.sized_value.clone()).collect();
            format!(
                "{} {} more than npm start gives this server ({}): empty {} in config.env and npm start sizes {}, or give Docker more memory.",
                listed(&set_items),
                if one { "is" } else { "are" },
                listed(&sized_items),
                if one { "it" } else { "them" },
                if one { "it" } else { "them" },
            )
        } else if !crowded.is_empty() {
            let few = crowded.len() == 1;
            let rep_items: Vec<String> = crowded
                .iter()
                .filter_map(|b| {
                    b.replicas
                        .map(|r| format!("{}={}", r.setting, replicas_of(b, settings)))
                })
                .collect();
            let words: Vec<&str> = crowded
                .iter()
                .filter_map(|b| b.profile.map(tier_word))
                .collect();
            let defaults: Vec<String> = crowded
                .iter()
                .filter_map(|b| b.replicas.map(|r| r.unset.to_string()))
                .collect();
            format!(
                "{} {} more {} than the scale overlay's {}, each with memory of its own: lower {} in config.env, or give Docker more memory.",
                listed(&rep_items),
                if few { "runs" } else { "run" },
                listed(&words),
                listed(&defaults),
                if few { "it" } else { "them" },
            )
        } else if mode == BudgetMode::Scale && is_sized(memory_bytes) {
            "The scale overlay is for servers of 16 GB or more, with a 4 GB Valkey and 1 GB of PostgreSQL shared buffers: give Docker more memory, or take docker-compose.scale.yml out of COMPOSE_FILE in config.env.".to_string()
        } else {
            "Lower the largest of them in config.env, or give Docker more memory.".to_string()
        };
        findings.push(Finding::new(
            "memory-budget-over-limit",
            Level::Warn,
            format!(
                "The memory limits in config.env and what is kept for OneUptime's own services come to {}, {share}% of the {memory} Docker has{uncounted}, so a busy moment can still run the server out of memory. {fix}",
                gigabytes(total_bytes),
            ),
            None,
        ));
    }

    for entry in &sized.held {
        let one = entry.by.len() == 1;
        let by_items: Vec<String> = entry
            .by
            .iter()
            .map(|s| format!("{}={}", s.setting, s.value))
            .collect();
        findings.push(Finding::new(
            "memory-budget-probe-limit-held",
            Level::Warn,
            format!(
                "probe-1 has no memory limit, so its synthetic checks have only the server's memory to hold them. config.env sets {}, which the probe keeps whatever its limit is, so npm start does not give it {}={}, which holds one check at a time. Empty {} there, and npm start sets that limit and the probe fits its checks to it.",
                listed(&by_items),
                entry.setting,
                entry.value,
                if one { "it" } else { "them" },
            ),
            None,
        ));
    }

    findings
}

/// Applies the memory budget to `config_path` and returns its findings (and updated contents when written).
pub fn apply_memory_budget(
    config_path: &Path,
    memory_bytes: u64,
    compose_file: Option<&str>,
    compose_path_separator: &str,
    compose_profiles: Option<&str>,
    report_total: bool,
) -> (Vec<Finding>, Option<String>) {
    if uses_low_ram_override(compose_file, compose_path_separator) {
        return (Vec::new(), None);
    }
    let mode = mode_of(compose_file, compose_path_separator);
    let contents = match fs::read_to_string(config_path) {
        Ok(contents) => contents,
        Err(error) => {
            return (
                vec![Finding::new(
                    "memory-budget-write-failed",
                    Level::Warn,
                    format!(
                        "Could not size the memory limits in config.env ({}), so each keeps the limit config.env has for it, or its own default.",
                        not_written_reason_of(&error)
                    ),
                    None,
                )],
                None,
            );
        }
    };
    let result = size_memory_budget(&contents, memory_bytes, mode, compose_profiles);
    let mut updated = None;
    if result.contents != contents {
        if let Err(error) = write_file_atomically(config_path, &result.contents, PRIVATE_MODE) {
            return (
                vec![Finding::new(
                    "memory-budget-write-failed",
                    Level::Warn,
                    format!(
                        "Could not size the memory limits in config.env ({}), so each keeps the limit config.env has for it, or its own default.",
                        not_written_reason_of(&error)
                    ),
                    None,
                )],
                None,
            );
        }
        updated = Some(result.contents.clone());
    }
    let after = Settings::parse(&result.contents);
    let findings = budget_findings(
        &result,
        memory_bytes,
        mode,
        &after,
        compose_profiles,
        report_total,
    );
    (findings, updated)
}

/// Low-RAM profile decision (`LowRamProfile.js`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LowRamAnswer {
    /// Turn on the low-RAM profile.
    Yes,
    /// Keep the full stack and record `ONEUPTIME_COMPOSE_OVERLAY=none`.
    No,
}

/// Whether the operator has not yet decided on the low-RAM profile (`LowRamProfile.js::isUndecided`).
pub fn is_low_ram_undecided(
    env: &Environment,
    compose_file: Option<&str>,
    separator: &str,
) -> bool {
    env.get(OVERLAY_SETTING)
        .map(str::trim)
        .unwrap_or_default()
        .is_empty()
        && !uses_low_ram_override(compose_file, separator)
}

/// Whether `config.env`'s settings turn the low-RAM profile on (`LowRamProfile.js::isOnIn`).
pub fn is_low_ram_on(settings: &Settings) -> bool {
    settings.trimmed(OVERLAY_SETTING) == LOW_RAM_NAME
        || uses_low_ram_override(
            settings.get("COMPOSE_FILE"),
            &settings.trimmed("COMPOSE_PATH_SEPARATOR"),
        )
}

/// Settings that turn on the low-RAM profile (`LowRamProfile.js::TURN_ON`).
pub const LOW_RAM_TURN_ON: &str =
    "ONEUPTIME_COMPOSE_OVERLAY=low-ram and SERVER_PRODUCTS=monitoring-and-status-pages";

/// Advice appended to the below-minimum-RAM line (`LowRamProfile.js::belowMinimumAdvice`).
pub fn below_minimum_advice(on: bool) -> String {
    if on {
        format!(
            "The low-RAM profile ({LOW_RAM_OVERRIDE}) is on, so OneUptime runs monitoring, status pages, incidents and on-call within it, without telemetry."
        )
    } else {
        format!(
            "To run {WHAT_IT_RUNS}, set {OVERLAY_SETTING}={LOW_RAM_NAME} and {PRODUCTS_SETTING}={LOW_RAM_PRODUCTS} in config.env, then run npm start again."
        )
    }
}

/// Advice for an OOM-killed container (`LowRamProfile.js::outOfMemoryAdvice`).
pub fn out_of_memory_advice(settings: &Settings) -> String {
    if is_low_ram_on(settings) {
        "Give Docker more RAM. The low-RAM profile is on, and holds each container to a memory limit of its own: to raise this one's, set its mem_limit in docker-compose.override.yml, which npm start reads after the profile, then run npm start.".to_string()
    } else {
        format!(
            "Give Docker more RAM, or turn on the low-RAM profile, which runs {WHAT_IT_RUNS}: set {OVERLAY_SETTING}={LOW_RAM_NAME} and {PRODUCTS_SETTING}={LOW_RAM_PRODUCTS} in config.env, then run npm start."
        )
    }
}

/// Parses an interactive answer to the low-RAM profile question (`LowRamProfile.js::answerOf`).
pub fn low_ram_answer_of(text: Option<&str>) -> Option<LowRamAnswer> {
    let answer = text?.trim().to_ascii_lowercase();
    match answer.as_str() {
        "" | "y" | "yes" => Some(LowRamAnswer::Yes),
        "n" | "no" => Some(LowRamAnswer::No),
        _ => None,
    }
}

/// Pure update of `config.env` contents for the low-RAM profile decision (`LowRamProfile.js::answeredContents`).
pub fn low_ram_answered_contents(
    contents: &str,
    answer: LowRamAnswer,
) -> (String, Vec<SettingChange>) {
    let mut written = Vec::new();
    let mut result = contents.to_string();
    let mut write = |setting: &str, value: &str| {
        result = set_setting(&result, setting, value);
        written.push(SettingChange {
            setting: setting.to_string(),
            value: value.to_string(),
        });
    };
    match answer {
        LowRamAnswer::Yes => {
            write(OVERLAY_SETTING, LOW_RAM_NAME);
            let products = Settings::parse(contents)
                .trimmed(PRODUCTS_SETTING)
                .to_ascii_lowercase();
            if products.is_empty() || products == "everything" {
                write(PRODUCTS_SETTING, LOW_RAM_PRODUCTS);
            }
        }
        LowRamAnswer::No => {
            write(OVERLAY_SETTING, NO_OVERLAY);
        }
    }
    (result, written)
}

/// Offers the low-RAM profile interactively on `console` and writes the answer to `config_path`.
pub fn offer_low_ram_profile(
    config_path: &Path,
    console: &mut Console<'_>,
) -> (Vec<Finding>, Option<String>) {
    let turn_on =
        format!("{OVERLAY_SETTING}={LOW_RAM_NAME} and {PRODUCTS_SETTING}={LOW_RAM_PRODUCTS}");
    let typed = console.ask(LOW_RAM_QUESTION);
    let Some(answer) = low_ram_answer_of(typed.as_deref()) else {
        let prefix = match typed.as_deref() {
            None => "No answer".to_string(),
            Some(raw) => format!("\"{}\" is not yes or no", raw.trim()),
        };
        return (
            vec![Finding::new(
                "low-ram-offer-unanswered",
                Level::Warn,
                format!(
                    "{prefix}, so config.env did not change and the full stack starts. To run the low-RAM profile, set {turn_on} there, then run npm start again."
                ),
                None,
            )],
            None,
        );
    };
    let contents = match fs::read_to_string(config_path) {
        Ok(contents) => contents,
        Err(error) => {
            return (
                vec![Finding::new(
                    "low-ram-offer-write-failed",
                    Level::Warn,
                    format!(
                        "Could not write your answer to config.env ({}), so the full stack starts. To run the low-RAM profile, set {turn_on} there, then run npm start again.",
                        not_written_reason_of(&error)
                    ),
                    None,
                )],
                None,
            );
        }
    };
    let (next_contents, written) = low_ram_answered_contents(&contents, answer);
    if let Err(error) = write_file_atomically(config_path, &next_contents, PRIVATE_MODE) {
        return (
            vec![Finding::new(
                "low-ram-offer-write-failed",
                Level::Warn,
                format!(
                    "Could not write your answer to config.env ({}), so the full stack starts. To run the low-RAM profile, set {turn_on} there, then run npm start again.",
                    not_written_reason_of(&error)
                ),
                None,
            )],
            None,
        );
    }
    let settings = Settings::parse(&next_contents);
    let assign_list: Vec<String> = written
        .iter()
        .map(|entry| format!("{}={}", entry.setting, entry.value))
        .collect();
    let assignments = listed(&assign_list);
    let message = match answer {
        LowRamAnswer::Yes => {
            let kept = if written.iter().any(|e| e.setting == PRODUCTS_SETTING) {
                String::new()
            } else {
                format!(
                    " {PRODUCTS_SETTING}={} stays as you set it.",
                    settings.trimmed(PRODUCTS_SETTING)
                )
            };
            format!(
                "Turned on the low-RAM profile: {assignments} in config.env.{kept} npm start and npm run update keep it. To run the full stack again, set {OVERLAY_SETTING}={NO_OVERLAY} there."
            )
        }
        LowRamAnswer::No => format!(
            "Kept the full stack: {assignments} in config.env, so npm start does not ask again. To run the low-RAM profile later, set {turn_on} there."
        ),
    };
    (
        vec![Finding::ok("low-ram-offer-recorded", message)],
        Some(next_contents),
    )
}
