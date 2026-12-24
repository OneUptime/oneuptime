//! Exact Node parity helpers for Network Sites (`#14160`), Network Inventory derived
//! fields & ClickHouse log sessions (`#14156`), Meraki `NetworkControllerApplianceLink`
//! (`#14157`), and Network Naming preview redaction (`#13942`).

pub(super) use crate::network_alert_policy_engine::{
    MonitorPlanCheck, PolicyEngine, PolicyRunContext,
};
pub(super) use crate::network_import::names::DeviceNameSource;
pub(super) use crate::network_manufacturer::{
    refresh_manufacturer, ManufacturerInputs, MANUFACTURER_INPUTS,
};
pub(super) use crate::network_site_assignment::assign_site;
pub(super) use crate::state::NetworkDeviceRecord;
pub(super) use crate::DomainError;
pub(super) use async_trait::async_trait;
pub(super) use chrono::{DateTime, Duration, SecondsFormat, Utc};
pub(super) use ou_config::EnvSource;
pub(super) use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, ChParamType, ClickHouseClient,
    ClickHouseConfig, QuerySettings, Statement,
};
pub(super) use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, ModelHooks,
    OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, PgService, UpdateBy,
};
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::{PgPool, Row as _};
pub(super) use std::collections::{HashMap, HashSet, VecDeque};
pub(super) use std::net::IpAddr;
pub(super) use std::sync::Arc;
pub(super) use uuid::Uuid;

mod alert_policy_checks;
mod deleted_devices;
mod discovery_scan_hooks;
mod hooks;
#[cfg(test)]
mod tests;

pub use discovery_scan_hooks::{
    parse_snmp_auth_protocol, parse_snmp_priv_protocol, parse_snmp_security_level,
    NetworkDiscoveryScanHooks, NetworkDiscoveryScanWakeProbeHooks,
};
pub use hooks::*;

/// Maximum depth of a `NetworkSite` hierarchy (`1 + 13 * 37 = 482 <= 500` chars).
pub const MAX_NETWORK_SITE_DEPTH: i32 = 12;

/// Maximum custom SNMP OIDs allowed on a single `NetworkDevice`.
pub const MAX_NETWORK_DEVICE_CUSTOM_OIDS: usize = 100;

/// Maximum custom SNMP tables allowed on a single `NetworkDevice`.
pub const MAX_NETWORK_DEVICE_CUSTOM_TABLES: usize = 20;

/// Maximum sites deletable in a single `delete-empty-sites` request (`#14160`).
pub const DELETE_EMPTY_SITES_MAX: usize = 10_000;

/// Permissions allowed to delete `NetworkSite` records (`#14160`).
pub const NETWORK_SITE_DELETE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "SettingsAdmin",
    "SettingsMember",
    "DeleteNetworkSite",
    "NetworkAdmin",
    "NetworkMember",
];

/// Exact Node refusal when a caller lacks permission to delete empty sites (`#14160`).
pub const DELETE_EMPTY_SITES_REFUSED_MESSAGE: &str = "You may not delete sites in this project. Ask a Project Owner or Project Admin to delete the empty sites.";

/// Maximum characters in an appliance serial number (`MAX_SERIAL_LENGTH`).
pub const MAX_APPLIANCE_SERIAL_LENGTH: usize = 64;

/// Exact Node refusal for an invalid Meraki appliance serial (`#14157`).
pub const NOT_A_SERIAL_MESSAGE: &str = "deviceSerial is not a serial number";

/// Lookback window for Meraki appliance usage listing (`7 days`).
pub const USAGE_APPLIANCES_LOOKBACK_DAYS: i64 = 7;

/// Lookback window when refiling Meraki appliance rows in ClickHouse (`32 days`).
pub const REFILE_APPLIANCE_LOOKBACK_DAYS: i64 = 32;

/// Maximum appliances returned by `POST /network-traffic/usage-appliances`.
pub const MAX_USAGE_APPLIANCES_RETURNED: usize = 50;

/// Maximum likely appliance matches flagged `isLikely: true`.
pub const MAX_LIKELY_APPLIANCES: usize = 3;

/// Minimum likeness score to flag an appliance as `isLikely: true`.
pub const MIN_LIKELY_SCORE: i32 = 50;

/// Maximum lines returned by `GET /host-log-session/:id/lines`.
pub const MAX_HOST_LOG_SESSION_LINES: usize = 100_000;

/// Maximum bytes returned by `GET /host-log-session/:id/lines` (32 MiB).
pub const MAX_HOST_LOG_SESSION_BYTES: usize = 32 * 1024 * 1024;

/// Node's 30 generic network words excluded from appliance word-likeness scoring.
const GENERIC_APPLIANCE_WORDS: &[&str] = &[
    "router",
    "switch",
    "firewall",
    "gateway",
    "appliance",
    "meraki",
    "cisco",
    "office",
    "branch",
    "site",
    "network",
    "core",
    "edge",
    "primary",
    "secondary",
    "backup",
    "main",
    "headquarters",
    "corp",
    "corporate",
    "prod",
    "production",
    "staging",
    "test",
    "mgmt",
    "management",
    "wan",
    "lan",
    "uplink",
    "device",
];

/// Builds a `ClickHouseClient` from environment variables when ClickHouse is configured.
pub fn clickhouse_client_from_env(env: &EnvSource) -> Option<ClickHouseClient> {
    env.get_non_empty("CLICKHOUSE_HOST")?;
    let ds = ou_config::DatastoreConfig::from_env(env);
    let mut cfg = ClickHouseConfig::new(ds.clickhouse.url);
    cfg.database = ds.clickhouse.database;
    cfg.username = ds.clickhouse.username;
    cfg.password = ds.clickhouse.password;
    if let Some(tls) = ds.clickhouse.tls {
        cfg.tls_ca_pem = Some(tls.ca_pem);
        cfg.tls_client_pem = tls.client_pem;
    }
    ClickHouseClient::new(cfg).ok()
}

/// Validates `{ siteIds: UUID[] }` for `POST /network-site/delete-empty-sites` (`#14160`).
pub fn parse_delete_empty_site_ids(
    payload: &Map<String, Value>,
) -> Result<Vec<String>, DomainError> {
    let Some(arr) = payload.get("siteIds").and_then(Value::as_array) else {
        return Err(DomainError::BadData(
            "Pick the empty sites to delete.".to_string(),
        ));
    };
    if arr.is_empty() {
        return Err(DomainError::BadData(
            "Pick the empty sites to delete.".to_string(),
        ));
    }
    if arr.len() > DELETE_EMPTY_SITES_MAX {
        return Err(DomainError::BadData(format!(
            "Delete at most {DELETE_EMPTY_SITES_MAX} sites at a time."
        )));
    }
    let mut out = Vec::with_capacity(arr.len());
    let mut seen = HashSet::new();
    for item in arr {
        let Some(raw) = item.as_str() else {
            return Err(DomainError::BadData(
                "Pick the empty sites to delete.".to_string(),
            ));
        };
        let Ok(u) = Uuid::parse_str(raw.trim()) else {
            return Err(DomainError::BadData(
                "Pick the empty sites to delete.".to_string(),
            ));
        };
        let norm = u.to_string();
        if seen.insert(norm.clone()) {
            out.push(norm);
        }
    }
    Ok(out)
}

/// Validates and uppercases a Meraki appliance serial (`^[A-Za-z0-9-]{1,64}$`, `#14157`).
pub fn validate_appliance_serial(raw: &str) -> Result<String, DomainError> {
    let trimmed = raw.trim();
    let valid = !trimmed.is_empty()
        && trimmed.len() <= MAX_APPLIANCE_SERIAL_LENGTH
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if !valid {
        return Err(DomainError::BadData(NOT_A_SERIAL_MESSAGE.to_string()));
    }
    Ok(trimmed.to_ascii_uppercase())
}

/// Raw appliance usage row aggregated from ClickHouse `NetworkTrafficUsageV1`.
#[derive(Debug, Clone)]
pub struct TrafficUsageApplianceRow {
    pub serial: String,
    pub name: String,
    pub controller_network_id: String,
    pub controller_network_name: String,
    pub connection_id: Option<String>,
    pub connection_name: String,
    pub last_seen_at: String,
    pub octets: u64,
}

fn normalize_alnum(input: &str) -> String {
    input
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn extract_numbers(input: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut cur = String::new();
    for ch in input.chars() {
        if ch.is_ascii_digit() {
            cur.push(ch);
        } else {
            if cur.len() >= 3 {
                out.insert(cur.clone());
            }
            cur.clear();
        }
    }
    if cur.len() >= 3 {
        out.insert(cur);
    }
    out
}

fn extract_words(input: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut cur = String::new();
    for ch in input.chars() {
        if ch.is_ascii_alphabetic() {
            cur.push(ch.to_ascii_lowercase());
        } else {
            if cur.len() >= 4 && !GENERIC_APPLIANCE_WORDS.contains(&cur.as_str()) {
                out.insert(cur.clone());
            }
            cur.clear();
        }
    }
    if cur.len() >= 4 && !GENERIC_APPLIANCE_WORDS.contains(&cur.as_str()) {
        out.insert(cur);
    }
    out
}

/// Computes Node's likeness score `(score, reason, shared)` between `device` and `appliance`.
pub fn score_appliance_likeness(
    device: &NetworkDeviceRecord,
    appliance: &TrafficUsageApplianceRow,
) -> (i32, Option<&'static str>, Option<String>) {
    if let Some(dev_serial) = device.serial_number.as_deref() {
        if !dev_serial.trim().is_empty()
            && dev_serial.trim().eq_ignore_ascii_case(&appliance.serial)
        {
            return (100, Some("serialNumber"), Some(appliance.serial.clone()));
        }
    }

    let dev_name_norm = normalize_alnum(&device.name);
    let app_name_norm = normalize_alnum(&appliance.name);
    let net_name_norm = normalize_alnum(&appliance.controller_network_name);

    if !dev_name_norm.is_empty()
        && (dev_name_norm == app_name_norm || dev_name_norm == net_name_norm)
    {
        return (90, Some("name"), Some(device.name.clone()));
    }

    if dev_name_norm.len() >= 4 {
        if app_name_norm.len() >= 4
            && (dev_name_norm.contains(&app_name_norm) || app_name_norm.contains(&dev_name_norm))
        {
            return (70, Some("nameWithin"), Some(appliance.name.clone()));
        }
        if net_name_norm.len() >= 4
            && (dev_name_norm.contains(&net_name_norm) || net_name_norm.contains(&dev_name_norm))
        {
            return (
                70,
                Some("nameWithin"),
                Some(appliance.controller_network_name.clone()),
            );
        }
    }

    let dev_text = format!("{} {}", device.name, device.ip_address);
    let app_text = format!("{} {}", appliance.name, appliance.controller_network_name);

    let dev_nums = extract_numbers(&dev_text);
    let app_nums = extract_numbers(&app_text);
    if let Some(shared_num) = dev_nums.intersection(&app_nums).min() {
        return (50, Some("number"), Some(shared_num.clone()));
    }

    let dev_words = extract_words(&dev_text);
    let app_words = extract_words(&app_text);
    if let Some(shared_word) = dev_words.intersection(&app_words).min() {
        return (30, Some("word"), Some(shared_word.clone()));
    }

    (0, None, None)
}

/// Ranks, marks top-3 likely matches, filters by `search`, and slices to 50 (`#14157`).
pub fn rank_and_filter_usage_appliances(
    rows: Vec<TrafficUsageApplianceRow>,
    devices: &[NetworkDeviceRecord],
    target_device: Option<&NetworkDeviceRecord>,
    search: Option<&str>,
) -> Value {
    let total = rows.len();
    let mut linked_by_serial: HashMap<String, (&str, &str)> = HashMap::new();
    for d in devices {
        if let Some(s) = d.serial_number.as_deref() {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                linked_by_serial.insert(trimmed.to_ascii_uppercase(), (&d.id, &d.name));
            }
        }
    }

    struct Scored {
        row: TrafficUsageApplianceRow,
        linked_device_id: Option<String>,
        linked_device_name: Option<String>,
        score: i32,
        reason: Option<&'static str>,
        shared: Option<String>,
        is_likely: bool,
    }

    let mut scored: Vec<Scored> = rows
        .into_iter()
        .map(|row| {
            let key = row.serial.to_ascii_uppercase();
            let (linked_device_id, linked_device_name) = linked_by_serial
                .get(&key)
                .map(|(id, name)| (Some((*id).to_string()), Some((*name).to_string())))
                .unwrap_or((None, None));
            let (score, reason, shared) = target_device
                .map(|dev| score_appliance_likeness(dev, &row))
                .unwrap_or((0, None, None));
            Scored {
                row,
                linked_device_id,
                linked_device_name,
                score,
                reason,
                shared,
                is_likely: false,
            }
        })
        .collect();

    // Mark top 3 likely (score >= 50 and unlinked or linked to target device).
    let target_id = target_device.map(|d| d.id.as_str());
    let mut likely_indices: Vec<usize> = scored
        .iter()
        .enumerate()
        .filter(|(_, s)| {
            s.score >= MIN_LIKELY_SCORE
                && (s.linked_device_id.is_none()
                    || target_id.is_some_and(|tid| {
                        s.linked_device_id
                            .as_deref()
                            .is_some_and(|lid| lid.eq_ignore_ascii_case(tid))
                    }))
        })
        .map(|(idx, _)| idx)
        .collect();
    likely_indices.sort_by(|&a, &b| {
        scored[b]
            .score
            .cmp(&scored[a].score)
            .then_with(|| scored[b].row.octets.cmp(&scored[a].row.octets))
            .then_with(|| scored[a].row.serial.cmp(&scored[b].row.serial))
    });
    for idx in likely_indices.into_iter().take(MAX_LIKELY_APPLIANCES) {
        scored[idx].is_likely = true;
    }

    // Sort: likely first (by score desc), then octets desc, then serial asc.
    scored.sort_by(|a, b| {
        b.is_likely
            .cmp(&a.is_likely)
            .then_with(|| b.score.cmp(&a.score))
            .then_with(|| b.row.octets.cmp(&a.row.octets))
            .then_with(|| a.row.serial.cmp(&b.row.serial))
    });

    let q = search
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let filtered: Vec<Scored> = if let Some(ref needle) = q {
        scored
            .into_iter()
            .filter(|s| {
                s.row.serial.to_ascii_lowercase().contains(needle)
                    || s.row.name.to_ascii_lowercase().contains(needle)
                    || s.row
                        .controller_network_name
                        .to_ascii_lowercase()
                        .contains(needle)
                    || s.row.connection_name.to_ascii_lowercase().contains(needle)
                    || s.linked_device_name
                        .as_deref()
                        .is_some_and(|n| n.to_ascii_lowercase().contains(needle))
            })
            .collect()
    } else {
        scored
    };

    let matching = filtered.len();
    let appliances: Vec<Value> = filtered
        .into_iter()
        .take(MAX_USAGE_APPLIANCES_RETURNED)
        .map(|s| {
            let mut obj = Map::new();
            obj.insert("serial".to_string(), Value::String(s.row.serial));
            obj.insert("name".to_string(), Value::String(s.row.name));
            obj.insert(
                "controllerNetworkId".to_string(),
                Value::String(s.row.controller_network_id),
            );
            obj.insert(
                "controllerNetworkName".to_string(),
                Value::String(s.row.controller_network_name),
            );
            obj.insert(
                "connectionName".to_string(),
                Value::String(s.row.connection_name),
            );
            obj.insert("lastSeenAt".to_string(), Value::String(s.row.last_seen_at));
            obj.insert("octets".to_string(), json!(s.row.octets));
            if let Some(lid) = s.linked_device_id {
                obj.insert("linkedDeviceId".to_string(), Value::String(lid));
            }
            if let Some(lname) = s.linked_device_name {
                obj.insert("linkedDeviceName".to_string(), Value::String(lname));
            }
            obj.insert("isLikely".to_string(), Value::Bool(s.is_likely));
            if s.is_likely {
                if let Some(reason) = s.reason {
                    obj.insert(
                        "likenessReason".to_string(),
                        Value::String(reason.to_string()),
                    );
                }
                if let Some(shared) = s.shared {
                    obj.insert("likenessShared".to_string(), Value::String(shared));
                }
            }
            Value::Object(obj)
        })
        .collect();

    json!({
        "appliances": appliances,
        "total": total,
        "matching": matching,
    })
}

/// Queries 7-day uplink appliances from ClickHouse `NetworkTrafficUsageV1` (`#14157`).
pub async fn query_usage_appliances_from_clickhouse(
    ch: &ClickHouseClient,
    project_id: &str,
    now_ms: i64,
) -> Result<Vec<TrafficUsageApplianceRow>, DomainError> {
    let since_dt = DateTime::<Utc>::from_timestamp_millis(
        now_ms - USAGE_APPLIANCES_LOOKBACK_DAYS * 86_400_000,
    )
    .unwrap_or_else(Utc::now);
    let mut stmt = Statement::new();
    stmt.push_sql(
        "SELECT upper(trimBoth(deviceSerial)) AS serial, \
                argMax(deviceName, windowEndAt) AS deviceName, \
                argMax(controllerNetworkId, windowEndAt) AS controllerNetworkId, \
                argMax(controllerNetworkName, windowEndAt) AS controllerNetworkName, \
                argMax(connectionId, windowEndAt) AS connectionId, \
                max(windowEndAt) AS lastSeenAt, \
                toUInt64(sum(sentOctets + receivedOctets)) AS octets \
         FROM NetworkTrafficUsageV1 \
         WHERE projectId = ",
    );
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND kind = 'uplink' AND deviceSerial != '' AND windowEndAt >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(since_dt));
    stmt.push_sql(" GROUP BY serial ORDER BY octets DESC, serial ASC");

    let rows = ch
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await
        .map_err(|e| {
            DomainError::Internal(format!("ClickHouse usage-appliances query failed: {e}"))
        })?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let serial = row
            .get("serial")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_ascii_uppercase();
        if serial.is_empty() {
            continue;
        }
        let octets = row
            .get("octets")
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
            })
            .unwrap_or(0);
        let conn_id = row
            .get("connectionId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        out.push(TrafficUsageApplianceRow {
            serial,
            name: row
                .get("deviceName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            controller_network_id: row
                .get("controllerNetworkId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            controller_network_name: row
                .get("controllerNetworkName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            connection_id: conn_id,
            connection_name: String::new(),
            last_seen_at: row
                .get("lastSeenAt")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            octets,
        });
    }
    Ok(out)
}

/// Checks whether `serial` has reported uplink traffic in the last 7 days in ClickHouse (`#14157`).
pub async fn has_appliance_reported_in_7d(
    ch: &ClickHouseClient,
    project_id: &str,
    serial: &str,
    now_ms: i64,
) -> Result<bool, DomainError> {
    let since_dt = DateTime::<Utc>::from_timestamp_millis(
        now_ms - USAGE_APPLIANCES_LOOKBACK_DAYS * 86_400_000,
    )
    .unwrap_or_else(Utc::now);
    let mut stmt = Statement::new();
    stmt.push_sql("SELECT 1 AS hit FROM NetworkTrafficUsageV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND kind = 'uplink' AND upper(trimBoth(deviceSerial)) = ");
    stmt.push_param(ChParamType::String, serial);
    stmt.push_sql(" AND windowEndAt >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(since_dt));
    stmt.push_sql(" LIMIT 1");

    let rows = ch
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await
        .map_err(|e| DomainError::Internal(format!("ClickHouse appliance check failed: {e}")))?;
    Ok(!rows.is_empty())
}

/// Refiles 32 days of `NetworkTrafficUsageV1Local` rows for `serial` onto `target_device_id`
/// (or `project_id` when unlinking). Non-fatal: returns `true` on success, `false` on error (`#14157`).
pub async fn refile_appliance_traffic_in_clickhouse(
    ch: &ClickHouseClient,
    project_id: &str,
    serial: &str,
    target_device_id: &str,
    now_ms: i64,
) -> bool {
    let since_dt = DateTime::<Utc>::from_timestamp_millis(
        now_ms - REFILE_APPLIANCE_LOOKBACK_DAYS * 86_400_000,
    )
    .unwrap_or_else(Utc::now);
    let mut stmt = Statement::new();
    stmt.push_sql("ALTER TABLE NetworkTrafficUsageV1Local UPDATE networkDeviceId = ");
    stmt.push_param(ChParamType::String, target_device_id);
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND upper(trimBoth(deviceSerial)) = ");
    stmt.push_param(ChParamType::String, serial);
    stmt.push_sql(" AND windowEndAt >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(since_dt));

    match ch
        .execute_statement(&stmt, &QuerySettings::background())
        .await
    {
        Ok(_) => true,
        Err(err) => {
            tracing::warn!(error = %err, "ClickHouse appliance traffic refile failed (non-fatal)");
            false
        }
    }
}

/// Queries `HostLogSession` lines from ClickHouse `LogItemV3` formatted as `logcat -v threadtime` (`#14156`).
pub async fn query_host_log_session_lines_from_clickhouse(
    ch: &ClickHouseClient,
    project_id: &str,
    session_id: &str,
    host_identifier: &str,
    asked_at_ms: i64,
    over_at_ms: i64,
) -> Result<Value, DomainError> {
    let from_dt = DateTime::<Utc>::from_timestamp_millis(asked_at_ms).unwrap_or_else(Utc::now)
        - Duration::hours(24);
    let to_dt = DateTime::<Utc>::from_timestamp_millis(over_at_ms).unwrap_or_else(Utc::now)
        + Duration::hours(24);

    let mut stmt = Statement::new();
    stmt.push_sql(
        "SELECT time, severityText, body, attributes \
         FROM LogItemV3 \
         WHERE projectId = ",
    );
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(from_dt),
    );
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(to_dt));
    stmt.push_sql(" AND attributes['resource.host.name'] = ");
    stmt.push_param(ChParamType::String, host_identifier);
    stmt.push_sql(" AND attributes['oneuptime.agent.log_session.id'] = ");
    stmt.push_param(ChParamType::String, session_id);
    stmt.push_sql(&format!(
        " ORDER BY time ASC, timeUnixNano ASC LIMIT {}",
        MAX_HOST_LOG_SESSION_LINES + 1
    ));

    let rows = ch
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await
        .map_err(|e| {
            DomainError::Internal(format!("ClickHouse host log session query failed: {e}"))
        })?;

    let mut content = String::new();
    let mut line_count = 0usize;
    let mut is_truncated = false;

    for row in rows {
        if line_count >= MAX_HOST_LOG_SESSION_LINES {
            is_truncated = true;
            break;
        }
        let line = format_logcat_threadtime_line(&row);
        if content.len().saturating_add(line.len()).saturating_add(1) > MAX_HOST_LOG_SESSION_BYTES {
            is_truncated = true;
            break;
        }
        if !content.is_empty() {
            content.push('\n');
        }
        content.push_str(&line);
        line_count += 1;
    }

    Ok(json!({
        "fileName": host_log_file_name(host_identifier, session_id),
        "content": content,
        "lineCount": line_count,
        "isTruncated": is_truncated,
    }))
}

/// Formats a ClickHouse `LogItemV3` row as `logcat -v threadtime`.
pub fn format_logcat_threadtime_line(row: &Value) -> String {
    let time_raw = row.get("time").and_then(Value::as_str).unwrap_or("");
    let ts = DateTime::parse_from_rfc3339(time_raw)
        .map(|d| {
            d.with_timezone(&Utc)
                .format("%m-%d %H:%M:%S%.3f")
                .to_string()
        })
        .unwrap_or_else(|_| {
            // Handle ClickHouse `YYYY-MM-DD HH:MM:SS.mmm` format.
            if time_raw.len() >= 19 {
                let tail = &time_raw[5..];
                tail.chars().take(18).collect()
            } else {
                time_raw.to_string()
            }
        });
    let attrs = row.get("attributes").and_then(Value::as_object);
    let pid = attrs
        .and_then(|a| a.get("process.pid").or_else(|| a.get("log.android.pid")))
        .and_then(Value::as_str)
        .unwrap_or("0");
    let tid = attrs
        .and_then(|a| a.get("thread.id").or_else(|| a.get("log.android.tid")))
        .and_then(Value::as_str)
        .unwrap_or("0");
    let sev = row
        .get("severityText")
        .and_then(Value::as_str)
        .unwrap_or("I");
    let level = match sev.trim().to_ascii_uppercase().as_str() {
        "FATAL" | "ASSERT" | "F" => 'F',
        "ERROR" | "E" => 'E',
        "WARN" | "WARNING" | "W" => 'W',
        "DEBUG" | "D" => 'D',
        "TRACE" | "VERBOSE" | "V" => 'V',
        _ => 'I',
    };
    let tag = attrs
        .and_then(|a| {
            a.get("log.android.tag")
                .or_else(|| a.get("service.name"))
                .or_else(|| a.get("logger.name"))
        })
        .and_then(Value::as_str)
        .unwrap_or("agent");
    let body = row.get("body").and_then(Value::as_str).unwrap_or("");
    format!("{ts} {pid:>5} {tid:>5} {level} {tag}: {body}")
}

/// Generates a safe download file name for a host log session.
pub fn host_log_file_name(host_identifier: &str, session_id: &str) -> String {
    let slug: String = host_identifier
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug.trim_matches('-');
    let prefix: String = session_id.chars().take(8).collect();
    if slug.is_empty() {
        format!("host-logs-{prefix}.log")
    } else {
        format!("{slug}-logs-{prefix}.log")
    }
}

/// Formats an epoch millisecond timestamp as RFC-3339 with millisecond precision.
pub fn iso_from_ms(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_string())
}

// ============================================================================
// #14429 — Shared Network Normalization & Pattern Matching
// ============================================================================

/// Validates and normalizes a MAC address into lowercase colon-separated form
/// (`aa:bb:cc:dd:ee:ff`). Accepts colon (`aa:bb:...`), hyphen (`aa-bb-...`),
/// Cisco dot (`aabb.ccdd.eeff`), or bare 12-hex (`aabbccddeeff`) inputs.
pub fn normalize_mac_address(raw: &str) -> Result<String, DomainError> {
    let hex: String = raw
        .trim()
        .chars()
        .filter(|c| !matches!(c, ':' | '-' | '.' | ' '))
        .collect();
    if hex.len() != 12 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(DomainError::BadData(
            "Invalid MAC address. Provide 12 hexadecimal characters (for example aa:bb:cc:dd:ee:ff)."
                .to_string(),
        ));
    }
    let lower = hex.to_ascii_lowercase();
    let pairs: Vec<&str> = (0..12).step_by(2).map(|i| &lower[i..i + 2]).collect();
    Ok(pairs.join(":"))
}

/// Returns `true` if `ip_str` falls within `cidr_or_ip` (supports both exact IP
/// and IPv4/IPv6 CIDR notation such as `10.0.0.0/24` or `2001:db8::/32`).
pub fn ip_matches_cidr(ip_str: &str, cidr_or_ip: &str) -> bool {
    let target = cidr_or_ip.trim();
    if target.is_empty() {
        return false;
    }
    let Ok(ip) = ip_str.trim().parse::<IpAddr>() else {
        return false;
    };
    if let Some((net_part, prefix_part)) = target.split_once('/') {
        let Ok(net) = net_part.trim().parse::<IpAddr>() else {
            return false;
        };
        let Ok(prefix) = prefix_part.trim().parse::<u32>() else {
            return false;
        };
        match (ip, net) {
            (IpAddr::V4(a), IpAddr::V4(b)) if prefix <= 32 => {
                let mask = if prefix == 0 {
                    0u32
                } else {
                    !0u32 << (32 - prefix)
                };
                (u32::from(a) & mask) == (u32::from(b) & mask)
            }
            (IpAddr::V6(a), IpAddr::V6(b)) if prefix <= 128 => {
                let mask = if prefix == 0 {
                    0u128
                } else {
                    !0u128 << (128 - prefix)
                };
                (u128::from(a) & mask) == (u128::from(b) & mask)
            }
            _ => false,
        }
    } else if let Ok(exact) = target.parse::<IpAddr>() {
        ip == exact
    } else {
        false
    }
}

/// Case-insensitive wildcard (`*`, `?`) or substring pattern match used by
/// network site assignment, label, auto-import, and naming rules.
pub fn matches_network_pattern(candidate: &str, pattern: &str) -> bool {
    let pat = pattern.trim();
    if pat.is_empty() {
        return true;
    }
    let cand_lc = candidate.trim().to_ascii_lowercase();
    let pat_lc = pat.to_ascii_lowercase();
    if pat_lc.contains('*') || pat_lc.contains('?') {
        wildcard_match(&cand_lc, &pat_lc)
    } else {
        cand_lc.contains(&pat_lc)
    }
}

fn wildcard_match(text: &str, pattern: &str) -> bool {
    let t: Vec<char> = text.chars().collect();
    let p: Vec<char> = pattern.chars().collect();
    let (mut ti, mut pi) = (0usize, 0usize);
    let (mut star_idx, mut match_idx) = (None::<usize>, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            ti += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

// ============================================================================
// #14429 — Network Alert Policy Scope & Reconciliation Engine
// ============================================================================

/// Canonicalized `NetworkAlertPolicy.scope` matching `NetworkAlertPolicyScopeUtil`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NormalizedAlertPolicyScope {
    pub site_ids: Vec<Uuid>,
    pub role_ids: Vec<Uuid>,
    pub label_ids: Vec<Uuid>,
}

impl NormalizedAlertPolicyScope {
    /// Parses raw JSONB scope (`siteIds`, `networkDeviceRoleIds`, `labelIds`).
    pub fn from_json(raw: Option<&Value>) -> Self {
        let Some(obj) = raw.and_then(Value::as_object) else {
            return Self::default();
        };
        Self {
            site_ids: parse_uuid_list(obj.get("siteIds")),
            role_ids: parse_uuid_list(
                obj.get("networkDeviceRoleIds")
                    .or_else(|| obj.get("roleIds")),
            ),
            label_ids: parse_uuid_list(obj.get("labelIds")),
        }
    }

    pub fn is_unscoped(&self) -> bool {
        self.site_ids.is_empty() && self.role_ids.is_empty() && self.label_ids.is_empty()
    }

    pub fn to_json(&self) -> Value {
        json!({
            "siteIds": self.site_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
            "networkDeviceRoleIds": self.role_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
            "labelIds": self.label_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
        })
    }

    /// AND across kinds, OR within a kind, empty kind matches everything.
    pub fn matches_device(
        &self,
        site_id: Option<Uuid>,
        role_id: Option<Uuid>,
        device_label_ids: &HashSet<Uuid>,
    ) -> bool {
        if !self.site_ids.is_empty() && !site_id.is_some_and(|s| self.site_ids.contains(&s)) {
            return false;
        }
        if !self.role_ids.is_empty() && !role_id.is_some_and(|r| self.role_ids.contains(&r)) {
            return false;
        }
        if !self.label_ids.is_empty()
            && !self.label_ids.iter().any(|l| device_label_ids.contains(l))
        {
            return false;
        }
        true
    }
}

fn parse_uuid_list(val: Option<&Value>) -> Vec<Uuid> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let push_str = |s: &str, out: &mut Vec<Uuid>, seen: &mut HashSet<Uuid>| {
        if let Ok(u) = Uuid::parse_str(s.trim()) {
            if seen.insert(u) {
                out.push(u);
            }
        }
    };
    match val {
        Some(Value::String(s)) => push_str(s, &mut out, &mut seen),
        Some(Value::Array(arr)) => {
            for item in arr {
                if let Some(s) = item
                    .as_str()
                    .or_else(|| item.get("value").and_then(Value::as_str))
                    .or_else(|| item.get("_id").and_then(Value::as_str))
                {
                    push_str(s, &mut out, &mut seen);
                }
            }
        }
        _ => {}
    }
    out
}

// ============================================================================
// #14429 — Network Site Hierarchy, Rollup & Unhealthy Site Alert Engine
// ============================================================================

/// Formats a canonical `NetworkSite.materializedPath`: `/{root}/.../{id}/`.
pub fn format_site_materialized_path(parent_path: Option<&str>, site_id: Uuid) -> String {
    let id_str = site_id.to_string().to_ascii_lowercase();
    match parent_path.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => {
            let base = p.trim_end_matches('/');
            if base.starts_with('/') {
                format!("{base}/{id_str}/")
            } else {
                format!("/{base}/{id_str}/")
            }
        }
        None => format!("/{id_str}/"),
    }
}

struct SitePathBackfillRow {
    id: Uuid,
    parent_id: Option<Uuid>,
    materialized_path: Option<String>,
    depth: Option<i32>,
}

/// Backfills `materializedPath` and `depth` for any `NetworkSite` rows missing them.
pub async fn backfill_missing_site_materialized_paths(pool: &PgPool) -> Result<u64, DbError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "parentSiteId", "materializedPath", "depth"
           FROM "NetworkSite"
           WHERE "deletedAt" IS NULL"#,
    )
    .fetch_all(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let mut by_project: HashMap<Uuid, Vec<SitePathBackfillRow>> = HashMap::new();
    for r in rows {
        if let (Ok(id), Ok(pid)) = (
            r.try_get::<Uuid, _>("_id"),
            r.try_get::<Uuid, _>("projectId"),
        ) {
            let parent_id: Option<Uuid> = r.try_get("parentSiteId").ok().flatten();
            let materialized_path: Option<String> = r.try_get("materializedPath").ok().flatten();
            let depth: Option<i32> = r.try_get("depth").ok().flatten();
            by_project
                .entry(pid)
                .or_default()
                .push(SitePathBackfillRow {
                    id,
                    parent_id,
                    materialized_path,
                    depth,
                });
        }
    }

    let mut updated = 0u64;
    for (_project_id, sites) in by_project {
        let mut children_of: HashMap<Option<Uuid>, Vec<Uuid>> = HashMap::new();
        let mut current: HashMap<Uuid, (Option<String>, Option<i32>)> = HashMap::new();
        for site in &sites {
            children_of.entry(site.parent_id).or_default().push(site.id);
            current.insert(site.id, (site.materialized_path.clone(), site.depth));
        }
        let mut queue: VecDeque<(Uuid, Option<String>, i32)> = VecDeque::new();
        for root_id in children_of.get(&None).into_iter().flatten() {
            queue.push_back((*root_id, None, 0));
        }
        let mut visited: HashSet<Uuid> = HashSet::new();
        while let Some((id, parent_path, depth)) = queue.pop_front() {
            if !visited.insert(id) || depth > MAX_NETWORK_SITE_DEPTH {
                continue;
            }
            let expected_path = format_site_materialized_path(parent_path.as_deref(), id);
            let needs_update = current.get(&id).is_none_or(|(mp, d)| {
                mp.as_deref() != Some(expected_path.as_str()) || *d != Some(depth)
            });
            if needs_update {
                sqlx::query(
                    r#"UPDATE "NetworkSite"
                       SET "materializedPath" = $2, "depth" = $3, "updatedAt" = NOW()
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(id)
                .bind(&expected_path)
                .bind(depth)
                .execute(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
                updated += 1;
            }
            for child_id in children_of.get(&Some(id)).into_iter().flatten() {
                queue.push_back((*child_id, Some(expected_path.clone()), depth + 1));
            }
        }
    }
    Ok(updated)
}

/// Propagates a monitor status change onto bound `NetworkDevice` rows and rolls up
/// every affected `NetworkSite` and its ancestors (`#14429`, `#14433`).
pub async fn on_monitor_status_changed_for_network(
    pool: &PgPool,
    project_id: Uuid,
    monitor_id: Uuid,
    monitor_status_id: Uuid,
) {
    let site_ids: Vec<Option<Uuid>> = sqlx::query_scalar(
        r#"UPDATE "NetworkDevice" nd
           SET "currentMonitorStatusId" = $2,
               "updatedAt" = NOW()
           WHERE nd."projectId" = $1
             AND nd."deletedAt" IS NULL
             AND nd."currentMonitorStatusId" IS DISTINCT FROM $2
             AND (
                 nd."_id" IN (
                     SELECT "networkDeviceId" FROM "Monitor"
                     WHERE "_id" = $3 AND "networkDeviceId" IS NOT NULL AND "deletedAt" IS NULL
                     UNION
                     SELECT "autoProvisionedNetworkDeviceId" FROM "Monitor"
                     WHERE "_id" = $3 AND "autoProvisionedNetworkDeviceId" IS NOT NULL AND "deletedAt" IS NULL
                     UNION
                     SELECT "networkDeviceId" FROM "MonitorNetworkDevice"
                     WHERE "monitorId" = $3 AND "deletedAt" IS NULL
                 )
             )
           RETURNING nd."siteId""#,
    )
    .bind(project_id)
    .bind(monitor_status_id)
    .bind(monitor_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut distinct_sites: HashSet<Uuid> = site_ids.into_iter().flatten().collect();
    // Also check devices already holding monitor_status_id in case device was updated earlier.
    if distinct_sites.is_empty() {
        let extra: Vec<Option<Uuid>> = sqlx::query_scalar(
            r#"SELECT DISTINCT nd."siteId"
               FROM "NetworkDevice" nd
               WHERE nd."projectId" = $1
                 AND nd."deletedAt" IS NULL
                 AND nd."siteId" IS NOT NULL
                 AND nd."_id" IN (
                     SELECT "networkDeviceId" FROM "Monitor"
                     WHERE "_id" = $2 AND "networkDeviceId" IS NOT NULL AND "deletedAt" IS NULL
                     UNION
                     SELECT "autoProvisionedNetworkDeviceId" FROM "Monitor"
                     WHERE "_id" = $2 AND "autoProvisionedNetworkDeviceId" IS NOT NULL AND "deletedAt" IS NULL
                     UNION
                     SELECT "networkDeviceId" FROM "MonitorNetworkDevice"
                     WHERE "monitorId" = $2 AND "deletedAt" IS NULL
                 )"#,
        )
        .bind(project_id)
        .bind(monitor_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        distinct_sites.extend(extra.into_iter().flatten());
    }

    let sites: Vec<Uuid> = distinct_sites.into_iter().collect();
    request_network_site_rollups(pool, project_id, &sites).await;
}

/// Has `site_ids` of `project_id`, and every site above them, rolled up by the project's
/// rollup job (Node's `requestRollupsForSitesAndAncestors`, `crate::network_site_rollup`): they
/// are made due now, and `NetworkSite:RecomputeDueRollups` is queued. Never fails: the
/// stale-rollup sweep is the backstop.
pub async fn request_network_site_rollups(pool: &PgPool, project_id: Uuid, site_ids: &[Uuid]) {
    crate::network_site_rollup::request_rollups_for_sites_and_ancestors(pool, project_id, site_ids)
        .await;
}

/// [`request_network_site_rollups`] of one site.
pub async fn request_network_site_rollup(pool: &PgPool, project_id: Uuid, site_id: Uuid) {
    request_network_site_rollups(pool, project_id, &[site_id]).await;
}
