//! Exact Node parity helpers for Network Sites (`#14160`), Network Inventory derived
//! fields & ClickHouse log sessions (`#14156`), Meraki `NetworkControllerApplianceLink`
//! (`#14157`), and Network Naming preview redaction (`#13942`).

use crate::monitors_parity::{is_device_address_monitor_type, is_device_url_monitor_type};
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
    OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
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

/// Maximum monitors a single policy sync run creates per project (`MAX_MONITORS_PER_POLICY_SYNC`).
pub const MAX_MONITORS_PER_POLICY_SYNC: usize = 500;

/// Maximum length of a `NetworkDevice.name` column (`varchar(100)`).
pub const MAX_NETWORK_DEVICE_NAME_LEN: usize = 100;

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

/// Strips `ruleId` and `ruleName` from network naming preview items when caller cannot read
/// `NetworkDeviceNamingRule` (`#13942`).
pub fn redact_naming_preview_items(items: Vec<Value>, can_read_naming_rules: bool) -> Vec<Value> {
    if can_read_naming_rules {
        return items;
    }
    items
        .into_iter()
        .map(|mut item| {
            if let Some(obj) = item.as_object_mut() {
                obj.remove("ruleId");
                obj.remove("ruleName");
            }
            item
        })
        .collect()
}

/// Formats an epoch millisecond timestamp as RFC-3339 with millisecond precision.
pub fn iso_from_ms(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_string())
}

// ============================================================================
// #14429 — Shared Network Normalization, Pattern Matching & Naming Rules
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

/// Normalized `NetworkDeviceNamingRule` loaded from PostgreSQL.
#[derive(Debug, Clone)]
pub struct SavedNamingRule {
    pub id: Uuid,
    pub name: String,
    pub priority: i32,
    pub ip_match_target: Option<String>,
    pub discovered_name_pattern: Option<String>,
    pub mac_address_pattern: Option<String>,
    pub vendor_pattern: Option<String>,
    pub name_pattern: String,
    pub lookup_key: Option<String>,
    pub lookup_entries: HashMap<String, String>,
    pub site_ids: HashSet<Uuid>,
}

/// Candidate device or discovered host evaluated against saved naming rules.
#[derive(Debug, Clone, Default)]
pub struct NamingCandidate {
    pub key: String,
    pub current_name: String,
    pub discovered_name: String,
    pub hostname: String,
    pub ip_address: String,
    pub mac_address: Option<String>,
    pub vendor: Option<String>,
    pub model: Option<String>,
    pub serial_number: Option<String>,
    pub site_id: Option<Uuid>,
    pub site_name: Option<String>,
    pub site_code: Option<String>,
}

/// Outcome of evaluating saved naming rules on one candidate, matching
/// TypeScript `DeviceNamingOutcome` (`Packages/Common/Types/NetworkDevice/DeviceNaming.ts`).
#[derive(Debug, Clone)]
pub struct EvaluatedDeviceName {
    pub outcome: &'static str,
    pub proposed_name: Option<String>,
    pub rule_id: Option<String>,
    pub rule_name: Option<String>,
    pub missing_tokens: Vec<String>,
}

/// Loads enabled `NetworkDeviceNamingRule` rows (plus their site scopes) ordered by `priority ASC, createdAt ASC`.
pub async fn load_enabled_naming_rules(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<SavedNamingRule>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "priority", "ipMatchTarget", "discoveredNamePattern",
                  "macAddressPattern", "vendorPattern", "namePattern",
                  "lookupKey", "lookupEntries"
           FROM "NetworkDeviceNamingRule"
           WHERE "projectId" = $1
             AND "isEnabled" = TRUE
             AND "deletedAt" IS NULL
           ORDER BY "priority" ASC, "createdAt" ASC, "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;

    let mut site_map: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    if !rows.is_empty() {
        let rule_ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|r| r.try_get::<Uuid, _>("_id").ok())
            .collect();
        let site_rows = sqlx::query(
            r#"SELECT "networkDeviceNamingRuleId", "networkSiteId"
               FROM "NetworkDeviceNamingRuleSite"
               WHERE "networkDeviceNamingRuleId" = ANY($1)"#,
        )
        .bind(&rule_ids)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        for sr in site_rows {
            if let (Ok(rid), Ok(sid)) = (
                sr.try_get::<Uuid, _>("networkDeviceNamingRuleId"),
                sr.try_get::<Uuid, _>("networkSiteId"),
            ) {
                site_map.entry(rid).or_default().insert(sid);
            }
        }
    }

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("_id")?;
        let mut lookup_entries = HashMap::new();
        if let Ok(Some(val)) = row.try_get::<Option<Value>, _>("lookupEntries") {
            match val {
                Value::Object(map) => {
                    for (k, v) in map {
                        if let Some(s) = v.as_str() {
                            lookup_entries.insert(k.trim().to_ascii_lowercase(), s.to_string());
                        }
                    }
                }
                Value::Array(arr) => {
                    for item in arr {
                        if let (Some(k), Some(v)) = (
                            item.get("key")
                                .or_else(|| item.get("match"))
                                .and_then(Value::as_str),
                            item.get("value")
                                .or_else(|| item.get("name"))
                                .and_then(Value::as_str),
                        ) {
                            lookup_entries.insert(k.trim().to_ascii_lowercase(), v.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
        out.push(SavedNamingRule {
            id,
            name: row.try_get("name")?,
            priority: row.try_get("priority").unwrap_or(0),
            ip_match_target: row.try_get("ipMatchTarget").ok().flatten(),
            discovered_name_pattern: row.try_get("discoveredNamePattern").ok().flatten(),
            mac_address_pattern: row.try_get("macAddressPattern").ok().flatten(),
            vendor_pattern: row.try_get("vendorPattern").ok().flatten(),
            name_pattern: row.try_get("namePattern")?,
            lookup_key: row.try_get("lookupKey").ok().flatten(),
            lookup_entries,
            site_ids: site_map.remove(&id).unwrap_or_default(),
        });
    }
    Ok(out)
}

/// Evaluates saved naming rules against `candidate`, returning exact `DeviceNamingOutcome`
/// values (`Named`, `FollowsRules`, `NoMatchingRule`, `MissingValue`, `NameTaken`, `NameTooLong`).
pub fn evaluate_naming_rules_for_candidate(
    rules: &[SavedNamingRule],
    candidate: &NamingCandidate,
    taken_names: &HashSet<String>,
) -> EvaluatedDeviceName {
    let matched = rules.iter().find(|r| naming_rule_matches(r, candidate));
    let Some(rule) = matched else {
        return EvaluatedDeviceName {
            outcome: "NoMatchingRule",
            proposed_name: None,
            rule_id: None,
            rule_name: None,
            missing_tokens: Vec::new(),
        };
    };

    let (rendered, missing) = render_naming_pattern(rule, candidate);
    if !missing.is_empty() || rendered.trim().is_empty() {
        return EvaluatedDeviceName {
            outcome: "MissingValue",
            proposed_name: None,
            rule_id: Some(rule.id.to_string()),
            rule_name: Some(rule.name.clone()),
            missing_tokens: missing,
        };
    }

    let final_name = rendered.trim().to_string();
    if final_name.len() > MAX_NETWORK_DEVICE_NAME_LEN {
        return EvaluatedDeviceName {
            outcome: "NameTooLong",
            proposed_name: Some(final_name),
            rule_id: Some(rule.id.to_string()),
            rule_name: Some(rule.name.clone()),
            missing_tokens: Vec::new(),
        };
    }

    if !candidate.current_name.is_empty() && final_name == candidate.current_name {
        return EvaluatedDeviceName {
            outcome: "FollowsRules",
            proposed_name: Some(final_name),
            rule_id: Some(rule.id.to_string()),
            rule_name: Some(rule.name.clone()),
            missing_tokens: Vec::new(),
        };
    }

    if taken_names.contains(&final_name.to_ascii_lowercase()) {
        return EvaluatedDeviceName {
            outcome: "NameTaken",
            proposed_name: Some(final_name),
            rule_id: Some(rule.id.to_string()),
            rule_name: Some(rule.name.clone()),
            missing_tokens: Vec::new(),
        };
    }

    EvaluatedDeviceName {
        outcome: "Named",
        proposed_name: Some(final_name),
        rule_id: Some(rule.id.to_string()),
        rule_name: Some(rule.name.clone()),
        missing_tokens: Vec::new(),
    }
}

fn naming_rule_matches(rule: &SavedNamingRule, c: &NamingCandidate) -> bool {
    if !rule.site_ids.is_empty() && !c.site_id.is_some_and(|sid| rule.site_ids.contains(&sid)) {
        return false;
    }
    if let Some(target) = rule
        .ip_match_target
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !ip_matches_cidr(&c.ip_address, target)
            && !matches_network_pattern(&c.ip_address, target)
        {
            return false;
        }
    }
    if let Some(pat) = rule
        .discovered_name_pattern
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let hay = if !c.discovered_name.is_empty() {
            &c.discovered_name
        } else {
            &c.hostname
        };
        if !matches_network_pattern(hay, pat) {
            return false;
        }
    }
    if let Some(pat) = rule
        .mac_address_pattern
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let Some(mac) = c.mac_address.as_deref() else {
            return false;
        };
        if !matches_network_pattern(mac, pat) {
            return false;
        }
    }
    if let Some(pat) = rule
        .vendor_pattern
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let Some(vendor) = c.vendor.as_deref() else {
            return false;
        };
        if !matches_network_pattern(vendor, pat) {
            return false;
        }
    }
    true
}

fn render_naming_pattern(rule: &SavedNamingRule, c: &NamingCandidate) -> (String, Vec<String>) {
    let mut out = String::new();
    let mut missing = Vec::new();
    let mut rest = rule.name_pattern.as_str();

    let ip_octets: Vec<&str> = c.ip_address.split('.').collect();
    let short_host = c
        .discovered_name
        .split('.')
        .next()
        .filter(|s| !s.is_empty())
        .or_else(|| c.hostname.split('.').next())
        .unwrap_or("");
    let mac_compact: String = c
        .mac_address
        .as_deref()
        .unwrap_or("")
        .chars()
        .filter(char::is_ascii_hexdigit)
        .collect();
    let lookup_val = rule.lookup_key.as_deref().and_then(|lk| {
        let key_val = match lk {
            "ip" | "ipAddress" => Some(c.ip_address.as_str()),
            "mac" | "macAddress" => c.mac_address.as_deref(),
            "hostname" | "discoveredName" => Some(c.discovered_name.as_str()),
            "vendor" => c.vendor.as_deref(),
            "siteCode" => c.site_code.as_deref(),
            "siteName" => c.site_name.as_deref(),
            _ => None,
        }?;
        rule.lookup_entries
            .get(&key_val.trim().to_ascii_lowercase())
            .map(String::as_str)
    });

    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        let is_double = after_open.starts_with('{');
        let token_start = if is_double {
            &after_open[1..]
        } else {
            after_open
        };
        let close_delim = if is_double { "}}" } else { "}" };
        let Some(close) = token_start.find(close_delim) else {
            out.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let token = token_start[..close].trim();
        let val: Option<String> =
            match token {
                "discoveredName" | "sysName" => (!c.discovered_name.is_empty())
                    .then(|| c.discovered_name.clone())
                    .or_else(|| (!c.hostname.is_empty()).then(|| c.hostname.clone())),
                "hostname" | "host" => (!c.hostname.is_empty())
                    .then(|| c.hostname.clone())
                    .or_else(|| (!c.discovered_name.is_empty()).then(|| c.discovered_name.clone())),
                "shortName" | "shortHostname" => {
                    (!short_host.is_empty()).then(|| short_host.to_string())
                }
                "ip" | "ipAddress" => (!c.ip_address.is_empty()).then(|| c.ip_address.clone()),
                "octet1" => ip_octets.first().map(|s| (*s).to_string()),
                "octet2" => ip_octets.get(1).map(|s| (*s).to_string()),
                "octet3" => ip_octets.get(2).map(|s| (*s).to_string()),
                "octet4" => ip_octets.get(3).map(|s| (*s).to_string()),
                "mac" | "macAddress" => c.mac_address.clone().filter(|s| !s.is_empty()),
                "macLast4" => (mac_compact.len() >= 4)
                    .then(|| mac_compact[mac_compact.len() - 4..].to_string()),
                "macLast6" => (mac_compact.len() >= 6)
                    .then(|| mac_compact[mac_compact.len() - 6..].to_string()),
                "vendor" => c.vendor.clone().filter(|s| !s.is_empty()),
                "model" | "deviceModel" => c.model.clone().filter(|s| !s.is_empty()),
                "serial" | "serialNumber" => c.serial_number.clone().filter(|s| !s.is_empty()),
                "site" | "siteName" => c.site_name.clone().filter(|s| !s.is_empty()),
                "siteCode" => c.site_code.clone().filter(|s| !s.is_empty()),
                "lookup" | "mapped" => lookup_val.map(str::to_string),
                _ => None,
            };
        match val {
            Some(v) => out.push_str(&v),
            None => missing.push(token.to_string()),
        }
        rest = &token_start[close + close_delim.len()..];
    }
    out.push_str(rest);
    (out, missing)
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

/// Summary of reconciling one `NetworkAlertPolicy`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PolicySyncResult {
    pub covered_devices: usize,
    pub monitors_created: usize,
    pub monitors_adopted: usize,
    pub monitors_updated: usize,
    pub monitors_deleted: usize,
    pub error: Option<String>,
}

/// Reconciles one `NetworkAlertPolicy` against its project's devices (`#14429`):
/// - Computes exact matching provisionable devices (not archived, not monitor-backed, with probe).
/// - Adopts existing unowned `(autoProvisionedNetworkDeviceId, monitorTemplateId)` monitors.
/// - Creates monitors from the policy's `MonitorTemplate` for newly matched devices.
/// - Pauses monitors when policy is disabled, or deletes policy-owned monitors for devices
///   that no longer match the policy's scope.
/// - Stamps exact `coveredDeviceCount`, `lastSyncAt`, and `lastSyncError`.
pub async fn sync_network_alert_policy(
    pool: &PgPool,
    policy_id: Uuid,
) -> Result<PolicySyncResult, DbError> {
    let policy_row = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "isEnabled", "monitorTemplateId", "scope"
           FROM "NetworkAlertPolicy"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(policy_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let Some(policy) = policy_row else {
        return Ok(PolicySyncResult::default());
    };

    let project_id: Uuid = policy
        .try_get("projectId")
        .map_err(|e| DbError::Database(e.to_string()))?;
    let policy_name: String = policy.try_get("name").unwrap_or_default();
    let is_enabled: bool = policy.try_get("isEnabled").unwrap_or(true);
    let template_id: Option<Uuid> = policy.try_get("monitorTemplateId").ok().flatten();
    let scope_val: Option<Value> = policy.try_get("scope").ok().flatten();
    let scope = NormalizedAlertPolicyScope::from_json(scope_val.as_ref());

    let Some(template_id) = template_id else {
        let msg = "Policy has no monitor template configured.".to_string();
        stamp_policy_sync(pool, policy_id, 0, Some(&msg)).await;
        return Ok(PolicySyncResult {
            error: Some(msg),
            ..PolicySyncResult::default()
        });
    };

    let template_row = sqlx::query(
        r#"SELECT "_id", "templateName", "monitorType", "monitorSteps", "monitoringInterval",
                  "minimumProbeAgreement"
           FROM "MonitorTemplate"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(template_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let Some(tpl) = template_row else {
        let msg = "Referenced monitor template no longer exists in this project.".to_string();
        stamp_policy_sync(pool, policy_id, 0, Some(&msg)).await;
        return Ok(PolicySyncResult {
            error: Some(msg),
            ..PolicySyncResult::default()
        });
    };

    let tpl_name: String = tpl.try_get("templateName").unwrap_or_default();
    let tpl_type: String = tpl
        .try_get("monitorType")
        .unwrap_or_else(|_| "Network Device".to_string());
    let tpl_steps: Option<Value> = tpl.try_get("monitorSteps").ok().flatten();
    let tpl_interval: String = tpl
        .try_get::<Option<String>, _>("monitoringInterval")
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "*/5 * * * *".to_string());
    let tpl_min_agreement: Option<i32> = tpl.try_get("minimumProbeAgreement").ok().flatten();

    // Load provisionable devices and their labels.
    let device_rows = sqlx::query(
        r#"SELECT "_id", "name", "hostname", "siteId", "networkDeviceRoleId", "probeId",
                  COALESCE("monitoringMethod", 'Probe') AS "monitoringMethod"
           FROM "NetworkDevice"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND COALESCE("isArchived", FALSE) = FALSE"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let label_rows = sqlx::query(
        r#"SELECT "networkDeviceId", "labelId"
           FROM "NetworkDeviceLabel"
           WHERE "networkDeviceId" IN (
               SELECT "_id" FROM "NetworkDevice"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut labels_by_device: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    for lr in label_rows {
        if let (Ok(did), Ok(lid)) = (
            lr.try_get::<Uuid, _>("networkDeviceId"),
            lr.try_get::<Uuid, _>("labelId"),
        ) {
            labels_by_device.entry(did).or_default().insert(lid);
        }
    }

    struct MatchedDevice {
        id: Uuid,
        name: String,
        hostname: String,
        probe_id: Uuid,
    }

    let mut matched: Vec<MatchedDevice> = Vec::new();
    let mut matched_ids: HashSet<Uuid> = HashSet::new();
    for dr in device_rows {
        let Ok(did) = dr.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let method: String = dr
            .try_get("monitoringMethod")
            .unwrap_or_else(|_| "Probe".to_string());
        if method.eq_ignore_ascii_case("Monitor") {
            continue;
        }
        let probe_id: Option<Uuid> = dr.try_get("probeId").ok().flatten();
        let Some(probe_id) = probe_id else {
            continue;
        };
        let site_id: Option<Uuid> = dr.try_get("siteId").ok().flatten();
        let role_id: Option<Uuid> = dr.try_get("networkDeviceRoleId").ok().flatten();
        let empty = HashSet::new();
        let dev_labels = labels_by_device.get(&did).unwrap_or(&empty);
        if scope.matches_device(site_id, role_id, dev_labels) {
            matched_ids.insert(did);
            matched.push(MatchedDevice {
                id: did,
                name: dr.try_get("name").unwrap_or_default(),
                hostname: dr.try_get("hostname").unwrap_or_default(),
                probe_id,
            });
        }
    }

    // Existing monitors owned by this policy.
    let owned_rows = sqlx::query(
        r#"SELECT "_id", "autoProvisionedNetworkDeviceId", "disableActiveMonitoring"
           FROM "Monitor"
           WHERE "projectId" = $1
             AND "networkAlertPolicyId" = $2
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(policy_id)
    .fetch_all(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let mut owned_by_device: HashMap<Uuid, (Uuid, bool)> = HashMap::new();
    let mut result = PolicySyncResult {
        covered_devices: matched.len(),
        ..PolicySyncResult::default()
    };

    for row in owned_rows {
        let Ok(mid) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let dev_id: Option<Uuid> = row.try_get("autoProvisionedNetworkDeviceId").ok().flatten();
        let disabled: bool = row.try_get("disableActiveMonitoring").unwrap_or(false);
        if let Some(did) = dev_id {
            if !matched_ids.contains(&did) {
                // Scope shrank away from this device — soft-delete policy-owned monitor.
                let _ = sqlx::query(
                    r#"UPDATE "Monitor"
                       SET "deletedAt" = NOW(), "updatedAt" = NOW()
                       WHERE "_id" = $1 AND "networkAlertPolicyId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(mid)
                .bind(policy_id)
                .execute(pool)
                .await;
                result.monitors_deleted += 1;
            } else {
                owned_by_device.insert(did, (mid, disabled));
            }
        }
    }

    if !is_enabled {
        // Policy paused — pause all monitors owned by this policy.
        for &(mid, disabled) in owned_by_device.values() {
            if !disabled {
                let _ = sqlx::query(
                    r#"UPDATE "Monitor"
                       SET "disableActiveMonitoring" = TRUE, "updatedAt" = NOW()
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(mid)
                .execute(pool)
                .await;
                result.monitors_updated += 1;
            }
        }
        stamp_policy_sync(pool, policy_id, matched.len(), None).await;
        return Ok(result);
    }

    let default_status_id = load_default_operational_status_id(pool, project_id).await;

    for dev in &matched {
        if let Some(&(mid, disabled)) = owned_by_device.get(&dev.id) {
            if disabled {
                let _ = sqlx::query(
                    r#"UPDATE "Monitor"
                       SET "disableActiveMonitoring" = FALSE, "updatedAt" = NOW()
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(mid)
                .execute(pool)
                .await;
                result.monitors_updated += 1;
            }
            continue;
        }

        // Check if an unowned (device, template) monitor exists and adopt it.
        let unowned: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Monitor"
               WHERE "projectId" = $1
                 AND "autoProvisionedNetworkDeviceId" = $2
                 AND "monitorTemplateId" = $3
                 AND "networkAlertPolicyId" IS NULL
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(dev.id)
        .bind(template_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();

        if let Some(existing_mid) = unowned {
            let _ = sqlx::query(
                r#"UPDATE "Monitor"
                   SET "networkAlertPolicyId" = $2,
                       "disableActiveMonitoring" = FALSE,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(existing_mid)
            .bind(policy_id)
            .execute(pool)
            .await;
            result.monitors_adopted += 1;
            continue;
        }

        if result.monitors_created >= MAX_MONITORS_PER_POLICY_SYNC {
            break;
        }

        let monitor_name = format_policy_monitor_name(&dev.name, &tpl_name, &policy_name);
        let monitor_steps =
            customize_steps_for_device(tpl_steps.as_ref(), &tpl_type, &dev.hostname);
        if create_device_monitor_row(
            pool,
            CreateDeviceMonitorParams {
                project_id,
                device_id: dev.id,
                probe_id: Some(dev.probe_id),
                name: &monitor_name,
                monitor_type: &tpl_type,
                monitor_steps: monitor_steps.as_ref(),
                monitoring_interval: &tpl_interval,
                minimum_probe_agreement: tpl_min_agreement,
                default_status_id,
                template_id: Some(template_id),
                policy_id: Some(policy_id),
            },
        )
        .await
        .is_ok()
        {
            result.monitors_created += 1;
        }
    }

    stamp_policy_sync(pool, policy_id, matched.len(), None).await;
    Ok(result)
}

async fn stamp_policy_sync(
    pool: &PgPool,
    policy_id: Uuid,
    covered_count: usize,
    error: Option<&str>,
) {
    let err_truncated: Option<String> = error.map(|e| e.chars().take(500).collect());
    let _ = sqlx::query(
        r#"UPDATE "NetworkAlertPolicy"
           SET "coveredDeviceCount" = $2,
               "lastSyncAt" = NOW(),
               "lastSyncError" = $3,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(policy_id)
    .bind(i32::try_from(covered_count).unwrap_or(i32::MAX))
    .bind(&err_truncated)
    .execute(pool)
    .await;
}

/// Reconciles every active `NetworkAlertPolicy` across all projects (for
/// `NetworkAlertPolicy:ReconcilePolicies`, `#14429`).
pub async fn reconcile_network_alert_policies(pool: &PgPool) -> Result<u64, DbError> {
    let policy_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "NetworkAlertPolicy"
           WHERE "deletedAt" IS NULL
           ORDER BY "lastSyncAt" ASC NULLS FIRST, "createdAt" ASC
           LIMIT 500"#,
    )
    .fetch_all(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let mut count = 0u64;
    for pid in policy_ids {
        if let Err(err) = sync_network_alert_policy(pool, pid).await {
            tracing::warn!(policy_id = %pid, error = %err, "failed reconciling NetworkAlertPolicy");
        } else {
            count += 1;
        }
    }
    Ok(count)
}

/// Reconciles all `NetworkAlertPolicy` rows in `project_id` after a device changes.
pub async fn reconcile_project_alert_policies(pool: &PgPool, project_id: Uuid) {
    let policy_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "NetworkAlertPolicy"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    for pid in policy_ids {
        if let Err(err) = sync_network_alert_policy(pool, pid).await {
            tracing::warn!(
                project_id = %project_id,
                policy_id = %pid,
                error = %err,
                "failed reconciling project NetworkAlertPolicy after device change"
            );
        }
    }
}

/// Soft-deletes all monitors owned by `policy_id`.
pub async fn delete_monitors_owned_by_policy(pool: &PgPool, policy_id: Uuid) -> u64 {
    sqlx::query(
        r#"UPDATE "Monitor"
           SET "deletedAt" = NOW(), "updatedAt" = NOW()
           WHERE "networkAlertPolicyId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(policy_id)
    .execute(pool)
    .await
    .map(|r| r.rows_affected())
    .unwrap_or(0)
}

struct CreateDeviceMonitorParams<'a> {
    project_id: Uuid,
    device_id: Uuid,
    probe_id: Option<Uuid>,
    name: &'a str,
    monitor_type: &'a str,
    monitor_steps: Option<&'a Value>,
    monitoring_interval: &'a str,
    minimum_probe_agreement: Option<i32>,
    default_status_id: Option<Uuid>,
    template_id: Option<Uuid>,
    policy_id: Option<Uuid>,
}

async fn create_device_monitor_row(
    pool: &PgPool,
    params: CreateDeviceMonitorParams<'_>,
) -> Result<Uuid, sqlx::Error> {
    let monitor_id = Uuid::new_v4();
    let slug = format!(
        "{}-{}",
        slugify_short(params.name),
        &monitor_id.to_string()[..8]
    );
    let truncated_name: String = params.name.chars().take(100).collect();

    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "projectId", "name", "slug", "monitorType",
               "monitorSteps", "monitoringInterval", "minimumProbeAgreement",
               "currentMonitorStatusId", "networkDeviceId", "autoProvisionedNetworkDeviceId",
               "monitorTemplateId", "networkAlertPolicyId",
               "disableActiveMonitoring", "isArchived",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, $2, $3, $4, $5,
               $6, $7, $8,
               $9, $10, $10,
               $11, $12,
               FALSE, FALSE,
               1, 'System', NOW(), NOW()
           )"#,
    )
    .bind(monitor_id)
    .bind(params.project_id)
    .bind(&truncated_name)
    .bind(&slug)
    .bind(params.monitor_type)
    .bind(params.monitor_steps)
    .bind(params.monitoring_interval)
    .bind(params.minimum_probe_agreement)
    .bind(params.default_status_id)
    .bind(params.device_id)
    .bind(params.template_id)
    .bind(params.policy_id)
    .execute(pool)
    .await?;

    // Link MonitorNetworkDevice row as well.
    let _ = sqlx::query(
        r#"INSERT INTO "MonitorNetworkDevice" (
               "_id", "projectId", "monitorId", "networkDeviceId",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, 1, 'System', NOW(), NOW())
           ON CONFLICT DO NOTHING"#,
    )
    .bind(Uuid::new_v4())
    .bind(params.project_id)
    .bind(monitor_id)
    .bind(params.device_id)
    .execute(pool)
    .await;

    // Seed initial MonitorStatusTimeline row when operational status exists.
    if let Some(status_id) = params.default_status_id {
        let _ = sqlx::query(
            r#"INSERT INTO "MonitorStatusTimeline" (
                   "_id", "projectId", "monitorId", "monitorStatusId",
                   "startsAt", "isOwnerNotified",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, NOW(), TRUE, 1, 'System', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(params.project_id)
        .bind(monitor_id)
        .bind(status_id)
        .execute(pool)
        .await;
    }

    // Attach MonitorProbe if the device has a probe and this monitor type is probed.
    if let Some(probe_id) = params.probe_id {
        let _ = sqlx::query(
            r#"INSERT INTO "MonitorProbe" (
                   "_id", "projectId", "monitorId", "probeId", "isEnabled",
                   "nextPingAt", "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, TRUE, NOW(), 1, 'System', NOW(), NOW())
               ON CONFLICT DO NOTHING"#,
        )
        .bind(Uuid::new_v4())
        .bind(params.project_id)
        .bind(monitor_id)
        .bind(probe_id)
        .execute(pool)
        .await;
    }

    Ok(monitor_id)
}

fn format_policy_monitor_name(device_name: &str, tpl_name: &str, policy_name: &str) -> String {
    let suffix = if !tpl_name.trim().is_empty() {
        tpl_name.trim()
    } else {
        policy_name.trim()
    };
    if suffix.is_empty() {
        device_name.to_string()
    } else {
        format!("{device_name} — {suffix}")
    }
}

fn slugify_short(name: &str) -> String {
    let mut s = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            s.push(ch.to_ascii_lowercase());
        } else if !s.ends_with('-') && !s.is_empty() {
            s.push('-');
        }
        if s.len() >= 60 {
            break;
        }
    }
    let trimmed = s.trim_matches('-');
    if trimmed.is_empty() {
        "device".to_string()
    } else {
        trimmed.to_string()
    }
}

fn customize_steps_for_device(
    template_steps: Option<&Value>,
    monitor_type: &str,
    device_address: &str,
) -> Option<Value> {
    let mut steps = template_steps?.clone();
    let addr = device_address.trim();
    if addr.is_empty() {
        return Some(steps);
    }
    let Some(arr) = steps
        .pointer_mut("/value/monitorStepsInstanceArray")
        .and_then(Value::as_array_mut)
    else {
        return Some(steps);
    };
    for step_wrap in arr {
        let Some(step) = step_wrap.get_mut("value").and_then(Value::as_object_mut) else {
            continue;
        };
        if is_device_address_monitor_type(monitor_type) {
            let dest_type = if addr.parse::<IpAddr>().is_ok() {
                "IP"
            } else {
                "Hostname"
            };
            step.insert(
                "monitorDestination".to_string(),
                json!({ "_type": dest_type, "value": addr }),
            );
        } else if is_device_url_monitor_type(monitor_type) {
            if let Some(existing_url) = step
                .get("monitorDestination")
                .and_then(|d| {
                    d.get("value")
                        .and_then(Value::as_str)
                        .or_else(|| d.as_str())
                })
                .and_then(|s| url::Url::parse(s).ok())
            {
                let mut replaced = existing_url;
                let host_str = if addr.contains(':') && !addr.starts_with('[') {
                    format!("[{addr}]")
                } else {
                    addr.to_string()
                };
                if replaced.set_host(Some(&host_str)).is_ok() {
                    step.insert(
                        "monitorDestination".to_string(),
                        json!({ "_type": "URL", "value": replaced.as_str() }),
                    );
                }
            }
        }
    }
    Some(steps)
}

async fn load_default_operational_status_id(pool: &PgPool, project_id: Uuid) -> Option<Uuid> {
    sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "_id" FROM "MonitorStatus"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY COALESCE("isOperationalState", FALSE) DESC, "priority" ASC NULLS LAST, "_id" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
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

    for sid in distinct_sites {
        if let Err(err) = recompute_network_site_rollup(pool, project_id, sid).await {
            tracing::warn!(
                project_id = %project_id,
                site_id = %sid,
                error = %err,
                "failed recomputing NetworkSite status rollup"
            );
        }
    }
}

/// Recomputes rolled-up status for `site_id` (and walks up its `parentSiteId` chain),
/// updating `currentMonitorStatusId`, `lastRollupAt`, `nextRollupDueAt` (never NULL),
/// `NetworkSiteStatusTimeline`, and opening/resolving unhealthy site alerts (`#14429`).
pub async fn recompute_network_site_rollup(
    pool: &PgPool,
    project_id: Uuid,
    site_id: Uuid,
) -> Result<Option<Uuid>, DbError> {
    let mut current_site = Some(site_id);
    let mut visited = HashSet::new();
    let mut first_status: Option<Uuid> = None;

    while let Some(sid) = current_site {
        if !visited.insert(sid) || visited.len() > (MAX_NETWORK_SITE_DEPTH as usize + 2) {
            break;
        }
        let site_row = sqlx::query(
            r#"SELECT "_id", "name", "parentSiteId", "currentMonitorStatusId",
                      COALESCE("healthRollupPolicy", 'WorstStatus') AS "healthRollupPolicy",
                      COALESCE("offlineThresholdPercent", 50) AS "offlineThresholdPercent",
                      COALESCE("shouldAlertWhenUnhealthy", FALSE) AS "shouldAlertWhenUnhealthy",
                      "alertSeverityId", "currentActiveAlertId"
               FROM "NetworkSite"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(sid)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        let Some(sr) = site_row else {
            break;
        };

        let site_name: String = sr.try_get("name").unwrap_or_default();
        let parent_site_id: Option<Uuid> = sr.try_get("parentSiteId").ok().flatten();
        let prev_status_id: Option<Uuid> = sr.try_get("currentMonitorStatusId").ok().flatten();
        let policy: String = sr
            .try_get("healthRollupPolicy")
            .unwrap_or_else(|_| "WorstStatus".to_string());
        let offline_threshold: i32 = sr.try_get("offlineThresholdPercent").unwrap_or(50);
        let should_alert: bool = sr.try_get("shouldAlertWhenUnhealthy").unwrap_or(false);
        let alert_severity_id: Option<Uuid> = sr.try_get("alertSeverityId").ok().flatten();
        let active_alert_id: Option<Uuid> = sr.try_get("currentActiveAlertId").ok().flatten();

        // Gather status IDs from direct active devices + direct child sites.
        let device_statuses: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "currentMonitorStatusId"
               FROM "NetworkDevice"
               WHERE "projectId" = $1
                 AND "siteId" = $2
                 AND "deletedAt" IS NULL
                 AND COALESCE("isArchived", FALSE) = FALSE
                 AND "currentMonitorStatusId" IS NOT NULL"#,
        )
        .bind(project_id)
        .bind(sid)
        .fetch_all(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        let child_statuses: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "currentMonitorStatusId"
               FROM "NetworkSite"
               WHERE "projectId" = $1
                 AND "parentSiteId" = $2
                 AND "deletedAt" IS NULL
                 AND "currentMonitorStatusId" IS NOT NULL"#,
        )
        .bind(project_id)
        .bind(sid)
        .fetch_all(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        let mut all_member_statuses = device_statuses;
        all_member_statuses.extend(child_statuses);

        // Load project MonitorStatus metadata (priority + isOperationalState + name).
        let status_meta = sqlx::query(
            r#"SELECT "_id", "name", COALESCE("priority", 0) AS "priority",
                      COALESCE("isOperationalState", FALSE) AS "isOperationalState"
               FROM "MonitorStatus"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        let mut meta_by_id: HashMap<Uuid, (String, i32, bool)> = HashMap::new();
        let mut operational_id: Option<Uuid> = None;
        for row in status_meta {
            if let Ok(id) = row.try_get::<Uuid, _>("_id") {
                let name: String = row.try_get("name").unwrap_or_default();
                let prio: i32 = row.try_get("priority").unwrap_or(0);
                let is_op: bool = row.try_get("isOperationalState").unwrap_or(false);
                if is_op && operational_id.is_none() {
                    operational_id = Some(id);
                }
                meta_by_id.insert(id, (name, prio, is_op));
            }
        }

        let computed_status: Option<Uuid> = if all_member_statuses.is_empty() {
            None
        } else if policy.eq_ignore_ascii_case("ThresholdPercent") {
            let total = all_member_statuses.len();
            let unhealthy: Vec<Uuid> = all_member_statuses
                .iter()
                .copied()
                .filter(|id| !meta_by_id.get(id).is_some_and(|(_, _, is_op)| *is_op))
                .collect();
            let pct = (unhealthy.len() * 100) / total;
            if pct >= usize::try_from(offline_threshold.max(1)).unwrap_or(50) {
                pick_worst_status(&unhealthy, &meta_by_id)
            } else {
                operational_id.or_else(|| pick_worst_status(&all_member_statuses, &meta_by_id))
            }
        } else {
            pick_worst_status(&all_member_statuses, &meta_by_id)
        };

        if sid == site_id {
            first_status = computed_status;
        }

        // Update NetworkSite (nextRollupDueAt is NOT NULL!).
        sqlx::query(
            r#"UPDATE "NetworkSite"
               SET "currentMonitorStatusId" = $2,
                   "lastRollupAt" = NOW(),
                   "nextRollupDueAt" = NOW() + INTERVAL '5 minutes',
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(sid)
        .bind(computed_status)
        .execute(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        // Append NetworkSiteStatusTimeline if status changed.
        if computed_status != prev_status_id {
            if let Some(new_st) = computed_status {
                let _ = sqlx::query(
                    r#"UPDATE "NetworkSiteStatusTimeline"
                       SET "endsAt" = NOW(), "updatedAt" = NOW()
                       WHERE "siteId" = $1 AND "endsAt" IS NULL AND "deletedAt" IS NULL"#,
                )
                .bind(sid)
                .execute(pool)
                .await;
                let _ = sqlx::query(
                    r#"INSERT INTO "NetworkSiteStatusTimeline" (
                           "_id", "projectId", "siteId", "monitorStatusId",
                           "startsAt", "version", "createdByActorType", "createdAt", "updatedAt"
                       ) VALUES ($1, $2, $3, $4, NOW(), 1, 'System', NOW(), NOW())"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(sid)
                .bind(new_st)
                .execute(pool)
                .await;
            }
        }

        // Unhealthy site alert management (`shouldAlertWhenUnhealthy`).
        if should_alert {
            let status_info = computed_status.and_then(|id| meta_by_id.get(&id));
            let is_unhealthy = status_info.is_some_and(|(_, _, is_op)| !*is_op);
            if is_unhealthy && active_alert_id.is_none() {
                let status_label = status_info
                    .map(|(n, _, _)| n.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Unhealthy");
                if let Ok(Some(alert_id)) = open_network_site_alert(
                    pool,
                    project_id,
                    sid,
                    &site_name,
                    status_label,
                    alert_severity_id,
                )
                .await
                {
                    let _ = sqlx::query(
                        r#"UPDATE "NetworkSite"
                           SET "currentActiveAlertId" = $2, "updatedAt" = NOW()
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(sid)
                    .bind(alert_id)
                    .execute(pool)
                    .await;
                }
            } else if !is_unhealthy {
                if let Some(alert_id) = active_alert_id {
                    resolve_network_site_alert(pool, project_id, alert_id, &site_name).await;
                    let _ = sqlx::query(
                        r#"UPDATE "NetworkSite"
                           SET "currentActiveAlertId" = NULL, "updatedAt" = NOW()
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(sid)
                    .execute(pool)
                    .await;
                }
            }
        }

        current_site = parent_site_id;
    }

    Ok(first_status)
}

fn pick_worst_status(
    candidates: &[Uuid],
    meta: &HashMap<Uuid, (String, i32, bool)>,
) -> Option<Uuid> {
    candidates.iter().copied().max_by_key(|id| {
        let (_, prio, is_op) = meta
            .get(id)
            .cloned()
            .unwrap_or_else(|| (String::new(), 0, true));
        // Non-operational always ranks worse than operational; then higher priority wins.
        (!is_op, prio)
    })
}

async fn open_network_site_alert(
    pool: &PgPool,
    project_id: Uuid,
    site_id: Uuid,
    site_name: &str,
    status_label: &str,
    preferred_severity: Option<Uuid>,
) -> Result<Option<Uuid>, sqlx::Error> {
    let created_state: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "AlertState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY COALESCE("isCreatedState", FALSE) DESC, "order" ASC NULLS LAST, "_id" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let Some(state_id) = created_state else {
        return Ok(None);
    };

    let severity_id = match preferred_severity {
        Some(sid) => Some(sid),
        None => {
            sqlx::query_scalar::<_, Uuid>(
                r#"SELECT "_id" FROM "AlertSeverity"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isArchived", FALSE) = FALSE
                   ORDER BY "order" ASC NULLS LAST, "_id" ASC
                   LIMIT 1"#,
            )
            .bind(project_id)
            .fetch_optional(pool)
            .await?
        }
    };
    let Some(sev_id) = severity_id else {
        return Ok(None);
    };

    let next_num: i32 = sqlx::query_scalar(
        r#"SELECT COALESCE(MAX("alertNumber"), 0) + 1 FROM "Alert" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .unwrap_or(1);

    let alert_id = Uuid::new_v4();
    let title = format!("Network site {site_name} is {status_label}");
    let root_cause = format!(
        "Rolled-up status of network site \"{site_name}\" ({site_id}) changed to {status_label}."
    );
    sqlx::query(
        r#"INSERT INTO "Alert" (
               "_id", "projectId", "title", "description", "rootCause",
               "currentAlertStateId", "alertSeverityId", "alertNumber",
               "alertNumberWithPrefix", "isCreatedAutomatically",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, $2, $3, $4, $4,
               $5, $6, $7,
               $8, TRUE,
               1, 'System', NOW(), NOW()
           )"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(&title)
    .bind(&root_cause)
    .bind(state_id)
    .bind(sev_id)
    .bind(next_num)
    .bind(format!("#{next_num}"))
    .execute(pool)
    .await?;

    let _ = sqlx::query(
        r#"INSERT INTO "AlertStateTimeline" (
               "_id", "projectId", "alertId", "alertStateId", "rootCause",
               "startsAt", "isOwnerNotified",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, $5, NOW(), FALSE, 1, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(alert_id)
    .bind(state_id)
    .bind(&root_cause)
    .execute(pool)
    .await;

    Ok(Some(alert_id))
}

async fn resolve_network_site_alert(
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
    site_name: &str,
) {
    let resolved_state: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "AlertState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isResolvedState", FALSE) = TRUE
           ORDER BY "order" ASC NULLS LAST, "_id" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let Some(res_state) = resolved_state else {
        return;
    };
    let root_cause = format!("Network site \"{site_name}\" recovered to an operational status.");
    let updated = sqlx::query(
        r#"UPDATE "Alert"
           SET "currentAlertStateId" = $2, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "projectId" = $3 AND "deletedAt" IS NULL
             AND "currentAlertStateId" IS DISTINCT FROM $2"#,
    )
    .bind(alert_id)
    .bind(res_state)
    .bind(project_id)
    .execute(pool)
    .await;

    if updated.is_ok_and(|r| r.rows_affected() > 0) {
        let _ = sqlx::query(
            r#"UPDATE "AlertStateTimeline"
               SET "endsAt" = NOW(), "updatedAt" = NOW()
               WHERE "alertId" = $1 AND "endsAt" IS NULL AND "deletedAt" IS NULL"#,
        )
        .bind(alert_id)
        .execute(pool)
        .await;
        let _ = sqlx::query(
            r#"INSERT INTO "AlertStateTimeline" (
                   "_id", "projectId", "alertId", "alertStateId", "rootCause",
                   "startsAt", "isOwnerNotified",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, $5, NOW(), FALSE, 1, 'System', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(alert_id)
        .bind(res_state)
        .bind(&root_cause)
        .execute(pool)
        .await;
    }
}

/// Recomputes all `NetworkSite` rows whose `nextRollupDueAt <= NOW()`, leaf-first
/// (`depth DESC NULLS LAST`) so parent sites see fresh child statuses (`#14429`).
pub async fn recompute_due_network_site_rollups(pool: &PgPool) -> Result<u64, DbError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId"
           FROM "NetworkSite"
           WHERE "deletedAt" IS NULL
             AND "nextRollupDueAt" <= NOW()
           ORDER BY "depth" DESC NULLS LAST, "nextRollupDueAt" ASC
           LIMIT 500"#,
    )
    .fetch_all(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let mut count = 0u64;
    for r in rows {
        if let (Ok(sid), Ok(pid)) = (
            r.try_get::<Uuid, _>("_id"),
            r.try_get::<Uuid, _>("projectId"),
        ) {
            if recompute_network_site_rollup(pool, pid, sid).await.is_ok() {
                count += 1;
            }
        }
    }
    Ok(count)
}

// ============================================================================
// #14429 — Discovery Scan Requeue, Auto-Import & Discovery Import Runner
// ============================================================================

/// Rescues stuck `Running` discovery scans (>30 min without completion) and
/// requeues due recurring discovery scans (`status = 'Pending'`, `#14429`).
pub async fn requeue_recurring_discovery_scans(pool: &PgPool) -> Result<u64, DbError> {
    let timed_out = sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryScan"
           SET "status" = 'Failed',
               "statusMessage" = 'Discovery scan timed out after 30 minutes without a probe response.',
               "completedAt" = NOW(),
               "nextScanAt" = CASE
                   WHEN "isRecurring" = TRUE THEN NOW() + make_interval(mins => GREATEST(COALESCE("rescanIntervalInMinutes", 60), 5))
                   ELSE "nextScanAt"
               END,
               "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND "status" = 'Running'
             AND "startedAt" IS NOT NULL
             AND "startedAt" < NOW() - INTERVAL '30 minutes'"#,
    )
    .execute(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let requeued = sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryScan"
           SET "status" = 'Pending',
               "statusMessage" = NULL,
               "startedAt" = NULL,
               "completedAt" = NULL,
               "nextScanAt" = NOW() + make_interval(mins => GREATEST(COALESCE("rescanIntervalInMinutes", 60), 5)),
               "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND "isRecurring" = TRUE
             AND "status" IN ('Completed', 'Failed')
             AND "nextScanAt" IS NOT NULL
             AND "nextScanAt" <= NOW()"#,
    )
    .execute(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    Ok(timed_out.rows_affected() + requeued.rows_affected())
}

/// Executes one `NetworkDeviceDiscoveryImport` job (`Queued` -> `Running` -> `Completed`/`Failed`),
/// creating `NetworkDevice` rows (applying enabled naming rules) and optional `Monitor` rows
/// from the chosen `MonitorTemplate`, returning the `DiscoveryImportView` JSON (`#14429`).
pub async fn run_discovery_import_job(pool: &PgPool, import_id: Uuid) -> Result<Value, DbError> {
    let claimed = sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryImport"
           SET "status" = 'Running',
               "startedAt" = COALESCE("startedAt", NOW()),
               "updatedAt" = NOW()
           WHERE "_id" = $1
             AND "status" = 'Queued'
             AND "deletedAt" IS NULL
           RETURNING "_id", "projectId", "networkDeviceDiscoveryScanId", "settings",
                     "hosts", "results", "progress", "monitorTemplateName", "retryOfImportId",
                     "resumeCount", "createdAt", "startedAt""#,
    )
    .bind(import_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let Some(row) = claimed else {
        // Already running/completed — return current view.
        return load_discovery_import_view(pool, import_id)
            .await?
            .ok_or_else(|| DbError::NotFound("Discovery import not found.".to_string()));
    };

    let project_id: Uuid = row
        .try_get("projectId")
        .map_err(|e| DbError::Database(e.to_string()))?;
    let scan_id: Option<Uuid> = row.try_get("networkDeviceDiscoveryScanId").ok().flatten();
    let settings: Value = row.try_get("settings").unwrap_or_else(|_| json!({}));
    let hosts: Vec<Value> = row
        .try_get::<Value, _>("hosts")
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();

    let source = settings
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or(if scan_id.is_some() {
            "scan"
        } else {
            "discovered-devices"
        });
    let alerting = settings
        .get("alerting")
        .and_then(Value::as_str)
        .unwrap_or("None");
    let template_id = settings
        .get("monitorTemplateId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok());
    let default_site_id = settings
        .get("siteId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok());
    let default_probe_id = settings
        .get("probeId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok());
    let polling_interval = settings
        .get("pollingIntervalInMinutes")
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(5);

    let naming_rules = load_enabled_naming_rules(pool, project_id)
        .await
        .unwrap_or_default();

    let existing_devices: Vec<(Uuid, String, String)> = sqlx::query_as(
        r#"SELECT "_id", "name", "hostname"
           FROM "NetworkDevice"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut taken_names: HashSet<String> = existing_devices
        .iter()
        .map(|(_, name, _)| name.to_ascii_lowercase())
        .collect();
    let mut device_by_host: HashMap<String, Uuid> = existing_devices
        .iter()
        .map(|(id, _, host)| (host.trim().to_ascii_lowercase(), *id))
        .collect();

    // Load monitor template if requested.
    let template_meta = if alerting == "MonitorTemplate" {
        if let Some(tid) = template_id {
            sqlx::query(
                r#"SELECT "templateName", "monitorType", "monitorSteps", "monitoringInterval",
                          "minimumProbeAgreement"
                   FROM "MonitorTemplate"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(tid)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()
        } else {
            None
        }
    } else {
        None
    };

    let default_status_id = if template_meta.is_some() {
        load_default_operational_status_id(pool, project_id).await
    } else {
        None
    };

    let total = hosts.len();
    let mut processed = 0usize;
    let mut devices_created = 0usize;
    let mut devices_skipped = 0usize;
    let mut devices_failed = 0usize;
    let mut monitors_created = 0usize;
    let mut monitors_failed = 0usize;
    let mut result_items: Vec<Value> = Vec::with_capacity(total);

    for host in &hosts {
        processed += 1;
        let ip = host
            .get("ipAddress")
            .or_else(|| host.get("hostname"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let explicit_device_id = host
            .get("deviceId")
            .or_else(|| host.get("networkDeviceId"))
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok());
        let discovered_name = host
            .get("sysName")
            .or_else(|| host.get("discoveredName"))
            .or_else(|| host.get("name"))
            .and_then(Value::as_str)
            .unwrap_or(&ip)
            .trim()
            .to_string();
        let mac_raw = host.get("macAddress").and_then(Value::as_str);
        let mac_norm = mac_raw.and_then(|m| normalize_mac_address(m).ok());
        let vendor = host
            .get("vendor")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let host_probe_id = host
            .get("probeId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok())
            .or(default_probe_id);

        let device_id_opt = if source == "devices" {
            explicit_device_id
        } else if ip.is_empty() {
            devices_failed += 1;
            result_items.push(json!({
                "key": discovered_name,
                "status": "Failed",
                "error": "Host has no IP address or hostname.",
            }));
            continue;
        } else if let Some(&existing_id) = device_by_host.get(&ip.to_ascii_lowercase()) {
            devices_skipped += 1;
            Some(existing_id)
        } else {
            let candidate = NamingCandidate {
                key: ip.clone(),
                current_name: String::new(),
                discovered_name: discovered_name.clone(),
                hostname: ip.clone(),
                ip_address: ip.clone(),
                mac_address: mac_norm.clone(),
                vendor: vendor.clone(),
                site_id: default_site_id,
                ..NamingCandidate::default()
            };
            let evaluated =
                evaluate_naming_rules_for_candidate(&naming_rules, &candidate, &taken_names);
            let final_name = evaluated
                .proposed_name
                .filter(|_| evaluated.outcome == "Named")
                .unwrap_or_else(|| {
                    if !discovered_name.is_empty() {
                        discovered_name.clone()
                    } else {
                        ip.clone()
                    }
                });
            let name_trimmed: String = final_name
                .chars()
                .take(MAX_NETWORK_DEVICE_NAME_LEN)
                .collect();
            let new_dev_id = Uuid::new_v4();
            let slug = format!(
                "{}-{}",
                slugify_short(&name_trimmed),
                &new_dev_id.to_string()[..8]
            );
            match sqlx::query(
                r#"INSERT INTO "NetworkDevice" (
                       "_id", "projectId", "name", "slug", "hostname",
                       "probeId", "siteId", "macAddress", "vendor",
                       "sysName", "discoveredName", "ruleAssignedName",
                       "pollingIntervalInMinutes", "isPollingEnabled", "nextPollAt",
                       "version", "createdByActorType", "createdAt", "updatedAt"
                   ) VALUES (
                       $1, $2, $3, $4, $5,
                       $6, $7, $8, $9,
                       $10, $10, $11,
                       $12, TRUE, NOW(),
                       1, 'System', NOW(), NOW()
                   )"#,
            )
            .bind(new_dev_id)
            .bind(project_id)
            .bind(&name_trimmed)
            .bind(&slug)
            .bind(&ip)
            .bind(host_probe_id)
            .bind(default_site_id)
            .bind(&mac_norm)
            .bind(&vendor)
            .bind(&discovered_name)
            .bind((evaluated.outcome == "Named").then_some(name_trimmed.as_str()))
            .bind(polling_interval)
            .execute(pool)
            .await
            {
                Ok(_) => {
                    taken_names.insert(name_trimmed.to_ascii_lowercase());
                    device_by_host.insert(ip.to_ascii_lowercase(), new_dev_id);
                    devices_created += 1;
                    Some(new_dev_id)
                }
                Err(err) => {
                    devices_failed += 1;
                    result_items.push(json!({
                        "key": ip,
                        "status": "Failed",
                        "error": format!("Could not create network device: {err}"),
                    }));
                    None
                }
            }
        };

        let mut created_monitor_id: Option<Uuid> = None;
        if let (Some(did), Some(tpl)) = (device_id_opt, template_meta.as_ref()) {
            let tpl_name: String = tpl.try_get("templateName").unwrap_or_default();
            let tpl_type: String = tpl
                .try_get("monitorType")
                .unwrap_or_else(|_| "Network Device".to_string());
            let tpl_steps: Option<Value> = tpl.try_get("monitorSteps").ok().flatten();
            let tpl_interval: String = tpl
                .try_get::<Option<String>, _>("monitoringInterval")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "*/5 * * * *".to_string());
            let tpl_min_agreement: Option<i32> =
                tpl.try_get("minimumProbeAgreement").ok().flatten();
            let dev_name_for_mon = if !discovered_name.is_empty() {
                discovered_name.as_str()
            } else {
                ip.as_str()
            };
            let mon_name = format_policy_monitor_name(dev_name_for_mon, &tpl_name, "");
            let steps = customize_steps_for_device(tpl_steps.as_ref(), &tpl_type, &ip);
            match create_device_monitor_row(
                pool,
                CreateDeviceMonitorParams {
                    project_id,
                    device_id: did,
                    probe_id: host_probe_id,
                    name: &mon_name,
                    monitor_type: &tpl_type,
                    monitor_steps: steps.as_ref(),
                    monitoring_interval: &tpl_interval,
                    minimum_probe_agreement: tpl_min_agreement,
                    default_status_id,
                    template_id,
                    policy_id: None,
                },
            )
            .await
            {
                Ok(mid) => {
                    monitors_created += 1;
                    created_monitor_id = Some(mid);
                }
                Err(_) => {
                    monitors_failed += 1;
                }
            }
        }

        if let Some(did) = device_id_opt {
            result_items.push(json!({
                "key": if !ip.is_empty() { ip } else { did.to_string() },
                "networkDeviceId": did.to_string(),
                "monitorId": created_monitor_id.map(|u| u.to_string()),
                "status": "Imported",
            }));
        }
    }

    let final_status = if devices_failed > 0 && devices_created == 0 && monitors_created == 0 {
        "Failed"
    } else {
        "Completed"
    };
    let progress_json = json!({
        "total": total,
        "processed": processed,
        "devicesCreated": devices_created,
        "devicesSkipped": devices_skipped,
        "devicesFailed": devices_failed,
        "monitorsCreated": monitors_created,
        "monitorsFailed": monitors_failed,
    });
    let results_json = json!({
        "items": result_items,
        "devicesCreated": devices_created,
        "devicesSkipped": devices_skipped,
        "devicesFailed": devices_failed,
        "monitorsCreated": monitors_created,
        "monitorsFailed": monitors_failed,
    });

    sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryImport"
           SET "status" = $2,
               "results" = $3,
               "progress" = $4,
               "completedAt" = NOW(),
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(import_id)
    .bind(final_status)
    .bind(&results_json)
    .bind(&progress_json)
    .execute(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    load_discovery_import_view(pool, import_id)
        .await?
        .ok_or_else(|| DbError::NotFound("Discovery import not found.".to_string()))
}

/// Loads a `DiscoveryImportView` JSON object matching `Packages/Common/Types/NetworkDevice/DiscoveryImport.ts`.
pub async fn load_discovery_import_view(
    pool: &PgPool,
    import_id: Uuid,
) -> Result<Option<Value>, DbError> {
    let row = sqlx::query(
        r#"SELECT "_id", "projectId", "networkDeviceDiscoveryScanId", "status",
                  "settings", "results", "progress", "monitorTemplateName", "error",
                  "stopRequestedAt", "resumeCount", "retryOfImportId",
                  "createdAt", "startedAt", "completedAt"
           FROM "NetworkDeviceDiscoveryImport"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(import_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    Ok(row.map(|r| discovery_import_row_to_view(&r)))
}

/// Serializes one `NetworkDeviceDiscoveryImport` PG row into the exact TypeScript `DiscoveryImportView` JSON.
pub fn discovery_import_row_to_view(row: &sqlx::postgres::PgRow) -> Value {
    let id: Uuid = row.try_get("_id").unwrap_or_else(|_| Uuid::nil());
    let project_id: Uuid = row.try_get("projectId").unwrap_or_else(|_| Uuid::nil());
    let scan_id: Option<Uuid> = row.try_get("networkDeviceDiscoveryScanId").ok().flatten();
    let status: String = row.try_get("status").unwrap_or_default();
    let settings: Value = row.try_get("settings").unwrap_or_else(|_| json!({}));
    let results: Value = row.try_get("results").unwrap_or_else(|_| json!({}));
    let progress: Value = row.try_get("progress").unwrap_or_else(|_| json!({}));
    let template_name: Option<String> = row.try_get("monitorTemplateName").ok().flatten();
    let error: Option<String> = row.try_get("error").ok().flatten();
    let stop_requested: Option<DateTime<Utc>> = row.try_get("stopRequestedAt").ok().flatten();
    let resume_count: i32 = row.try_get("resumeCount").unwrap_or(0);
    let retry_of: Option<Uuid> = row.try_get("retryOfImportId").ok().flatten();
    let created_at: Option<DateTime<Utc>> = row.try_get("createdAt").ok().flatten();
    let started_at: Option<DateTime<Utc>> = row.try_get("startedAt").ok().flatten();
    let completed_at: Option<DateTime<Utc>> = row.try_get("completedAt").ok().flatten();

    let imported_count = progress
        .get("devicesCreated")
        .and_then(Value::as_u64)
        .unwrap_or(0);

    json!({
        "id": id.to_string(),
        "projectId": project_id.to_string(),
        "scanId": scan_id.map(|u| u.to_string()),
        "networkDeviceDiscoveryScanId": scan_id.map(|u| u.to_string()),
        "status": status,
        "settings": settings,
        "results": results,
        "progress": progress,
        "importedCount": imported_count,
        "monitorTemplateName": template_name,
        "error": error,
        "isStopRequested": stop_requested.is_some(),
        "resumeCount": resume_count,
        "retryOfImportId": retry_of.map(|u| u.to_string()),
        "createdAt": created_at.map(|d| d.to_rfc3339()),
        "createdAtMs": created_at.map(|d| d.timestamp_millis()).unwrap_or(0),
        "startedAt": started_at.map(|d| d.to_rfc3339()),
        "completedAt": completed_at.map(|d| d.to_rfc3339()),
    })
}

/// Executes all queued `NetworkDeviceDiscoveryImport` jobs (`NetworkDeviceDiscovery:RunDiscoveryImports`).
pub async fn process_queued_discovery_imports(pool: &PgPool) -> Result<u64, DbError> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "NetworkDeviceDiscoveryImport"
           WHERE "status" = 'Queued' AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT 50"#,
    )
    .fetch_all(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let mut count = 0u64;
    for id in ids {
        if run_discovery_import_job(pool, id).await.is_ok() {
            count += 1;
        }
    }
    Ok(count)
}

/// Evaluates enabled `NetworkDeviceAutoImportRule` rules against finished scans
/// where `autoImportProcessedAt IS NULL` (`NetworkDeviceDiscovery:ProcessAutoImportRules`, `#14429`).
pub async fn process_auto_import_rules(pool: &PgPool) -> Result<u64, DbError> {
    let scans = sqlx::query(
        r#"SELECT "_id", "projectId", "probeId", "discoveredDevices"
           FROM "NetworkDeviceDiscoveryScan"
           WHERE "deletedAt" IS NULL
             AND "status" = 'Completed'
             AND "autoImportProcessedAt" IS NULL
           ORDER BY "completedAt" ASC NULLS LAST
           LIMIT 50"#,
    )
    .fetch_all(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let mut processed = 0u64;
    for scan in scans {
        let Ok(scan_id) = scan.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let Ok(project_id) = scan.try_get::<Uuid, _>("projectId") else {
            continue;
        };
        let probe_id: Option<Uuid> = scan.try_get("probeId").ok().flatten();
        let discovered: Vec<Value> = scan
            .try_get::<Option<Value>, _>("discoveredDevices")
            .ok()
            .flatten()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();

        if !discovered.is_empty() {
            let rules = sqlx::query(
                r#"SELECT "_id", "ipMatchTarget", "sysNamePattern", "sysDescrPattern",
                          "sysObjectIdPattern", "includePingOnlyHosts", "isExclusion",
                          "monitorTemplateId", "pollingIntervalInMinutes"
                   FROM "NetworkDeviceAutoImportRule"
                   WHERE "projectId" = $1
                     AND "isEnabled" = TRUE
                     AND "deletedAt" IS NULL
                   ORDER BY "isExclusion" DESC, "createdAt" ASC"#,
            )
            .bind(project_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();

            let (exclusions, inclusions): (Vec<_>, Vec<_>) = rules
                .into_iter()
                .partition(|r| r.try_get::<bool, _>("isExclusion").unwrap_or(false));

            for inc in &inclusions {
                let matched_hosts: Vec<Value> = discovered
                    .iter()
                    .filter(|host| {
                        auto_import_rule_row_matches_host(inc, host)
                            && !exclusions
                                .iter()
                                .any(|ex| auto_import_rule_row_matches_host(ex, host))
                    })
                    .cloned()
                    .collect();

                if matched_hosts.is_empty() {
                    continue;
                }

                let tpl_id: Option<Uuid> = inc.try_get("monitorTemplateId").ok().flatten();
                let poll_interval: i32 = inc
                    .try_get::<Option<i32>, _>("pollingIntervalInMinutes")
                    .ok()
                    .flatten()
                    .unwrap_or(5);
                let import_id = Uuid::new_v4();
                let settings = json!({
                    "source": "scan",
                    "alerting": if tpl_id.is_some() { "MonitorTemplate" } else { "None" },
                    "monitorTemplateId": tpl_id.map(|u| u.to_string()),
                    "probeId": probe_id.map(|u| u.to_string()),
                    "pollingIntervalInMinutes": poll_interval,
                });
                let total = matched_hosts.len();
                let inserted = sqlx::query(
                    r#"INSERT INTO "NetworkDeviceDiscoveryImport" (
                           "_id", "projectId", "networkDeviceDiscoveryScanId", "status",
                           "settings", "hosts", "results", "progress",
                           "resumeCount", "version", "createdByActorType", "createdAt", "updatedAt"
                       ) VALUES (
                           $1, $2, $3, 'Queued',
                           $4, $5, '{}'::jsonb, $6,
                           0, 1, 'System', NOW(), NOW()
                       )"#,
                )
                .bind(import_id)
                .bind(project_id)
                .bind(scan_id)
                .bind(&settings)
                .bind(Value::Array(matched_hosts))
                .bind(json!({ "total": total, "processed": 0 }))
                .execute(pool)
                .await;

                if inserted.is_ok() {
                    let _ = run_discovery_import_job(pool, import_id).await;
                }
            }
        }

        let _ = sqlx::query(
            r#"UPDATE "NetworkDeviceDiscoveryScan"
               SET "autoImportProcessedAt" = NOW(), "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(scan_id)
        .execute(pool)
        .await;
        processed += 1;
    }
    Ok(processed)
}

/// Checks if a `NetworkDeviceAutoImportRule` row matches one discovered scan host JSON object.
pub fn auto_import_rule_row_matches_host(rule: &sqlx::postgres::PgRow, host: &Value) -> bool {
    let include_ping_only: bool = rule.try_get("includePingOnlyHosts").unwrap_or(false);
    let snmp_responded = host
        .get("snmpResponded")
        .or_else(|| host.get("isSnmpReachable"))
        .and_then(Value::as_bool)
        .unwrap_or_else(|| {
            host.get("sysName").is_some_and(|v| !v.is_null())
                || host.get("sysDescr").is_some_and(|v| !v.is_null())
                || host.get("sysObjectId").is_some_and(|v| !v.is_null())
        });
    if !include_ping_only && !snmp_responded {
        return false;
    }

    let ip = host
        .get("ipAddress")
        .or_else(|| host.get("hostname"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let sys_name = host
        .get("sysName")
        .or_else(|| host.get("discoveredName"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let sys_descr = host.get("sysDescr").and_then(Value::as_str).unwrap_or("");
    let sys_oid = host
        .get("sysObjectId")
        .and_then(Value::as_str)
        .unwrap_or("");

    if let Ok(Some(target)) = rule.try_get::<Option<String>, _>("ipMatchTarget") {
        let t = target.trim();
        if !t.is_empty() && !ip_matches_cidr(ip, t) && !matches_network_pattern(ip, t) {
            return false;
        }
    }
    if let Ok(Some(pat)) = rule.try_get::<Option<String>, _>("sysNamePattern") {
        if !pat.trim().is_empty() && !matches_network_pattern(sys_name, &pat) {
            return false;
        }
    }
    if let Ok(Some(pat)) = rule.try_get::<Option<String>, _>("sysDescrPattern") {
        if !pat.trim().is_empty() && !matches_network_pattern(sys_descr, &pat) {
            return false;
        }
    }
    if let Ok(Some(pat)) = rule.try_get::<Option<String>, _>("sysObjectIdPattern") {
        if !pat.trim().is_empty() && !matches_network_pattern(sys_oid, &pat) {
            return false;
        }
    }
    true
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
    registry.register("NetworkSite", Arc::new(NetworkSiteHooks))?;
    registry.register("NetworkDevice", Arc::new(NetworkDeviceHooks))?;
    registry.register("NetworkAlertPolicy", Arc::new(NetworkAlertPolicyHooks))?;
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
            let _ = recompute_network_site_rollup(pool, carry.project_id, old_p).await;
        }
        if let Some(new_p) = carry.new_parent_id {
            let _ = recompute_network_site_rollup(pool, carry.project_id, new_p).await;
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
pub struct NetworkDeviceHooks;

struct NetworkDeviceUpdateCarry {
    project_id: Uuid,
    old_site_id: Option<Uuid>,
    new_site_id: Option<Uuid>,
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
            reconcile_project_alert_policies(pool, project_id).await;
            if let Some(site_id) = json_uuid_field(&created_row, "siteId") {
                let _ = recompute_network_site_rollup(pool, project_id, site_id).await;
            }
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
            r#"SELECT "projectId", "siteId", COALESCE("monitoringMethod", 'Probe') AS "monitoringMethod"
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

        let new_site_id = if update_by.data.contains_key("siteId") {
            json_uuid_field(&update_by.data, "siteId")
        } else {
            old_site_id
        };

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(NetworkDeviceUpdateCarry {
                project_id,
                old_site_id,
                new_site_id,
            }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<NetworkDeviceUpdateCarry>() else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        reconcile_project_alert_policies(pool, carry.project_id).await;
        if let Some(old_s) = carry.old_site_id {
            let _ = recompute_network_site_rollup(pool, carry.project_id, old_s).await;
        }
        if let Some(new_s) = carry.new_site_id.filter(|s| Some(*s) != carry.old_site_id) {
            let _ = recompute_network_site_rollup(pool, carry.project_id, new_s).await;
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
                let _ = recompute_network_site_rollup(pool, project_id, sid).await;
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
pub struct NetworkAlertPolicyHooks;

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
        if let (Some(pool), Some(pid)) = (
            ctx.service.primary_pool(),
            json_uuid_field(&created_row, "_id"),
        ) {
            let _ = sync_network_alert_policy(pool, pid).await;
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
        for &pid in updated_ids {
            let _ = sync_network_alert_policy(pool, pid).await;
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
        for &pid in deleted_ids {
            delete_monitors_owned_by_policy(pool, pid).await;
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

    #[test]
    fn naming_preview_redaction_strips_rule_metadata_when_unpermitted() {
        let items = vec![json!({
            "key": "k1",
            "discoveredName": "sw-01",
            "outcome": "renamed",
            "name": "nyc-sw-01",
            "ruleId": "r1",
            "ruleName": "Secret Rule",
        })];
        let redacted = redact_naming_preview_items(items.clone(), false);
        assert!(redacted[0].get("ruleId").is_none());
        assert!(redacted[0].get("ruleName").is_none());
        assert_eq!(redacted[0]["name"], "nyc-sw-01");

        let unredacted = redact_naming_preview_items(items, true);
        assert_eq!(unredacted[0]["ruleId"], "r1");
        assert_eq!(unredacted[0]["ruleName"], "Secret Rule");
    }
}
