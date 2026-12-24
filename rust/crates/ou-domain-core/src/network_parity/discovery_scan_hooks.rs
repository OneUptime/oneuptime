//! `NetworkDeviceDiscoveryScan` lifecycle hooks (`NetworkDeviceDiscoveryScanService`,
//! `#16558`):
//! - `on_before_create`: validates scan target (`cidr`) via `ScanTargetUtil` (including the
//!   32,768-host ceiling), normalizes/validates optional `name`, nulls empty numeric strings,
//!   validates/normalizes/mirrors `snmpConfigs`, checks `probeId` belongs to the project or is
//!   global and no probe that OneUptime hosts, and clears SNMP columns for ICMP-only scans.
//! - `on_create_success`: wakes the scan's probe (`ProbePendingWorkHints.markPending`,
//!   `discoveryScans`).
//! - `on_before_update`: validates `cidr`, `name`, `snmpConfigs`, probe ownership, and
//!   single-vs-multi legacy SNMP edits; computes per-row `ScanUpdatePlan` without writing
//!   non-updatable status columns into the caller's update payload.
//! - `on_update_success`: retires run results (`status = "Pending"`, clears results/counts) on
//!   sweep change, rebuilds `snmpConfigs` on legacy single-credential edits, re-derives
//!   `nextScanAt` on sweep/schedule edits (via root `ignore_hooks` write), and wakes the probe.
//! - `on_find_success`: refreshes `discoveredDevices[*].{isAlreadyRegistered, registeredDeviceId,
//!   sharedAddress}` live from current `"NetworkDevice"` inventory seen from each scan's probe.

use super::*;
use crate::infra_inventory::is_hosted_probe;
use crate::infra_jobs::discovery_scans::MINIMUM_RESCAN_INTERVAL_IN_MINUTES;
use crate::network_rules::scan_targets::{self, MAX_SCAN_HOSTS};
use crate::probe_pending_work::{self, feature};
use ou_cache::CacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{relation_id, InteractionProps, OnFind};

const PROBE_RELATION_KEYS: &[&str] = &["probeId", "probe"];
const SWEEP_COLUMNS: &[&str] = &[
    "cidr",
    "probeId",
    "isSnmpEnabled",
    "snmpConfigs",
    "snmpVersion",
    "snmpCommunityString",
    "snmpPort",
    "snmpV3SecurityLevel",
    "snmpV3Username",
    "snmpV3AuthProtocol",
    "snmpV3AuthKey",
    "snmpV3PrivProtocol",
    "snmpV3PrivKey",
];
const LEGACY_SNMP_COLUMNS: &[&str] = &[
    "snmpVersion",
    "snmpCommunityString",
    "snmpPort",
    "snmpV3SecurityLevel",
    "snmpV3Username",
    "snmpV3AuthProtocol",
    "snmpV3AuthKey",
    "snmpV3PrivProtocol",
    "snmpV3PrivKey",
];
const SNMP_CONFIG_COLUMNS: &[&str] = &[
    "snmpConfigs",
    "snmpVersion",
    "snmpCommunityString",
    "snmpPort",
    "snmpV3SecurityLevel",
    "snmpV3Username",
    "snmpV3AuthProtocol",
    "snmpV3AuthKey",
    "snmpV3PrivProtocol",
    "snmpV3PrivKey",
];
const NULLABLE_NUMBER_COLUMNS: &[&str] = &["snmpPort", "rescanIntervalInMinutes"];
const SCHEDULE_COLUMNS: &[&str] = &["isRecurring", "rescanIntervalInMinutes"];
const DISCOVERED_HOST_REGISTRATION_FIELDS: &[&str] =
    &["isAlreadyRegistered", "registeredDeviceId", "sharedAddress"];

const MAX_SCAN_NAME_LENGTH: usize = 100;
const MAX_SNMP_CONFIGS_PER_SCAN: usize = 10;
const MAX_SNMP_CONFIG_NAME_LENGTH: usize = 100;
const MAX_SNMP_CONFIG_SHORT_TEXT_LENGTH: usize = 100;
const MAX_SNMP_CONFIG_KEY_LENGTH: usize = 500;
const MINIMUM_SNMP_PORT: i64 = 1;
const MAXIMUM_SNMP_PORT: i64 = 65_535;
const LEGACY_SNMP_CONFIG_ID: &str = "legacy";
const LOOKUP_CHUNK_SIZE: usize = 500;

const RETIRE_RUN_STATUS_MESSAGE: &str = "Settings changed, so this scan is queued to run again. The hosts the previous run found have been cleared - they described settings this scan no longer has.";

/// `ModelHooks` for `"NetworkDeviceDiscoveryScan"` implementing Node's
/// `NetworkDeviceDiscoveryScanService` lifecycle hooks.
#[derive(Clone, Default)]
pub struct NetworkDiscoveryScanHooks {
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for NetworkDiscoveryScanHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkDiscoveryScanHooks")
            .field("has_cache", &self.cache.is_some())
            .finish()
    }
}

impl NetworkDiscoveryScanHooks {
    /// Builds `NetworkDiscoveryScanHooks` with an optional shared cache for waking probes.
    pub fn with_cache(cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self { cache }
    }
}

/// Additional `"NetworkDeviceDiscoveryScan"` hook wired by `ou_domain_core::hooks` (which
/// receives the app's `CacheBackend`) so creates and sweep-changing updates wake the scan's
/// probe via `probe-pending-work:<probeId>`.
#[derive(Clone, Default)]
pub struct NetworkDiscoveryScanWakeProbeHooks {
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for NetworkDiscoveryScanWakeProbeHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkDiscoveryScanWakeProbeHooks")
            .field("has_cache", &self.cache.is_some())
            .finish()
    }
}

impl NetworkDiscoveryScanWakeProbeHooks {
    /// Builds the wake-probe companion hook with `cache`.
    pub fn new(cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self { cache }
    }
}

#[derive(Debug, Clone)]
struct ScanUpdatePlan {
    is_sweep_changed: bool,
    is_legacy_snmp_written: bool,
    is_schedule_written: bool,
}

#[derive(Debug)]
struct ScanUpdatePlansCarry(HashMap<String, ScanUpdatePlan>);

#[derive(Debug)]
struct WakeProbeSweepCarry(HashSet<String>);

fn format_us_integer(mut n: u64) -> String {
    if n == 0 {
        return "0".to_string();
    }
    let mut digits = Vec::new();
    let mut count = 0usize;
    while n > 0 {
        if count > 0 && count.is_multiple_of(3) {
            digits.push(',');
        }
        let d = (n % 10) as u8;
        digits.push((b'0' + d) as char);
        n /= 10;
        count += 1;
    }
    digits.into_iter().rev().collect()
}

/// `ScanTargetUtil.getValidationError`.
fn validate_scan_target(raw: Option<&Value>) -> Result<(), DbError> {
    let Some(target) = raw.and_then(Value::as_str) else {
        return Err(DbError::BadData(
            scan_targets::parse("").err().unwrap_or_else(|| {
                "A scan target is required. Use CIDR notation (e.g. 192.168.1.0/24) or octet-range notation, where any octet may be an inclusive low-high range (e.g. 10.16-22.0-255.51-66).".to_string()
            }),
        ));
    };
    let parsed = scan_targets::parse(target).map_err(DbError::BadData)?;
    let host_count = parsed.host_count();
    if host_count > MAX_SCAN_HOSTS {
        return Err(DbError::BadData(format!(
            "\"{}\" expands to {} addresses, exceeding the {}-address scan limit. Narrow the target (a smaller subnet, or tighter octet ranges) or split it into several scans.",
            target.trim(),
            format_us_integer(host_count),
            format_us_integer(MAX_SCAN_HOSTS),
        )));
    }
    Ok(())
}

/// `ScanNameUtil.normalize`.
fn normalize_scan_name(raw: &Value) -> Option<String> {
    let text = raw.as_str()?;
    let cleaned: String = text
        .chars()
        .map(|ch| {
            let code = ch as u32;
            if code <= 0x1F || code == 0x7F {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        None
    } else {
        Some(collapsed)
    }
}

/// `ScanNameUtil.getValidationError`.
fn validate_scan_name(raw: Option<&Value>) -> Result<(), DbError> {
    let Some(val) = raw else {
        return Ok(());
    };
    if val.is_null() {
        return Ok(());
    }
    if !val.is_string() {
        return Err(DbError::BadData("A scan name must be text.".to_string()));
    }
    if let Some(normalized) = normalize_scan_name(val) {
        let len = normalized.chars().count();
        if len > MAX_SCAN_NAME_LENGTH {
            return Err(DbError::BadData(format!(
                "A scan name cannot be longer than {MAX_SCAN_NAME_LENGTH} characters. This one is {len}."
            )));
        }
    }
    Ok(())
}

fn null_empty_numbers(data: &mut PgRow) {
    for col in NULLABLE_NUMBER_COLUMNS {
        if let Some(val) = data.get(*col) {
            if val.as_str().is_some_and(|s| s.trim().is_empty()) {
                data.insert((*col).to_string(), Value::Null);
            }
        }
    }
}

fn is_icmp_only(data: &PgRow) -> bool {
    match data.get("isSnmpEnabled") {
        Some(Value::Bool(false)) => true,
        Some(Value::String(s)) => s.trim().eq_ignore_ascii_case("false"),
        _ => false,
    }
}

fn clear_snmp_config(data: &mut PgRow) {
    for col in SNMP_CONFIG_COLUMNS {
        data.insert((*col).to_string(), Value::Null);
    }
}

fn read_non_empty_str(val: Option<&Value>) -> Option<String> {
    let s = val?.as_str()?.trim();
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

fn is_snmp_v3(version: Option<&str>) -> bool {
    matches!(
        version
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "3" | "v3"
    )
}

fn to_stored_snmp_version(version: Option<&str>) -> &'static str {
    match version
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "3" | "v3" => "V3",
        "1" | "v1" => "V1",
        _ => "V2c",
    }
}

/// A security level under the name every probe reads (`SnmpSecurityLevelUtil.parse`), or none
/// when nothing reads it.
pub fn parse_snmp_security_level(raw: Option<&str>) -> Option<&'static str> {
    match raw.unwrap_or_default().trim().to_ascii_lowercase().as_str() {
        "noauthnopriv" => Some("noAuthNoPriv"),
        "authnopriv" => Some("authNoPriv"),
        "authpriv" => Some("authPriv"),
        _ => None,
    }
}

/// An authentication protocol under the name every probe reads (`SnmpAuthProtocolUtil.parse`),
/// or none when nothing reads it.
pub fn parse_snmp_auth_protocol(raw: Option<&str>) -> Option<&'static str> {
    match raw.unwrap_or_default().trim().to_ascii_lowercase().as_str() {
        "md5" => Some("MD5"),
        "sha" | "sha1" | "sha-1" => Some("SHA"),
        "sha256" | "sha-256" => Some("SHA256"),
        "sha512" | "sha-512" => Some("SHA512"),
        _ => None,
    }
}

/// A privacy protocol under the name every probe reads (`SnmpPrivProtocolUtil.parse`), or none
/// when nothing reads it.
pub fn parse_snmp_priv_protocol(raw: Option<&str>) -> Option<&'static str> {
    match raw.unwrap_or_default().trim().to_ascii_lowercase().as_str() {
        "des" => Some("DES"),
        "aes" | "aes128" | "aes-128" => Some("AES"),
        "aes256" | "aes-256" => Some("AES256"),
        _ => None,
    }
}

fn validate_snmp_port(raw: Option<&Value>, position: &str) -> Result<(), DbError> {
    let Some(val) = raw else {
        return Ok(());
    };
    if val.is_null() {
        return Ok(());
    }
    let text = match val {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    };
    if text.is_empty() {
        return Ok(());
    }
    let Ok(parsed) = text.parse::<f64>() else {
        return Err(DbError::BadData(format!(
            "{position}: the SNMP port must be a whole number."
        )));
    };
    if !parsed.is_finite() || parsed.fract() != 0.0 {
        return Err(DbError::BadData(format!(
            "{position}: the SNMP port must be a whole number."
        )));
    }
    let port = parsed as i64;
    if !(MINIMUM_SNMP_PORT..=MAXIMUM_SNMP_PORT).contains(&port) {
        return Err(DbError::BadData(format!(
            "{position}: the SNMP port must be between {MINIMUM_SNMP_PORT} and {MAXIMUM_SNMP_PORT}."
        )));
    }
    Ok(())
}

fn read_snmp_port(raw: Option<&Value>) -> Option<i64> {
    let val = raw?;
    if val.is_null() {
        return None;
    }
    let text = match val {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    };
    if text.is_empty() {
        return None;
    }
    let parsed = text.parse::<f64>().ok()?;
    if !parsed.is_finite() || parsed.fract() != 0.0 {
        return None;
    }
    let port = parsed as i64;
    if (MINIMUM_SNMP_PORT..=MAXIMUM_SNMP_PORT).contains(&port) {
        Some(port)
    } else {
        None
    }
}

fn validate_snmp_configs_list(raw: &Value) -> Result<(), DbError> {
    if raw.is_null() {
        return Ok(());
    }
    let Some(arr) = raw.as_array() else {
        return Err(DbError::BadData("SNMP configs must be a list.".to_string()));
    };
    if arr.is_empty() {
        return Err(DbError::BadData(
            "Add at least one SNMP config, or the scan has no credentials to try.".to_string(),
        ));
    }
    if arr.len() > MAX_SNMP_CONFIGS_PER_SCAN {
        return Err(DbError::BadData(format!(
            "A scan can try at most {MAX_SNMP_CONFIGS_PER_SCAN} SNMP configs. This one has {}. Every extra config costs another SNMP timeout on each address that answers nothing, so a long list can push a large sweep past the probe's time limit. Split the range into more scans instead.",
            arr.len()
        )));
    }

    let mut seen_ids = HashSet::new();
    for (idx, item) in arr.iter().enumerate() {
        let position = format!("SNMP config {}", idx + 1);
        let Some(obj) = item.as_object() else {
            return Err(DbError::BadData(format!("{position} is not valid.")));
        };
        for (key, label) in [
            ("id", "id"),
            ("name", "name"),
            ("snmpVersion", "version"),
            ("snmpCommunityString", "community string"),
            ("snmpV3SecurityLevel", "v3 security level"),
            ("snmpV3Username", "v3 username"),
            ("snmpV3AuthProtocol", "v3 authentication protocol"),
            ("snmpV3AuthKey", "v3 authentication key"),
            ("snmpV3PrivProtocol", "v3 privacy protocol"),
            ("snmpV3PrivKey", "v3 privacy key"),
        ] {
            if let Some(val) = obj.get(key) {
                if !val.is_null() && !val.is_string() {
                    return Err(DbError::BadData(format!(
                        "{position}: the {label} must be text."
                    )));
                }
            }
        }
        if let Some(name) = read_non_empty_str(obj.get("name")) {
            let len = name.chars().count();
            if len > MAX_SNMP_CONFIG_NAME_LENGTH {
                return Err(DbError::BadData(format!(
                    "{position}: a name cannot be longer than {MAX_SNMP_CONFIG_NAME_LENGTH} characters. This one is {len}."
                )));
            }
        }
        for (key, label, max_len) in [
            ("id", "id", MAX_SNMP_CONFIG_SHORT_TEXT_LENGTH),
            (
                "snmpCommunityString",
                "community string",
                MAX_SNMP_CONFIG_SHORT_TEXT_LENGTH,
            ),
            (
                "snmpV3Username",
                "v3 username",
                MAX_SNMP_CONFIG_SHORT_TEXT_LENGTH,
            ),
            (
                "snmpV3SecurityLevel",
                "v3 security level",
                MAX_SNMP_CONFIG_SHORT_TEXT_LENGTH,
            ),
            (
                "snmpV3AuthProtocol",
                "v3 authentication protocol",
                MAX_SNMP_CONFIG_SHORT_TEXT_LENGTH,
            ),
            (
                "snmpV3PrivProtocol",
                "v3 privacy protocol",
                MAX_SNMP_CONFIG_SHORT_TEXT_LENGTH,
            ),
            (
                "snmpV3AuthKey",
                "v3 authentication key",
                MAX_SNMP_CONFIG_KEY_LENGTH,
            ),
            (
                "snmpV3PrivKey",
                "v3 privacy key",
                MAX_SNMP_CONFIG_KEY_LENGTH,
            ),
        ] {
            if let Some(val) = read_non_empty_str(obj.get(key)) {
                let len = val.chars().count();
                if len > max_len {
                    return Err(DbError::BadData(format!(
                        "{position}: the {label} cannot be longer than {max_len} characters. This one is {len}."
                    )));
                }
            }
        }
        validate_snmp_port(obj.get("snmpPort"), &position)?;
        let version = obj.get("snmpVersion").and_then(Value::as_str);
        if is_snmp_v3(version) {
            if read_non_empty_str(obj.get("snmpV3Username")).is_none() {
                return Err(DbError::BadData(format!(
                    "{position}: SNMP v3 needs a username (the security name configured on the device)."
                )));
            }
            let sec_raw = obj.get("snmpV3SecurityLevel").and_then(Value::as_str);
            if sec_raw.is_some_and(|s| !s.trim().is_empty())
                && parse_snmp_security_level(sec_raw).is_none()
            {
                let shown = sec_raw.unwrap_or_default();
                return Err(DbError::BadData(format!(
                    "{position}: \"{shown}\" is not a recognized SNMP v3 security level. Expected one of: noAuthNoPriv, authNoPriv, authPriv."
                )));
            }
            let auth_raw = obj.get("snmpV3AuthProtocol").and_then(Value::as_str);
            if auth_raw.is_some_and(|s| !s.trim().is_empty())
                && parse_snmp_auth_protocol(auth_raw).is_none()
            {
                let shown = auth_raw.unwrap_or_default();
                return Err(DbError::BadData(format!(
                    "{position}: \"{shown}\" is not a recognized SNMP v3 authentication protocol. Expected one of: MD5, SHA, SHA256, SHA512."
                )));
            }
            let priv_raw = obj.get("snmpV3PrivProtocol").and_then(Value::as_str);
            if priv_raw.is_some_and(|s| !s.trim().is_empty())
                && parse_snmp_priv_protocol(priv_raw).is_none()
            {
                let shown = priv_raw.unwrap_or_default();
                return Err(DbError::BadData(format!(
                    "{position}: \"{shown}\" is not a recognized SNMP v3 privacy protocol. Expected one of: DES, AES, AES256."
                )));
            }
            let parsed_sec = parse_snmp_security_level(sec_raw);
            if matches!(parsed_sec, Some("authNoPriv" | "authPriv"))
                && read_non_empty_str(obj.get("snmpV3AuthKey")).is_none()
            {
                let level = parsed_sec.unwrap_or_default();
                return Err(DbError::BadData(format!(
                    "{position}: the \"{level}\" security level needs an authentication key."
                )));
            }
            if parsed_sec == Some("authPriv")
                && read_non_empty_str(obj.get("snmpV3PrivKey")).is_none()
            {
                return Err(DbError::BadData(format!(
                    "{position}: the \"authPriv\" security level needs a privacy key."
                )));
            }
        }
        if let Some(id) = read_non_empty_str(obj.get("id")) {
            if !seen_ids.insert(id.clone()) {
                return Err(DbError::BadData(format!(
                    "Two SNMP configs share the id \"{id}\". Each config needs its own."
                )));
            }
        }
    }
    Ok(())
}

fn normalize_single_snmp_config(
    obj: &Map<String, Value>,
    fallback_id: &str,
    mint_missing_id: bool,
) -> Map<String, Value> {
    let mut out = Map::new();
    let id = read_non_empty_str(obj.get("id")).unwrap_or_else(|| {
        if mint_missing_id {
            Uuid::new_v4().to_string()
        } else {
            fallback_id.to_string()
        }
    });
    out.insert("id".to_string(), Value::String(id));
    if let Some(name) = read_non_empty_str(obj.get("name")) {
        out.insert("name".to_string(), Value::String(name));
    }
    let version = to_stored_snmp_version(obj.get("snmpVersion").and_then(Value::as_str));
    out.insert(
        "snmpVersion".to_string(),
        Value::String(version.to_string()),
    );
    if let Some(community) = read_non_empty_str(obj.get("snmpCommunityString")) {
        out.insert("snmpCommunityString".to_string(), Value::String(community));
    }
    if let Some(port) = read_snmp_port(obj.get("snmpPort")) {
        out.insert("snmpPort".to_string(), json!(port));
    }
    for key in [
        "snmpV3SecurityLevel",
        "snmpV3Username",
        "snmpV3AuthProtocol",
        "snmpV3AuthKey",
        "snmpV3PrivProtocol",
        "snmpV3PrivKey",
    ] {
        if let Some(val) = read_non_empty_str(obj.get(key)) {
            out.insert(key.to_string(), Value::String(val));
        }
    }
    out
}

fn read_stored_snmp_list(val: Option<&Value>) -> Option<Vec<&Map<String, Value>>> {
    let arr = val?.as_array()?;
    let objs: Vec<&Map<String, Value>> = arr.iter().filter_map(Value::as_object).collect();
    if objs.is_empty() {
        None
    } else {
        Some(objs)
    }
}

fn resolve_snmp_configs_for_row(row: &PgRow, mint_missing_id: bool) -> Vec<Map<String, Value>> {
    if let Some(stored) = read_stored_snmp_list(row.get("snmpConfigs")) {
        return stored
            .into_iter()
            .enumerate()
            .map(|(i, obj)| {
                let fallback = format!("config-{}", i + 1);
                normalize_single_snmp_config(obj, &fallback, mint_missing_id)
            })
            .collect();
    }
    let mut legacy = Map::new();
    legacy.insert("id".to_string(), json!(LEGACY_SNMP_CONFIG_ID));
    for col in LEGACY_SNMP_COLUMNS {
        if let Some(val) = row.get(*col) {
            if !val.is_null() {
                legacy.insert((*col).to_string(), val.clone());
            }
        }
    }
    vec![normalize_single_snmp_config(
        &legacy,
        LEGACY_SNMP_CONFIG_ID,
        false,
    )]
}

fn apply_snmp_configs(data: &mut PgRow) -> Result<(), DbError> {
    if !data.contains_key("snmpConfigs") {
        return Ok(());
    }
    let raw = data.get("snmpConfigs").cloned().unwrap_or(Value::Null);
    if raw.is_null() || raw.as_str().is_some_and(str::is_empty) {
        data.insert("snmpConfigs".to_string(), Value::Null);
        return Ok(());
    }
    validate_snmp_configs_list(&raw)?;
    let Some(arr) = raw.as_array() else {
        return Ok(());
    };
    let normalized: Vec<Map<String, Value>> = arr
        .iter()
        .enumerate()
        .filter_map(|(i, item)| {
            let obj = item.as_object()?;
            let fallback = format!("config-{}", i + 1);
            Some(normalize_single_snmp_config(obj, &fallback, true))
        })
        .collect();
    let mirrored_first = normalized.first().cloned();
    data.insert(
        "snmpConfigs".to_string(),
        Value::Array(normalized.into_iter().map(Value::Object).collect()),
    );
    if let Some(first) = mirrored_first {
        let supplied_keys: HashSet<String> = data.keys().cloned().collect();
        let mirror_pairs: [(&str, Value); 9] = [
            (
                "snmpVersion",
                Value::String(
                    to_stored_snmp_version(first.get("snmpVersion").and_then(Value::as_str))
                        .to_string(),
                ),
            ),
            (
                "snmpCommunityString",
                first
                    .get("snmpCommunityString")
                    .cloned()
                    .unwrap_or(Value::Null),
            ),
            (
                "snmpPort",
                first.get("snmpPort").cloned().unwrap_or(Value::Null),
            ),
            (
                "snmpV3SecurityLevel",
                first
                    .get("snmpV3SecurityLevel")
                    .cloned()
                    .unwrap_or(Value::Null),
            ),
            (
                "snmpV3Username",
                first.get("snmpV3Username").cloned().unwrap_or(Value::Null),
            ),
            (
                "snmpV3AuthProtocol",
                first
                    .get("snmpV3AuthProtocol")
                    .cloned()
                    .unwrap_or(Value::Null),
            ),
            (
                "snmpV3AuthKey",
                first.get("snmpV3AuthKey").cloned().unwrap_or(Value::Null),
            ),
            (
                "snmpV3PrivProtocol",
                first
                    .get("snmpV3PrivProtocol")
                    .cloned()
                    .unwrap_or(Value::Null),
            ),
            (
                "snmpV3PrivKey",
                first.get("snmpV3PrivKey").cloned().unwrap_or(Value::Null),
            ),
        ];
        for (col, val) in mirror_pairs {
            if !supplied_keys.contains(col) {
                data.insert(col.to_string(), val);
            }
        }
    }
    Ok(())
}

fn normalize_sweep_value(val: Option<&Value>) -> String {
    let Some(val) = val else {
        return String::new();
    };
    match val {
        Value::Null => String::new(),
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Array(arr) => {
            if arr.is_empty() {
                return String::new();
            }
            let configs: Vec<Value> = arr
                .iter()
                .enumerate()
                .filter_map(|(i, item)| {
                    let obj = item.as_object()?;
                    let fallback = format!("config-{}", i + 1);
                    let mut norm = normalize_single_snmp_config(obj, &fallback, false);
                    norm.remove("id");
                    norm.remove("name");
                    Some(Value::Object(norm))
                })
                .collect();
            serde_json::to_string(&configs).unwrap_or_default()
        }
        other => other.to_string(),
    }
}

fn is_sweep_written(data: &PgRow) -> bool {
    PROBE_RELATION_KEYS.iter().any(|k| data.contains_key(*k))
        || SWEEP_COLUMNS.iter().any(|k| data.contains_key(*k))
}

fn has_sweep_changed(scan: &PgRow, data: &PgRow) -> bool {
    if PROBE_RELATION_KEYS.iter().any(|k| data.contains_key(*k)) {
        let next_probe = relation_id::read_consistent(data, PROBE_RELATION_KEYS, "Probe")
            .ok()
            .flatten()
            .map(|id| id.trim().to_ascii_lowercase());
        let cur_probe = scan
            .get("probeId")
            .and_then(relation_id::read)
            .map(|id| id.trim().to_ascii_lowercase());
        if next_probe != cur_probe {
            return true;
        }
    }
    for col in SWEEP_COLUMNS {
        if *col == "probeId" || !data.contains_key(*col) {
            continue;
        }
        if normalize_sweep_value(data.get(*col)) != normalize_sweep_value(scan.get(*col)) {
            return true;
        }
    }
    false
}

fn reconcile_legacy_snmp_update(data: &PgRow, scan: &PgRow) -> Result<bool, DbError> {
    if data.contains_key("snmpConfigs") {
        return Ok(false);
    }
    if !LEGACY_SNMP_COLUMNS
        .iter()
        .any(|col| data.contains_key(*col))
    {
        return Ok(false);
    }
    if let Some(stored) = read_stored_snmp_list(scan.get("snmpConfigs")) {
        if stored.len() > 1 {
            return Err(DbError::BadData(format!(
                "This scan tries {} SNMP configs, which the single snmp* fields cannot describe. Send the whole \"snmpConfigs\" list instead.",
                stored.len()
            )));
        }
    }
    Ok(true)
}

/// What a scan on a probe that OneUptime hosts is refused with, and what one that is on such a
/// probe already says: those probes sweep no range for any project. The Dashboard has the sentence in
/// every language (`DiscoveryScanRun.ts`).
pub(crate) const HOSTED_PROBE_RUNS_NO_SCAN: &str = "OneUptime's probes on the internet do not run discovery scans. Pick one of your own probes, on the network you want to scan.";

async fn validate_probe_is_usable(
    ctx: &HookContext<'_>,
    data: &PgRow,
    project_id: Option<&str>,
) -> Result<(), DbError> {
    if !PROBE_RELATION_KEYS.iter().any(|k| data.contains_key(*k)) {
        return Ok(());
    }
    let probe_id = relation_id::read_consistent(data, PROBE_RELATION_KEYS, "Probe")?;
    let Some(probe_id) = probe_id else {
        return Err(DbError::BadData(
            "A discovery scan needs a probe to run it. Pick the probe that can reach this address range."
                .to_string(),
        ));
    };
    let Some(project_id) = project_id else {
        return Ok(());
    };
    let Some(probe_table) = find_table("Probe") else {
        return Ok(());
    };
    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(probe_id));
    let select = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("projectId".to_string(), Value::Bool(true)),
        ("isGlobalProbe".to_string(), Value::Bool(true)),
    ]);
    let found = ctx
        .service
        .find_by(
            probe_table,
            query,
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?
        .rows;
    let Some(probe) = found.first() else {
        return Err(DbError::BadData(
            "That probe could not be found. Pick a probe that can reach this address range."
                .to_string(),
        ));
    };
    let is_billing_enabled = ctx.service.rbac().is_billing_enabled;
    let is_global = probe.get("isGlobalProbe").and_then(Value::as_bool);
    if is_hosted_probe(
        is_global,
        json_uuid_field(probe, "projectId"),
        is_billing_enabled,
    ) {
        return Err(DbError::BadData(HOSTED_PROBE_RUNS_NO_SCAN.to_string()));
    }
    if let Some(probe_project_id) = probe.get("projectId").and_then(relation_id::read) {
        if !probe_project_id
            .trim()
            .eq_ignore_ascii_case(project_id.trim())
        {
            let or_global = if is_billing_enabled {
                ""
            } else {
                ", or a global probe"
            };
            return Err(DbError::BadData(format!(
                "That probe belongs to another project. Pick one of this project's probes{or_global}."
            )));
        }
    }
    Ok(())
}

fn clamp_rescan_interval(interval: Option<&Value>) -> Option<i64> {
    let val = interval?;
    let n = match val {
        Value::Number(num) => num.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    if !n.is_finite() || n <= 0.0 {
        return None;
    }
    Some((n as i64).max(MINIMUM_RESCAN_INTERVAL_IN_MINUTES))
}

fn parse_timestamp(val: Option<&Value>) -> Option<DateTime<Utc>> {
    let s = val?.as_str()?.trim();
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn get_next_scan_at(
    is_recurring: bool,
    interval: Option<&Value>,
    status: Option<&str>,
    completed_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    if !is_recurring {
        return None;
    }
    let minutes = clamp_rescan_interval(interval)?;
    if !matches!(status, Some("Completed" | "Failed")) {
        return None;
    }
    let base = completed_at.unwrap_or(now);
    Some(base + Duration::minutes(minutes))
}

fn retire_run_payload() -> PgRow {
    Map::from_iter([
        ("status".to_string(), json!("Pending")),
        (
            "statusMessage".to_string(),
            json!(RETIRE_RUN_STATUS_MESSAGE),
        ),
        ("startedAt".to_string(), Value::Null),
        ("completedAt".to_string(), Value::Null),
        ("nextScanAt".to_string(), Value::Null),
        ("discoveredDevices".to_string(), Value::Null),
        ("scannedHostCount".to_string(), Value::Null),
        ("respondedHostCount".to_string(), Value::Null),
        ("autoImportProcessedAt".to_string(), Value::Null),
        ("runRequestedAt".to_string(), Value::Null),
        ("runRequestedByUserId".to_string(), Value::Null),
    ])
}

#[derive(Debug, Clone)]
struct DeviceCandidate {
    id: Uuid,
    site_id: Option<Uuid>,
    probe_id: Option<Uuid>,
}

#[derive(Debug, Clone)]
enum SeenOutcome {
    Device {
        id: Uuid,
        reason: &'static str,
    },
    Ambiguous {
        ids: Vec<Uuid>,
        reason: &'static str,
    },
    None,
}

#[derive(Debug, Default)]
struct ProbeReach {
    sites: HashSet<Option<Uuid>>,
    is_known: bool,
}

fn pick_device_seen_from(
    candidates: &[DeviceCandidate],
    probe: Option<Uuid>,
    reach: &ProbeReach,
) -> SeenOutcome {
    let mut seen_ids = HashSet::new();
    let unique: Vec<&DeviceCandidate> = candidates
        .iter()
        .filter(|d| seen_ids.insert(d.id))
        .collect();
    if unique.is_empty() {
        return SeenOutcome::None;
    }

    let polled: Vec<&DeviceCandidate> = unique
        .iter()
        .copied()
        .filter(|d| probe.is_some() && d.probe_id == probe)
        .collect();
    if polled.len() == 1 {
        return SeenOutcome::Device {
            id: polled[0].id,
            reason: "PolledByTheProbes",
        };
    }
    if polled.len() > 1 {
        return SeenOutcome::Ambiguous {
            ids: polled.iter().map(|d| d.id).collect(),
            reason: "PollSeveral",
        };
    }

    if reach.is_known {
        let in_reach: Vec<&DeviceCandidate> = unique
            .iter()
            .copied()
            .filter(|d| reach.sites.contains(&d.site_id))
            .collect();
        return match in_reach.as_slice() {
            [only] => SeenOutcome::Device {
                id: only.id,
                reason: "OnlyOneInTheirSites",
            },
            [] => SeenOutcome::None,
            many => SeenOutcome::Ambiguous {
                ids: many.iter().map(|d| d.id).collect(),
                reason: "SeveralInTheirSites",
            },
        };
    }

    match unique.as_slice() {
        [only] => SeenOutcome::Device {
            id: only.id,
            reason: "OnlyOneAtTheAddress",
        },
        [] => SeenOutcome::None,
        many => SeenOutcome::Ambiguous {
            ids: many.iter().map(|d| d.id).collect(),
            reason: "ReachUnknown",
        },
    }
}

async fn read_probe_reach(
    pool: &PgPool,
    project_id: Uuid,
    probe: Option<Uuid>,
    sites: &[Uuid],
) -> Result<ProbeReach, DbError> {
    let Some(probe) = probe else {
        return Ok(ProbeReach::default());
    };
    let facts = sqlx::query(
        r#"SELECT
             EXISTS (SELECT 1 FROM "NetworkDevice" WHERE "projectId" = $1 AND "probeId" = $2
                       AND "siteId" IS NOT NULL AND "deletedAt" IS NULL) AS "inSites",
             EXISTS (SELECT 1 FROM "NetworkDevice" WHERE "projectId" = $1 AND "probeId" = $2
                       AND "siteId" IS NULL AND "deletedAt" IS NULL) AS "inNoSite",
             EXISTS (SELECT 1 FROM "NetworkSite" WHERE "projectId" = $1 AND "probeId" = $2
                       AND "deletedAt" IS NULL) AS "isDefault""#,
    )
    .bind(project_id)
    .bind(probe)
    .fetch_one(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let reached: Vec<Uuid> = sqlx::query_scalar(
        r#"WITH RECURSIVE up AS (
             SELECT s."_id" AS "site", s."probeId", s."parentSiteId", 0 AS "depth"
             FROM "NetworkSite" s
             WHERE s."_id" = ANY($3) AND s."projectId" = $1 AND s."deletedAt" IS NULL
             UNION ALL
             SELECT up."site", p."probeId", p."parentSiteId", up."depth" + 1
             FROM up JOIN "NetworkSite" p ON p."_id" = up."parentSiteId" AND p."deletedAt" IS NULL
             WHERE up."probeId" IS NULL AND up."depth" < 64
           )
           SELECT "site" FROM up WHERE "probeId" = $2
           UNION
           SELECT "siteId" FROM "NetworkDevice"
           WHERE "projectId" = $1 AND "probeId" = $2 AND "siteId" = ANY($3)
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(probe)
    .bind(sites)
    .fetch_all(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let in_no_site: bool = facts
        .try_get("inNoSite")
        .map_err(|e| DbError::Database(e.to_string()))?;
    let in_sites: bool = facts
        .try_get("inSites")
        .map_err(|e| DbError::Database(e.to_string()))?;
    let is_default: bool = facts
        .try_get("isDefault")
        .map_err(|e| DbError::Database(e.to_string()))?;
    let in_a_site = in_sites || is_default || !reached.is_empty();
    let mut site_set: HashSet<Option<Uuid>> = reached.into_iter().map(Some).collect();
    if in_no_site && !in_a_site {
        site_set.insert(None);
    }
    Ok(ProbeReach {
        sites: site_set,
        is_known: in_a_site || in_no_site,
    })
}

async fn lookup_viewpoint_registrations(
    pool: &PgPool,
    project_id: Uuid,
    probe: Option<Uuid>,
    hostnames: &[String],
) -> Result<HashMap<String, (SeenOutcome, Vec<Uuid>)>, DbError> {
    let mut wanted: Vec<&str> = hostnames
        .iter()
        .map(String::as_str)
        .filter(|h| !h.is_empty())
        .collect();
    wanted.sort_unstable();
    wanted.dedup();
    let mut at_address: HashMap<String, Vec<DeviceCandidate>> = HashMap::new();
    for chunk in wanted.chunks(LOOKUP_CHUNK_SIZE) {
        let rows = sqlx::query(
            r#"SELECT "_id", "hostname", "siteId", "probeId"
               FROM "NetworkDevice"
               WHERE "projectId" = $1 AND "hostname" = ANY($2) AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(project_id)
        .bind(chunk)
        .fetch_all(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        for row in rows {
            let id: Uuid = row
                .try_get("_id")
                .map_err(|e| DbError::Database(e.to_string()))?;
            let hostname: Option<String> = row.try_get("hostname").ok().flatten();
            let site_id: Option<Uuid> = row.try_get("siteId").ok().flatten();
            let probe_id: Option<Uuid> = row.try_get("probeId").ok().flatten();
            if let Some(addr) = hostname {
                at_address.entry(addr).or_default().push(DeviceCandidate {
                    id,
                    site_id,
                    probe_id,
                });
            }
        }
    }

    let mut sites = HashSet::new();
    let mut asks_reach = false;
    for devices in at_address.values() {
        if probe.is_some() && devices.iter().any(|d| d.probe_id == probe) {
            continue;
        }
        asks_reach = true;
        sites.extend(devices.iter().filter_map(|d| d.site_id));
    }
    let reach = if asks_reach {
        let site_list: Vec<Uuid> = sites.into_iter().collect();
        read_probe_reach(pool, project_id, probe, &site_list).await?
    } else {
        ProbeReach::default()
    };

    let mut out = HashMap::new();
    for (addr, candidates) in at_address {
        let all_ids: Vec<Uuid> = candidates.iter().map(|d| d.id).collect();
        let outcome = pick_device_seen_from(&candidates, probe, &reach);
        out.insert(addr, (outcome, all_ids));
    }
    Ok(out)
}

fn apply_registration_to_host(host: &mut Value, found: Option<&(SeenOutcome, Vec<Uuid>)>) {
    let Some(obj) = host.as_object_mut() else {
        return;
    };
    let has_ip = obj
        .get("ipAddress")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    if !has_ip {
        return;
    }
    for field in DISCOVERED_HOST_REGISTRATION_FIELDS {
        obj.remove(*field);
    }
    match found {
        Some((SeenOutcome::Device { id, reason }, all_ids)) => {
            obj.insert("isAlreadyRegistered".to_string(), Value::Bool(true));
            obj.insert(
                "registeredDeviceId".to_string(),
                Value::String(id.to_string()),
            );
            let unique_count: HashSet<Uuid> = all_ids.iter().copied().collect();
            if unique_count.len() >= 2 {
                obj.insert(
                    "sharedAddress".to_string(),
                    json!({
                        "deviceCount": unique_count.len(),
                        "seenReason": reason,
                    }),
                );
            }
        }
        Some((SeenOutcome::Ambiguous { ids, reason }, all_ids)) => {
            obj.insert("isAlreadyRegistered".to_string(), Value::Bool(true));
            let mut all_set: HashSet<Uuid> = all_ids.iter().copied().collect();
            let mut amb_ids = Vec::new();
            for id in ids {
                all_set.insert(*id);
                let s = id.to_string();
                if !amb_ids.contains(&s) {
                    amb_ids.push(s);
                }
            }
            obj.insert(
                "sharedAddress".to_string(),
                json!({
                    "deviceCount": all_set.len().max(2),
                    "ambiguousReason": reason,
                    "ambiguousDeviceIds": amb_ids,
                }),
            );
        }
        Some((SeenOutcome::None, _)) | None => {
            obj.insert("isAlreadyRegistered".to_string(), Value::Bool(false));
        }
    }
}

#[async_trait]
impl ModelHooks for NetworkDiscoveryScanHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        validate_scan_target(create_by.data.get("cidr"))?;
        validate_scan_name(create_by.data.get("name"))?;
        if let Some(raw_name) = create_by.data.get("name") {
            match normalize_scan_name(raw_name) {
                Some(norm) => {
                    create_by
                        .data
                        .insert("name".to_string(), Value::String(norm));
                }
                None => {
                    create_by.data.remove("name");
                }
            }
        }

        null_empty_numbers(&mut create_by.data);

        let is_snmp_enabled = !is_icmp_only(&create_by.data);
        if is_snmp_enabled {
            apply_snmp_configs(&mut create_by.data)?;
            if read_stored_snmp_list(create_by.data.get("snmpConfigs")).is_none() {
                let synthesized = resolve_snmp_configs_for_row(&create_by.data, true);
                create_by.data.insert(
                    "snmpConfigs".to_string(),
                    Value::Array(synthesized.into_iter().map(Value::Object).collect()),
                );
            }
        }

        let project_id = create_by
            .data
            .get("projectId")
            .and_then(relation_id::read)
            .or_else(|| create_by.props.normalized_tenant_id());
        validate_probe_is_usable(&ctx, &create_by.data, project_id.as_deref()).await?;

        if !is_snmp_enabled {
            clear_snmp_config(&mut create_by.data);
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created_row: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(cache), Some(probe_id)) = (
            self.cache.as_ref(),
            created_row.get("probeId").and_then(relation_id::read),
        ) {
            probe_pending_work::mark_pending(cache.as_ref(), &probe_id, feature::DISCOVERY_SCANS)
                .await;
        }
        Ok(created_row)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.contains_key("cidr") {
            validate_scan_target(update_by.data.get("cidr"))?;
        }
        if update_by.data.contains_key("name") {
            validate_scan_name(update_by.data.get("name"))?;
            let normalized = update_by
                .data
                .get("name")
                .and_then(normalize_scan_name)
                .map(Value::String)
                .unwrap_or(Value::Null);
            update_by.data.insert("name".to_string(), normalized);
        }

        null_empty_numbers(&mut update_by.data);

        let is_turning_snmp_off =
            update_by.data.contains_key("isSnmpEnabled") && is_icmp_only(&update_by.data);
        if is_turning_snmp_off {
            clear_snmp_config(&mut update_by.data);
        } else {
            apply_snmp_configs(&mut update_by.data)?;
        }

        let sweep_written = is_sweep_written(&update_by.data);
        let schedule_written = SCHEDULE_COLUMNS
            .iter()
            .any(|col| update_by.data.contains_key(*col));
        if !sweep_written && !schedule_written {
            return Ok(OnUpdate::new(update_by));
        }

        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
            ("cidr".to_string(), Value::Bool(true)),
            ("probeId".to_string(), Value::Bool(true)),
            ("isSnmpEnabled".to_string(), Value::Bool(true)),
            ("snmpConfigs".to_string(), Value::Bool(true)),
            ("snmpVersion".to_string(), Value::Bool(true)),
            ("snmpCommunityString".to_string(), Value::Bool(true)),
            ("snmpPort".to_string(), Value::Bool(true)),
            ("snmpV3SecurityLevel".to_string(), Value::Bool(true)),
            ("snmpV3Username".to_string(), Value::Bool(true)),
            ("snmpV3AuthProtocol".to_string(), Value::Bool(true)),
            ("snmpV3AuthKey".to_string(), Value::Bool(true)),
            ("snmpV3PrivProtocol".to_string(), Value::Bool(true)),
            ("snmpV3PrivKey".to_string(), Value::Bool(true)),
        ]);
        let scans = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        let mut plans = HashMap::new();
        for scan in &scans {
            let Some(scan_id) = scan.get("_id").and_then(relation_id::read) else {
                continue;
            };
            let project_id = scan.get("projectId").and_then(relation_id::read);
            validate_probe_is_usable(&ctx, &update_by.data, project_id.as_deref()).await?;
            let is_legacy_snmp_written = reconcile_legacy_snmp_update(&update_by.data, scan)?;
            let is_sweep_changed = sweep_written && has_sweep_changed(scan, &update_by.data);
            plans.insert(
                scan_id.to_ascii_lowercase(),
                ScanUpdatePlan {
                    is_sweep_changed,
                    is_legacy_snmp_written,
                    is_schedule_written: schedule_written,
                },
            );
        }

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(ScanUpdatePlansCarry(plans)),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(ScanUpdatePlansCarry(plans)) =
            on_update.carry_forward.take::<ScanUpdatePlansCarry>()
        else {
            return Ok(());
        };
        if updated_ids.is_empty() {
            return Ok(());
        }

        let now = Utc::now();
        let select = Map::from_iter([
            ("status".to_string(), Value::Bool(true)),
            ("isRecurring".to_string(), Value::Bool(true)),
            ("rescanIntervalInMinutes".to_string(), Value::Bool(true)),
            ("completedAt".to_string(), Value::Bool(true)),
            ("nextScanAt".to_string(), Value::Bool(true)),
            ("probeId".to_string(), Value::Bool(true)),
            ("isSnmpEnabled".to_string(), Value::Bool(true)),
            ("snmpVersion".to_string(), Value::Bool(true)),
            ("snmpCommunityString".to_string(), Value::Bool(true)),
            ("snmpPort".to_string(), Value::Bool(true)),
            ("snmpV3SecurityLevel".to_string(), Value::Bool(true)),
            ("snmpV3Username".to_string(), Value::Bool(true)),
            ("snmpV3AuthProtocol".to_string(), Value::Bool(true)),
            ("snmpV3AuthKey".to_string(), Value::Bool(true)),
            ("snmpV3PrivProtocol".to_string(), Value::Bool(true)),
            ("snmpV3PrivKey".to_string(), Value::Bool(true)),
        ]);
        let root = InteractionProps::root_no_hooks();

        for &item_id in updated_ids {
            let Some(plan) = plans.get(&item_id.to_string().to_ascii_lowercase()) else {
                continue;
            };
            if !plan.is_sweep_changed && !plan.is_schedule_written && !plan.is_legacy_snmp_written {
                continue;
            }
            let mut query = Map::new();
            query.insert("_id".to_string(), Value::String(item_id.to_string()));
            let Some(scan) = ctx
                .service
                .find_by(ctx.table, query, Some(&select), None, 0, 1, &root, false)
                .await?
                .rows
                .into_iter()
                .next()
            else {
                continue;
            };

            let mut reconcile = if plan.is_sweep_changed {
                retire_run_payload()
            } else {
                PgRow::new()
            };

            if plan.is_legacy_snmp_written && !is_icmp_only(&scan) {
                let rebuilt = resolve_snmp_configs_for_row(&scan, true);
                reconcile.insert(
                    "snmpConfigs".to_string(),
                    Value::Array(rebuilt.into_iter().map(Value::Object).collect()),
                );
            }

            if plan.is_sweep_changed || plan.is_schedule_written {
                let is_recurring = scan
                    .get("isRecurring")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let effective_status = if plan.is_sweep_changed {
                    Some("Pending")
                } else {
                    scan.get("status").and_then(Value::as_str)
                };
                let effective_completed = if plan.is_sweep_changed {
                    None
                } else {
                    parse_timestamp(scan.get("completedAt"))
                };
                let next_scan = get_next_scan_at(
                    is_recurring,
                    scan.get("rescanIntervalInMinutes"),
                    effective_status,
                    effective_completed,
                    now,
                );
                let cur_next_scan = parse_timestamp(scan.get("nextScanAt"));
                if next_scan.map(|t| t.timestamp_millis())
                    != cur_next_scan.map(|t| t.timestamp_millis())
                {
                    reconcile.insert(
                        "nextScanAt".to_string(),
                        next_scan
                            .map(|t| Value::String(t.to_rfc3339_opts(SecondsFormat::Millis, true)))
                            .unwrap_or(Value::Null),
                    );
                }
            }

            if !reconcile.is_empty() {
                ctx.service
                    .update_by(ctx.table, UpdateBy::by_id(item_id, reconcile, root.clone()))
                    .await?;
            }

            if plan.is_sweep_changed {
                if let (Some(cache), Some(probe_id)) = (
                    self.cache.as_ref(),
                    scan.get("probeId").and_then(relation_id::read),
                ) {
                    probe_pending_work::mark_pending(
                        cache.as_ref(),
                        &probe_id,
                        feature::DISCOVERY_SCANS,
                    )
                    .await;
                }
            }
        }
        Ok(())
    }

    async fn on_find_success(
        &self,
        ctx: HookContext<'_>,
        on_find: &mut OnFind,
        mut rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(rows);
        };
        let fallback_tenant = on_find
            .find_by
            .props
            .normalized_tenant_id()
            .and_then(|s| Uuid::parse_str(&s).ok());

        let mut scans_needing_probe: Vec<Uuid> = Vec::new();
        let mut scan_meta: Vec<Option<(Uuid, Option<Uuid>)>> = Vec::with_capacity(rows.len());
        let mut any_hosts = false;

        for row in &rows {
            let project_id = json_uuid_field(row, "projectId").or(fallback_tenant);
            let has_hosts = row
                .get("discoveredDevices")
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.iter().any(|h| {
                        h.get("ipAddress")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.trim().is_empty())
                    })
                });
            if let (Some(pid), true) = (project_id, has_hosts) {
                any_hosts = true;
                let probe_id = if row.contains_key("probeId") {
                    json_uuid_field(row, "probeId")
                } else {
                    if let Some(scan_id) = json_uuid_field(row, "_id") {
                        scans_needing_probe.push(scan_id);
                    }
                    None
                };
                scan_meta.push(Some((pid, probe_id)));
            } else {
                scan_meta.push(None);
            }
        }
        if !any_hosts {
            return Ok(rows);
        }

        let mut fetched_probes: HashMap<Uuid, Option<Uuid>> = HashMap::new();
        if !scans_needing_probe.is_empty() {
            let fetched = sqlx::query(
                r#"SELECT "_id", "probeId" FROM "NetworkDeviceDiscoveryScan"
                   WHERE "_id" = ANY($1)"#,
            )
            .bind(&scans_needing_probe)
            .fetch_all(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
            for r in fetched {
                if let Ok(id) = r.try_get::<Uuid, _>("_id") {
                    let probe: Option<Uuid> = r.try_get("probeId").ok().flatten();
                    fetched_probes.insert(id, probe);
                }
            }
        }

        let mut viewpoints: HashMap<(Uuid, Option<Uuid>), HashSet<String>> = HashMap::new();
        for (idx, row) in rows.iter().enumerate() {
            let Some((pid, ref mut probe_slot)) = scan_meta[idx] else {
                continue;
            };
            if probe_slot.is_none() && !row.contains_key("probeId") {
                if let Some(scan_id) = json_uuid_field(row, "_id") {
                    if let Some(&p) = fetched_probes.get(&scan_id) {
                        *probe_slot = p;
                    }
                }
            }
            let entry = viewpoints.entry((pid, *probe_slot)).or_default();
            if let Some(arr) = row.get("discoveredDevices").and_then(Value::as_array) {
                for host in arr {
                    if let Some(ip) = host.get("ipAddress").and_then(Value::as_str) {
                        let trimmed = ip.trim();
                        if !trimmed.is_empty() {
                            entry.insert(trimmed.to_string());
                        }
                    }
                }
            }
        }

        let mut registered_by_viewpoint: HashMap<
            (Uuid, Option<Uuid>),
            HashMap<String, (SeenOutcome, Vec<Uuid>)>,
        > = HashMap::new();
        for ((pid, probe), host_set) in viewpoints {
            let host_list: Vec<String> = host_set.into_iter().collect();
            let reg = lookup_viewpoint_registrations(pool, pid, probe, &host_list).await?;
            registered_by_viewpoint.insert((pid, probe), reg);
        }

        for (idx, row) in rows.iter_mut().enumerate() {
            let Some((pid, probe)) = scan_meta[idx] else {
                continue;
            };
            let Some(reg_map) = registered_by_viewpoint.get(&(pid, probe)) else {
                continue;
            };
            if let Some(arr) = row
                .get_mut("discoveredDevices")
                .and_then(Value::as_array_mut)
            {
                for host in arr.iter_mut() {
                    let ip = host
                        .get("ipAddress")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or_default()
                        .to_string();
                    let found = reg_map.get(&ip);
                    apply_registration_to_host(host, found);
                }
            }
        }

        Ok(rows)
    }
}

#[async_trait]
impl ModelHooks for NetworkDiscoveryScanWakeProbeHooks {
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created_row: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(cache), Some(probe_id)) = (
            self.cache.as_ref(),
            created_row.get("probeId").and_then(relation_id::read),
        ) {
            probe_pending_work::mark_pending(cache.as_ref(), &probe_id, feature::DISCOVERY_SCANS)
                .await;
        }
        Ok(created_row)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if self.cache.is_none() || !is_sweep_written(&update_by.data) {
            return Ok(OnUpdate::new(update_by));
        }

        let mut normalized_data = update_by.data.clone();
        null_empty_numbers(&mut normalized_data);
        if normalized_data.contains_key("isSnmpEnabled") && is_icmp_only(&normalized_data) {
            clear_snmp_config(&mut normalized_data);
        }

        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("cidr".to_string(), Value::Bool(true)),
            ("probeId".to_string(), Value::Bool(true)),
            ("isSnmpEnabled".to_string(), Value::Bool(true)),
            ("snmpConfigs".to_string(), Value::Bool(true)),
            ("snmpVersion".to_string(), Value::Bool(true)),
            ("snmpCommunityString".to_string(), Value::Bool(true)),
            ("snmpPort".to_string(), Value::Bool(true)),
            ("snmpV3SecurityLevel".to_string(), Value::Bool(true)),
            ("snmpV3Username".to_string(), Value::Bool(true)),
            ("snmpV3AuthProtocol".to_string(), Value::Bool(true)),
            ("snmpV3AuthKey".to_string(), Value::Bool(true)),
            ("snmpV3PrivProtocol".to_string(), Value::Bool(true)),
            ("snmpV3PrivKey".to_string(), Value::Bool(true)),
        ]);
        let scans = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        let mut changed_ids = HashSet::new();
        for scan in &scans {
            if let Some(scan_id) = scan.get("_id").and_then(relation_id::read) {
                if has_sweep_changed(scan, &normalized_data) {
                    changed_ids.insert(scan_id.to_ascii_lowercase());
                }
            }
        }
        if changed_ids.is_empty() {
            Ok(OnUpdate::new(update_by))
        } else {
            Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(WakeProbeSweepCarry(changed_ids)),
            ))
        }
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(cache) = self.cache.as_ref() else {
            return Ok(());
        };
        let Some(WakeProbeSweepCarry(changed_ids)) =
            on_update.carry_forward.take::<WakeProbeSweepCarry>()
        else {
            return Ok(());
        };
        let select = Map::from_iter([("probeId".to_string(), Value::Bool(true))]);
        let root = InteractionProps::root_no_hooks();
        for &item_id in updated_ids {
            if !changed_ids.contains(&item_id.to_string().to_ascii_lowercase()) {
                continue;
            }
            let mut q = Map::new();
            q.insert("_id".to_string(), Value::String(item_id.to_string()));
            if let Some(scan) = ctx
                .service
                .find_by(ctx.table, q, Some(&select), None, 0, 1, &root, false)
                .await?
                .rows
                .into_iter()
                .next()
            {
                if let Some(probe_id) = scan.get("probeId").and_then(relation_id::read) {
                    probe_pending_work::mark_pending(
                        cache.as_ref(),
                        &probe_id,
                        feature::DISCOVERY_SCANS,
                    )
                    .await;
                }
            }
        }
        Ok(())
    }
}
