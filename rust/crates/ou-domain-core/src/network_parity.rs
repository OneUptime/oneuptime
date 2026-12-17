//! Exact Node parity helpers for Network Sites (`#14160`), Network Inventory derived
//! fields & ClickHouse log sessions (`#14156`), Meraki `NetworkControllerApplianceLink`
//! (`#14157`), and Network Naming preview redaction (`#13942`).

use crate::network_alert_policy_engine::{MonitorPlanCheck, PolicyEngine, PolicyRunContext};
use crate::network_import::names::DeviceNameSource;
use crate::network_manufacturer::{refresh_manufacturer, ManufacturerInputs, MANUFACTURER_INPUTS};
use crate::network_site_assignment::assign_site;
use crate::state::NetworkDeviceRecord;
use crate::DomainError;
use async_trait::async_trait;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_config::EnvSource;
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, ChParamType, ClickHouseClient,
    ClickHouseConfig, QuerySettings, Statement,
};
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, ModelHooks,
    OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, PgService, UpdateBy,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::IpAddr;
use std::sync::Arc;
use uuid::Uuid;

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

/// Cloud resource candidate for Host <-> CloudResource 1-to-1 matching (`#14156`).
#[derive(Debug, Clone)]
pub struct CloudMachineCandidate {
    pub id: String,
    pub name: String,
    pub cloud_provider: String,
    pub cloud_account_id: String,
    pub cloud_region: String,
    pub cloud_resource_type: String,
    pub provider_resource_id: String,
    pub telemetry_attributes: Option<Value>,
    pub cloud_properties: Option<Value>,
}

/// Host candidate for Host <-> CloudResource 1-to-1 matching (`#14156`).
#[derive(Debug, Clone)]
pub struct HostCloudCandidate {
    pub id: String,
    pub name: String,
    pub host_identifier: String,
    pub host_id: String,
    pub cloud_provider: String,
    pub cloud_account_id: String,
    pub cloud_region: String,
    pub kubernetes_cluster_id: Option<String>,
    pub is_archived: bool,
}

fn norm_azure_region(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Whether `host` and `cr` represent the same cloud VM (AWS EC2, GCP GCE, Azure VM).
pub fn host_matches_cloud_resource(host: &HostCloudCandidate, cr: &CloudMachineCandidate) -> bool {
    if host.is_archived || host.kubernetes_cluster_id.is_some() {
        return false;
    }
    let host_id = host.host_id.trim();
    if host_id.is_empty() {
        return false;
    }
    let hp = host.cloud_provider.trim().to_ascii_lowercase();
    let cp = cr.cloud_provider.trim().to_ascii_lowercase();
    let rtype = cr.cloud_resource_type.trim().to_ascii_lowercase();

    if hp == "aws" && cp == "aws" {
        if !rtype.contains("ec2") && rtype != "instance" {
            return false;
        }
        let expected_suffix = format!(
            ":ec2:{}:{}:instance/{}",
            host.cloud_region.trim().to_ascii_lowercase(),
            host.cloud_account_id.trim().to_ascii_lowercase(),
            host_id.to_ascii_lowercase()
        );
        let prid = cr.provider_resource_id.trim().to_ascii_lowercase();
        return prid.starts_with("arn:") && prid.ends_with(&expected_suffix);
    }

    if (hp == "gcp" || hp == "google" || hp == "google_cloud")
        && (cp == "gcp" || cp == "google" || cp == "google_cloud")
    {
        if !rtype.contains("gce_instance") && !rtype.contains("compute") {
            return false;
        }
        if !host
            .cloud_account_id
            .trim()
            .eq_ignore_ascii_case(cr.cloud_account_id.trim())
            || !host
                .cloud_region
                .trim()
                .eq_ignore_ascii_case(cr.cloud_region.trim())
        {
            return false;
        }
        let attr_match = cr
            .telemetry_attributes
            .as_ref()
            .and_then(|v| v.get("resource.instance_id"))
            .and_then(Value::as_str)
            .is_some_and(|id| id.trim().eq_ignore_ascii_case(host_id));
        let prid_match = cr
            .provider_resource_id
            .trim()
            .ends_with(&format!("/{host_id}"));
        return attr_match || prid_match;
    }

    if hp == "azure" && cp == "azure" {
        if !rtype.contains("virtualmachine") {
            return false;
        }
        if !host
            .cloud_account_id
            .trim()
            .eq_ignore_ascii_case(cr.cloud_account_id.trim())
            || norm_azure_region(&host.cloud_region) != norm_azure_region(&cr.cloud_region)
        {
            return false;
        }
        return cr
            .cloud_properties
            .as_ref()
            .and_then(|v| v.get("vmId"))
            .and_then(Value::as_str)
            .is_some_and(|vm_id| vm_id.trim().eq_ignore_ascii_case(host_id));
    }

    false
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

// ============================================================================
// #14429 — ModelHooks for NetworkSite, NetworkDevice, NetworkAlertPolicy, Scan
// ============================================================================

/// Registers all Wave 4 `#14429` network lifecycle `ModelHooks`:
/// - `NetworkSiteHooks` (materializedPath, depth, cycle/self-parent/cross-project/type validation, subtree move)
/// - `NetworkDeviceHooks` (MAC normalization, site default probe, OID limits, monitor-backed guard, policy sync/cleanup)
/// - `NetworkAlertPolicyHooks` (scope normalization, reconcile on create/update/pause, cleanup on delete)
/// - `NetworkDiscoveryScanHooks` (reset `status = 'Pending'` on target change).
///
/// Wire into `ou-domain-core/src/hooks.rs::register_model_hooks_with_billing`:
/// `crate::network_parity::register_network_hooks(registry)?;`
pub fn register_network_hooks(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    register_network_hooks_with_plans(registry, Arc::new(MonitorPlanCheck::off()))
}

/// [`register_network_hooks`], the alert policies' monitors held to the plans `plans` checks.
pub fn register_network_hooks_with_plans(
    registry: &mut PgHookRegistry,
    plans: Arc<MonitorPlanCheck>,
) -> Result<(), HookRegistryError> {
    registry.register("NetworkSite", Arc::new(NetworkSiteHooks))?;
    registry.register(
        "NetworkDevice",
        Arc::new(NetworkDeviceHooks::new(Arc::clone(&plans))),
    )?;
    registry.register(
        "NetworkAlertPolicy",
        Arc::new(NetworkAlertPolicyHooks::new(plans)),
    )?;
    registry.register(
        "NetworkDeviceDiscoveryScan",
        Arc::new(NetworkDiscoveryScanHooks),
    )?;
    Ok(())
}

fn json_uuid_field(row: &PgRow, key: &str) -> Option<Uuid> {
    let val = row.get(key)?;
    val.as_str()
        .or_else(|| val.get("value").and_then(Value::as_str))
        .or_else(|| val.get("_id").and_then(Value::as_str))
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
}

fn query_single_uuid(query: &Map<String, Value>) -> Option<Uuid> {
    let val = query.get("_id").or_else(|| query.get("id"))?;
    val.as_str()
        .or_else(|| val.get("value").and_then(Value::as_str))
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
}

/// `ModelHooks` for `"NetworkSite"` enforcing hierarchy invariants (`#14429`).
#[derive(Debug, Default)]
pub struct NetworkSiteHooks;

struct NetworkSiteMoveCarry {
    site_id: Uuid,
    project_id: Uuid,
    old_path: Option<String>,
    new_path: String,
    depth_delta: i32,
    old_parent_id: Option<Uuid>,
    new_parent_id: Option<Uuid>,
}

#[async_trait]
impl ModelHooks for NetworkSiteHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let site_id = json_uuid_field(&create_by.data, "_id").unwrap_or_else(Uuid::new_v4);
        create_by
            .data
            .insert("_id".to_string(), json!(site_id.to_string()));
        let project_id = json_uuid_field(&create_by.data, "projectId");
        let parent_id = json_uuid_field(&create_by.data, "parentSiteId");
        let site_type_id = json_uuid_field(&create_by.data, "networkSiteTypeId");

        if let Some(pid) = parent_id {
            if pid == site_id {
                return Err(DbError::BadData(
                    "A site cannot be its own parent.".to_string(),
                ));
            }
            if let Some(pool) = ctx.service.primary_pool() {
                let parent_row = sqlx::query(
                    r#"SELECT "projectId", "materializedPath", "depth", "networkSiteTypeId"
                       FROM "NetworkSite"
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .fetch_optional(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;

                let Some(pr) = parent_row else {
                    return Err(DbError::BadData(
                        "Parent site was not found in this project.".to_string(),
                    ));
                };
                let parent_project: Uuid = pr
                    .try_get("projectId")
                    .map_err(|e| DbError::Database(e.to_string()))?;
                if project_id.is_some_and(|p| p != parent_project) {
                    return Err(DbError::BadData(
                        "Parent site must belong to the same project.".to_string(),
                    ));
                }
                let parent_depth: i32 = pr
                    .try_get::<Option<i32>, _>("depth")
                    .ok()
                    .flatten()
                    .unwrap_or(0);
                let new_depth = parent_depth + 1;
                if new_depth > MAX_NETWORK_SITE_DEPTH {
                    return Err(DbError::BadData(format!(
                        "Site hierarchy cannot exceed depth {MAX_NETWORK_SITE_DEPTH}."
                    )));
                }
                let parent_type: Option<Uuid> = pr.try_get("networkSiteTypeId").ok().flatten();
                validate_site_type_pairing(
                    pool,
                    project_id.unwrap_or(parent_project),
                    site_type_id,
                    parent_type,
                )
                .await?;
                let parent_mp: Option<String> = pr.try_get("materializedPath").ok().flatten();
                let parent_mp_effective =
                    parent_mp.unwrap_or_else(|| format_site_materialized_path(None, pid));
                let mp = format_site_materialized_path(Some(&parent_mp_effective), site_id);
                create_by
                    .data
                    .insert("materializedPath".to_string(), json!(mp));
                create_by.data.insert("depth".to_string(), json!(new_depth));
            }
        } else {
            let mp = format_site_materialized_path(None, site_id);
            create_by
                .data
                .insert("materializedPath".to_string(), json!(mp));
            create_by.data.insert("depth".to_string(), json!(0));
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_parent = update_by.data.contains_key("parentSiteId");
        let touches_type = update_by.data.contains_key("networkSiteTypeId");
        if !touches_parent && !touches_type {
            return Ok(OnUpdate::new(update_by));
        }
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnUpdate::new(update_by));
        };
        let Some(site_id) = query_single_uuid(&update_by.query) else {
            return Ok(OnUpdate::new(update_by));
        };
        let cur_row = sqlx::query(
            r#"SELECT "projectId", "parentSiteId", "materializedPath", "depth", "networkSiteTypeId"
               FROM "NetworkSite"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(site_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        let Some(cur) = cur_row else {
            return Ok(OnUpdate::new(update_by));
        };

        let project_id: Uuid = cur
            .try_get("projectId")
            .map_err(|e| DbError::Database(e.to_string()))?;
        let old_parent_id: Option<Uuid> = cur.try_get("parentSiteId").ok().flatten();
        let old_path: Option<String> = cur.try_get("materializedPath").ok().flatten();
        let old_depth: i32 = cur
            .try_get::<Option<i32>, _>("depth")
            .ok()
            .flatten()
            .unwrap_or(0);
        let old_type_id: Option<Uuid> = cur.try_get("networkSiteTypeId").ok().flatten();

        let new_parent_id = if touches_parent {
            json_uuid_field(&update_by.data, "parentSiteId")
        } else {
            old_parent_id
        };
        let new_type_id = if touches_type {
            json_uuid_field(&update_by.data, "networkSiteTypeId")
        } else {
            old_type_id
        };

        let (new_path, new_depth, parent_type_id) = if let Some(pid) = new_parent_id {
            if pid == site_id {
                return Err(DbError::BadData(
                    "A site cannot be its own parent.".to_string(),
                ));
            }
            let parent_row = sqlx::query(
                r#"SELECT "projectId", "materializedPath", "depth", "networkSiteTypeId"
                   FROM "NetworkSite"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(pid)
            .fetch_optional(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;

            let Some(pr) = parent_row else {
                return Err(DbError::BadData(
                    "Parent site was not found in this project.".to_string(),
                ));
            };
            let parent_project: Uuid = pr
                .try_get("projectId")
                .map_err(|e| DbError::Database(e.to_string()))?;
            if parent_project != project_id {
                return Err(DbError::BadData(
                    "Parent site must belong to the same project.".to_string(),
                ));
            }
            let parent_mp: Option<String> = pr.try_get("materializedPath").ok().flatten();
            let self_segment = format!("/{}/", site_id.to_string().to_ascii_lowercase());
            if parent_mp
                .as_deref()
                .is_some_and(|mp| mp.to_ascii_lowercase().contains(&self_segment))
                || is_site_descendant_via_parent_walk(pool, pid, site_id).await
            {
                return Err(DbError::BadData(
                    "Moving a site under one of its own descendants would create a cycle."
                        .to_string(),
                ));
            }
            let parent_depth: i32 = pr
                .try_get::<Option<i32>, _>("depth")
                .ok()
                .flatten()
                .unwrap_or(0);
            let nd = parent_depth + 1;
            if nd > MAX_NETWORK_SITE_DEPTH {
                return Err(DbError::BadData(format!(
                    "Site hierarchy cannot exceed depth {MAX_NETWORK_SITE_DEPTH}."
                )));
            }
            let parent_mp_effective =
                parent_mp.unwrap_or_else(|| format_site_materialized_path(None, pid));
            let np = format_site_materialized_path(Some(&parent_mp_effective), site_id);
            let pt: Option<Uuid> = pr.try_get("networkSiteTypeId").ok().flatten();
            (np, nd, pt)
        } else {
            (format_site_materialized_path(None, site_id), 0, None)
        };

        validate_site_type_pairing(pool, project_id, new_type_id, parent_type_id).await?;

        update_by
            .data
            .insert("materializedPath".to_string(), json!(new_path.clone()));
        update_by.data.insert("depth".to_string(), json!(new_depth));

        let carry = NetworkSiteMoveCarry {
            site_id,
            project_id,
            old_path,
            new_path,
            depth_delta: new_depth - old_depth,
            old_parent_id,
            new_parent_id,
        };
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(carry),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<NetworkSiteMoveCarry>() else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };

        if let Some(old_prefix) = carry.old_path.as_deref().filter(|p| *p != carry.new_path) {
            let like_pat = format!("{old_prefix}%");
            let _ = sqlx::query(
                r#"UPDATE "NetworkSite"
                   SET "materializedPath" = $3 || substring("materializedPath" FROM length($2) + 1),
                       "depth" = COALESCE("depth", 0) + $4,
                       "updatedAt" = NOW()
                   WHERE "projectId" = $1
                     AND "_id" <> $5
                     AND "materializedPath" LIKE $6
                     AND "deletedAt" IS NULL"#,
            )
            .bind(carry.project_id)
            .bind(old_prefix)
            .bind(&carry.new_path)
            .bind(carry.depth_delta)
            .bind(carry.site_id)
            .bind(&like_pat)
            .execute(pool)
            .await;
        }

        if let Some(old_p) = carry.old_parent_id {
            request_network_site_rollup(pool, carry.project_id, old_p).await;
        }
        if let Some(new_p) = carry.new_parent_id {
            request_network_site_rollup(pool, carry.project_id, new_p).await;
        }
        Ok(())
    }
}

async fn is_site_descendant_via_parent_walk(
    pool: &PgPool,
    candidate: Uuid,
    ancestor: Uuid,
) -> bool {
    let mut cur = Some(candidate);
    for _ in 0..=(MAX_NETWORK_SITE_DEPTH + 4) {
        let Some(id) = cur else {
            return false;
        };
        if id == ancestor {
            return true;
        }
        cur = sqlx::query_scalar::<_, Option<Uuid>>(
            r#"SELECT "parentSiteId" FROM "NetworkSite" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .flatten();
    }
    false
}

async fn validate_site_type_pairing(
    pool: &PgPool,
    project_id: Uuid,
    child_type_id: Option<Uuid>,
    parent_type_id: Option<Uuid>,
) -> Result<(), DbError> {
    let Some(ctid) = child_type_id else {
        return Ok(());
    };
    let required_parent_type: Option<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "parentNetworkSiteTypeId"
           FROM "NetworkSiteType"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(ctid)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let Some(req_parent_opt) = required_parent_type else {
        return Err(DbError::BadData(
            "Selected site type does not belong to this project.".to_string(),
        ));
    };
    if let Some(req_parent) = req_parent_opt {
        if parent_type_id != Some(req_parent) {
            return Err(DbError::BadData(
                "This site type requires a parent site of its configured parent site type."
                    .to_string(),
            ));
        }
    }
    Ok(())
}

/// `ModelHooks` for `"NetworkDevice"` enforcing MAC normalization, site default probe
/// inheritance, OID/table limits, monitor-backed rules, immediate poll reschedule,
/// alert policy sync, and policy monitor cleanup on delete (`#14429`).
#[derive(Debug, Default)]
pub struct NetworkDeviceHooks {
    plans: Arc<MonitorPlanCheck>,
}

impl NetworkDeviceHooks {
    /// The hooks of a server whose plans `plans` checks.
    pub fn new(plans: Arc<MonitorPlanCheck>) -> Self {
        Self { plans }
    }
}

struct NetworkDeviceUpdateCarry {
    project_id: Uuid,
    old_site_id: Option<Uuid>,
    new_site_id: Option<Uuid>,
    /// Whether the write changes what the site rules look at, and none of where the device is.
    reapplies_site_rules: bool,
    /// Whether it changes what the manufacturer is worked out of.
    changes_manufacturer: bool,
    /// Whether it changes what alert policies cover a device by.
    changes_policies: bool,
}

/// What alert policies cover a device by (`isAlertPolicyRelevantWrite`).
const ALERT_POLICY_COLUMNS: [&str; 9] = [
    "siteId",
    "site",
    "networkDeviceRoleId",
    "networkDeviceRole",
    "labels",
    "isArchived",
    "monitoringMethod",
    "probeId",
    "probe",
];

/// The devices one write reconciles with the policies at once; more are left to the sweep
/// (`MAX_INLINE_RECONCILE_DEVICES`).
const MAX_INLINE_RECONCILE_DEVICES: usize = 5;

/// What the site assignment rules look at of a device (`SITE_RULE_IDENTITY_COLUMNS`).
const SITE_RULE_COLUMNS: [&str; 4] = ["hostname", "name", "sysName", "dnsName"];

/// Puts the device where the site rules put it. A failure is logged: the device is written.
async fn assign_site_by_rules(service: &PgService, pool: &PgPool, device_id: Uuid) {
    if let Err(err) = assign_site(service, pool, device_id).await {
        tracing::error!("The site rules could not be applied to network device {device_id}: {err}");
    }
}

/// What a create says of the name discovery or a rule gave the device
/// (`recordDiscoveredNameOnCreate`): a rule's name is kept as one only while it is the
/// device's, and the discovered name is the device's unless a rule named it.
fn record_discovered_name(data: &mut PgRow) -> Result<(), DbError> {
    let text = |data: &PgRow, column: &str| {
        data.get(column)
            .and_then(Value::as_str)
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty())
    };
    let source = match data.get("discoveredNameSource") {
        None | Some(Value::Null) => None,
        Some(_) => match text(data, "discoveredNameSource") {
            None => None,
            Some(source) => Some(DeviceNameSource::read(Some(&source)).ok_or_else(|| {
                DbError::BadData(
                    "Discovered Name Source must be one of: system-name, netbios-name, dns-name, address."
                        .to_string(),
                )
            })?),
        },
    };
    let name = text(data, "name");
    let is_named_by_rule = name.is_some() && text(data, "ruleAssignedName") == name;
    let discovered_name = if is_named_by_rule {
        text(data, "discoveredName")
    } else {
        name
    };
    if !is_named_by_rule {
        data.remove("ruleAssignedName");
    }
    match (source, discovered_name) {
        (Some(source), Some(discovered_name)) => {
            data.insert("discoveredNameSource".to_string(), json!(source.as_str()));
            data.insert("discoveredName".to_string(), json!(discovered_name));
        }
        _ => {
            data.remove("discoveredNameSource");
            data.remove("discoveredName");
        }
    }
    Ok(())
}

struct NetworkDeviceDeleteCarry {
    devices: Vec<(Uuid, Uuid, Option<Uuid>)>,
}

#[async_trait]
impl ModelHooks for NetworkDeviceHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if let Some(raw_mac) = create_by
            .data
            .get("macAddress")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            let norm =
                normalize_mac_address(raw_mac).map_err(|e| DbError::BadData(e.to_string()))?;
            create_by.data.insert("macAddress".to_string(), json!(norm));
        }
        enforce_device_oid_limits(&create_by.data)?;
        record_discovered_name(&mut create_by.data)?;
        let manufacturer = ManufacturerInputs::of_row(&create_by.data).manufacturer();
        create_by
            .data
            .insert("manufacturer".to_string(), json!(manufacturer));

        let is_monitor_backed = create_by
            .data
            .get("monitoringMethod")
            .and_then(Value::as_str)
            .is_some_and(|m| m.eq_ignore_ascii_case("Monitor"));
        if is_monitor_backed {
            create_by
                .data
                .insert("isPollingEnabled".to_string(), Value::Bool(false));
        } else if json_uuid_field(&create_by.data, "probeId").is_none() {
            if let (Some(pool), Some(site_id)) = (
                ctx.service.primary_pool(),
                json_uuid_field(&create_by.data, "siteId"),
            ) {
                if let Ok(Some(row)) = sqlx::query(
                    r#"SELECT "probeId", "snmpCredentialProfileId"
                       FROM "NetworkSite"
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(site_id)
                .fetch_optional(pool)
                .await
                {
                    if let Ok(Some(pid)) = row.try_get::<Option<Uuid>, _>("probeId") {
                        create_by
                            .data
                            .insert("probeId".to_string(), json!(pid.to_string()));
                    }
                    if json_uuid_field(&create_by.data, "snmpCredentialProfileId").is_none() {
                        if let Ok(Some(cred_id)) =
                            row.try_get::<Option<Uuid>, _>("snmpCredentialProfileId")
                        {
                            create_by.data.insert(
                                "snmpCredentialProfileId".to_string(),
                                json!(cred_id.to_string()),
                            );
                        }
                    }
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created_row: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(created_row);
        };
        if let Some(project_id) = json_uuid_field(&created_row, "projectId") {
            // Its site first: the alert policies of the site are the device's.
            let device_id = json_uuid_field(&created_row, "_id");
            if let Some(site_id) = json_uuid_field(&created_row, "siteId") {
                request_network_site_rollup(pool, project_id, site_id).await;
            } else if let Some(device_id) = device_id {
                assign_site_by_rules(ctx.service, pool, device_id).await;
            }
            PolicyEngine::new(ctx.service, pool, &self.plans)
                .sync_devices(project_id, device_id.as_slice())
                .await;
        }
        Ok(created_row)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(raw_mac) = update_by
            .data
            .get("macAddress")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            let norm =
                normalize_mac_address(raw_mac).map_err(|e| DbError::BadData(e.to_string()))?;
            update_by.data.insert("macAddress".to_string(), json!(norm));
        }
        enforce_device_oid_limits(&update_by.data)?;

        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnUpdate::new(update_by));
        };
        let Some(device_id) = query_single_uuid(&update_by.query) else {
            return Ok(OnUpdate::new(update_by));
        };
        let cur = sqlx::query(
            r#"SELECT "projectId", "siteId", COALESCE("monitoringMethod", 'Probe') AS "monitoringMethod",
                      "hostname", "name", "sysName", "dnsName"
               FROM "NetworkDevice"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(device_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        let Some(cur_row) = cur else {
            return Ok(OnUpdate::new(update_by));
        };

        let project_id: Uuid = cur_row
            .try_get("projectId")
            .map_err(|e| DbError::Database(e.to_string()))?;
        let old_site_id: Option<Uuid> = cur_row.try_get("siteId").ok().flatten();
        let current_method: String = cur_row
            .try_get("monitoringMethod")
            .unwrap_or_else(|_| "Probe".to_string());
        let effective_method = update_by
            .data
            .get("monitoringMethod")
            .and_then(Value::as_str)
            .unwrap_or(&current_method);

        if effective_method.eq_ignore_ascii_case("Monitor")
            && update_by.data.get("isPollingEnabled") == Some(&Value::Bool(true))
        {
            return Err(DbError::BadData(
                "Monitor-backed network devices cannot enable direct probe polling.".to_string(),
            ));
        }

        const POLL_CONFIG_FIELDS: &[&str] = &[
            "hostname",
            "probeId",
            "snmpVersion",
            "snmpCommunityString",
            "snmpPort",
            "snmpV3SecurityLevel",
            "snmpV3Username",
            "snmpV3AuthProtocol",
            "snmpV3AuthKey",
            "snmpV3PrivProtocol",
            "snmpV3PrivKey",
            "snmpCredentialProfileId",
            "snmpOids",
            "snmpTables",
            "oidTemplateId",
            "isPollingEnabled",
            "pollingIntervalInMinutes",
        ];
        if POLL_CONFIG_FIELDS
            .iter()
            .any(|k| update_by.data.contains_key(*k))
        {
            update_by
                .data
                .insert("nextPollAt".to_string(), json!(Utc::now().to_rfc3339()));
        }

        let moves = update_by.data.contains_key("siteId");
        let new_site_id = if moves {
            json_uuid_field(&update_by.data, "siteId")
        } else {
            old_site_id
        };
        let identity = |value: Option<&str>| value.unwrap_or_default().trim().to_lowercase();
        let reapplies_site_rules = !moves
            && SITE_RULE_COLUMNS.iter().any(|column| {
                update_by.data.get(*column).is_some_and(|value| {
                    let stored: Option<&str> = cur_row.try_get(*column).ok().flatten();
                    old_site_id.is_none() || identity(value.as_str()) != identity(stored)
                })
            });
        let writes = |columns: &[&str]| {
            columns
                .iter()
                .any(|column| update_by.data.contains_key(*column))
        };
        let changes_manufacturer = writes(&MANUFACTURER_INPUTS);
        let changes_policies = writes(&ALERT_POLICY_COLUMNS);

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(NetworkDeviceUpdateCarry {
                project_id,
                old_site_id,
                new_site_id,
                reapplies_site_rules,
                changes_manufacturer,
                changes_policies,
            }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<NetworkDeviceUpdateCarry>() else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        if carry.reapplies_site_rules {
            for device_id in updated_ids {
                assign_site_by_rules(ctx.service, pool, *device_id).await;
            }
        }
        if carry.changes_manufacturer {
            if let Err(err) = refresh_manufacturer(pool, updated_ids).await {
                tracing::error!(
                    "The updated network devices' makers were not worked out again: {err}"
                );
            }
        }
        if carry.changes_policies && updated_ids.len() <= MAX_INLINE_RECONCILE_DEVICES {
            PolicyEngine::new(ctx.service, pool, &self.plans)
                .sync_devices(carry.project_id, updated_ids)
                .await;
        }
        if let Some(old_s) = carry.old_site_id {
            request_network_site_rollup(pool, carry.project_id, old_s).await;
        }
        if let Some(new_s) = carry.new_site_id.filter(|s| Some(*s) != carry.old_site_id) {
            request_network_site_rollup(pool, carry.project_id, new_s).await;
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = Map::new();
        for col in ["_id", "projectId", "siteId"] {
            select.insert(col.to_string(), Value::Bool(true));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let devices: Vec<(Uuid, Uuid, Option<Uuid>)> = rows
            .iter()
            .filter_map(|r| {
                Some((
                    json_uuid_field(r, "_id")?,
                    json_uuid_field(r, "projectId")?,
                    json_uuid_field(r, "siteId"),
                ))
            })
            .collect();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(NetworkDeviceDeleteCarry { devices }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_delete.carry_forward.take::<NetworkDeviceDeleteCarry>() else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        for (device_id, project_id, site_id) in carry.devices {
            // Delete policy-owned monitors belonging to the deleted device.
            let _ = sqlx::query(
                r#"UPDATE "Monitor"
                   SET "deletedAt" = NOW(), "updatedAt" = NOW()
                   WHERE "projectId" = $1
                     AND "autoProvisionedNetworkDeviceId" = $2
                     AND "networkAlertPolicyId" IS NOT NULL
                     AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(device_id)
            .execute(pool)
            .await;

            if let Some(sid) = site_id {
                request_network_site_rollup(pool, project_id, sid).await;
            }
        }
        Ok(())
    }
}

fn enforce_device_oid_limits(data: &PgRow) -> Result<(), DbError> {
    if let Some(oids) = data.get("snmpOids").and_then(Value::as_array) {
        if oids.len() > MAX_NETWORK_DEVICE_CUSTOM_OIDS {
            return Err(DbError::BadData(format!(
                "A network device may have at most {MAX_NETWORK_DEVICE_CUSTOM_OIDS} custom SNMP OIDs."
            )));
        }
    }
    if let Some(tables) = data.get("snmpTables").and_then(Value::as_array) {
        if tables.len() > MAX_NETWORK_DEVICE_CUSTOM_TABLES {
            return Err(DbError::BadData(format!(
                "A network device may have at most {MAX_NETWORK_DEVICE_CUSTOM_TABLES} custom SNMP tables."
            )));
        }
    }
    Ok(())
}

/// `ModelHooks` for `"NetworkAlertPolicy"` keeping policy-owned monitors and
/// `coveredDeviceCount` continuously synchronized (`#14429`).
#[derive(Debug, Default)]
pub struct NetworkAlertPolicyHooks {
    plans: Arc<MonitorPlanCheck>,
}

impl NetworkAlertPolicyHooks {
    /// The hooks of a server whose plans `plans` checks.
    pub fn new(plans: Arc<MonitorPlanCheck>) -> Self {
        Self { plans }
    }
}

#[async_trait]
impl ModelHooks for NetworkAlertPolicyHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let scope = NormalizedAlertPolicyScope::from_json(create_by.data.get("scope"));
        create_by.data.insert("scope".to_string(), scope.to_json());
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created_row: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(pool), Some(pid), Some(project_id)) = (
            ctx.service.primary_pool(),
            json_uuid_field(&created_row, "_id"),
            json_uuid_field(&created_row, "projectId"),
        ) {
            let mut run = PolicyRunContext::new(project_id);
            let _ = PolicyEngine::new(ctx.service, pool, &self.plans)
                .sync_policy(pid, &mut run)
                .await;
        }
        Ok(created_row)
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.contains_key("scope") {
            let scope = NormalizedAlertPolicyScope::from_json(update_by.data.get("scope"));
            update_by.data.insert("scope".to_string(), scope.to_json());
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let engine = PolicyEngine::new(ctx.service, pool, &self.plans);
        let mut run = PolicyRunContext::new(Uuid::nil());
        for &pid in updated_ids {
            let _ = engine.sync_policy(pid, &mut run).await;
        }
        Ok(())
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let engine = PolicyEngine::new(ctx.service, pool, &self.plans);
        for &pid in deleted_ids {
            engine.delete_monitors_of_policy(pid).await;
        }
        Ok(())
    }
}

/// `ModelHooks` for `"NetworkDeviceDiscoveryScan"` resetting scan status to `Pending`
/// whenever its CIDR or probe changes so the probe re-runs it cleanly (`#14429`).
#[derive(Debug, Default)]
pub struct NetworkDiscoveryScanHooks;

#[async_trait]
impl ModelHooks for NetworkDiscoveryScanHooks {
    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if (update_by.data.contains_key("cidr") || update_by.data.contains_key("probeId"))
            && !update_by.data.contains_key("status")
        {
            update_by
                .data
                .insert("status".to_string(), json!("Pending"));
            update_by
                .data
                .insert("statusMessage".to_string(), Value::Null);
            update_by.data.insert("startedAt".to_string(), Value::Null);
            update_by
                .data
                .insert("completedAt".to_string(), Value::Null);
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appliance_serial_validation_and_likeness_ranking() {
        assert_eq!(
            validate_appliance_serial(" q2hp-1234-abcd ")
                .ok()
                .as_deref(),
            Some("Q2HP-1234-ABCD")
        );
        assert!(validate_appliance_serial("").is_err());
        assert!(validate_appliance_serial("bad serial!").is_err());

        let device = NetworkDeviceRecord {
            id: "d1".to_string(),
            project_id: "p1".to_string(),
            name: "Chicago-Store-402".to_string(),
            ip_address: "10.0.0.1".to_string(),
            site_id: None,
            status: "Up".to_string(),
            latency_ms: 0.0,
            neighbor_device_ids: Vec::new(),
            serial_number: None,
        };
        let rows = vec![
            TrafficUsageApplianceRow {
                serial: "Q2HP-0001".to_string(),
                name: "Chicago Store 402".to_string(),
                controller_network_id: "N_1".to_string(),
                controller_network_name: "Chicago".to_string(),
                connection_id: None,
                connection_name: "Meraki Corp".to_string(),
                last_seen_at: "2026-04-01T00:00:00.000Z".to_string(),
                octets: 1000,
            },
            TrafficUsageApplianceRow {
                serial: "Q2HP-0002".to_string(),
                name: "Austin Router".to_string(),
                controller_network_id: "N_2".to_string(),
                controller_network_name: "Austin".to_string(),
                connection_id: None,
                connection_name: "Meraki Corp".to_string(),
                last_seen_at: "2026-04-01T00:00:00.000Z".to_string(),
                octets: 9999,
            },
        ];
        let ranked = rank_and_filter_usage_appliances(
            rows,
            std::slice::from_ref(&device),
            Some(&device),
            None,
        );
        assert_eq!(ranked["total"], 2);
        assert_eq!(ranked["matching"], 2);
        assert_eq!(ranked["appliances"][0]["serial"], "Q2HP-0001");
        assert_eq!(ranked["appliances"][0]["isLikely"], true);
        assert_eq!(ranked["appliances"][0]["likenessReason"], "name");
        assert_eq!(ranked["appliances"][1]["isLikely"], false);
    }

    #[test]
    fn host_cloud_matching_covers_aws_gcp_azure() {
        let aws_host = HostCloudCandidate {
            id: "h1".into(),
            name: "web-1".into(),
            host_identifier: "web-1".into(),
            host_id: "i-0123456789abcdef0".into(),
            cloud_provider: "aws".into(),
            cloud_account_id: "123456789012".into(),
            cloud_region: "us-east-1".into(),
            kubernetes_cluster_id: None,
            is_archived: false,
        };
        let aws_cr = CloudMachineCandidate {
            id: "c1".into(),
            name: "web-1-ec2".into(),
            cloud_provider: "AWS".into(),
            cloud_account_id: "123456789012".into(),
            cloud_region: "us-east-1".into(),
            cloud_resource_type: "aws_ec2_instance".into(),
            provider_resource_id: "arn:aws:ec2:us-east-1:123456789012:instance/i-0123456789abcdef0"
                .into(),
            telemetry_attributes: None,
            cloud_properties: None,
        };
        assert!(host_matches_cloud_resource(&aws_host, &aws_cr));

        let azure_host = HostCloudCandidate {
            cloud_provider: "azure".into(),
            cloud_account_id: "sub-1".into(),
            cloud_region: "East US".into(),
            host_id: "VM-UUID-1".into(),
            ..aws_host
        };
        let azure_cr = CloudMachineCandidate {
            id: "c2".into(),
            name: "vm-1".into(),
            cloud_provider: "Azure".into(),
            cloud_account_id: "sub-1".into(),
            cloud_region: "eastus".into(),
            cloud_resource_type: "Microsoft.Compute/virtualMachines".into(),
            provider_resource_id: "/subscriptions/sub-1/vm".into(),
            telemetry_attributes: None,
            cloud_properties: Some(json!({ "vmId": "vm-uuid-1" })),
        };
        assert!(host_matches_cloud_resource(&azure_host, &azure_cr));
    }
}
