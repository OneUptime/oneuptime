//! Optical transceiver DOM snapshot inspection (`query_network_transceivers`, `#16582`),
//! ported faithfully from Node's `TransceiverTools.ts`, `NetworkTransceiverContext.ts`, and
//! `TransceiverHealthUtil.ts`.
//!
//! Reads `NetworkDevice."transceiverSnapshot"` from PostgreSQL (under viewer `InteractionProps`
//! via `PgService` when viewer-scoped, or scoped to `projectId` in system runs), filters by
//! `interfaceName`/`interfaceAlias` and `problemsOnly`, sorts problems first, and formats DOM
//! readings, thresholds, faults, and 30-day RX power trends.

use std::collections::BTreeMap;

use chrono::{Duration as ChronoDuration, NaiveDate};
use serde_json::{json, Map, Value};
use sqlx::Row as _;
use uuid::Uuid;

use super::pg_viewer_reads::is_rbac_refusal;
use super::*;
use crate::agentic::{ReadDetails, ToolExecutionOutcome};
use crate::setup_actions::words::{text as said, Sentence};
use crate::tool_serialize::{serialize_rows, Row, HIDE_ALL};

const TRANSCEIVER_MIN_POWER_DBM: f64 = -40.0;
const MAX_TREND_POINTS: usize = 31;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadingKind {
    RxPower,
    TxPower,
    Temperature,
    Voltage,
    BiasCurrent,
}

impl ReadingKind {
    const ALL: [Self; 5] = [
        Self::RxPower,
        Self::TxPower,
        Self::Temperature,
        Self::Voltage,
        Self::BiasCurrent,
    ];

    fn key(self) -> &'static str {
        match self {
            Self::RxPower => "rxPower",
            Self::TxPower => "txPower",
            Self::Temperature => "temperature",
            Self::Voltage => "voltage",
            Self::BiasCurrent => "biasCurrent",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::RxPower => "RX Power",
            Self::TxPower => "TX Power",
            Self::Temperature => "Temperature",
            Self::Voltage => "Supply Voltage",
            Self::BiasCurrent => "Bias Current",
        }
    }

    fn format_value(self, value: f64) -> String {
        match self {
            Self::Temperature => format!("{value:.1}\u{00A0}°C"),
            Self::Voltage => format!("{value:.2}\u{00A0}V"),
            Self::BiasCurrent => format!("{value:.2}\u{00A0}mA"),
            Self::TxPower | Self::RxPower => {
                if value <= TRANSCEIVER_MIN_POWER_DBM {
                    format!("{value:.2}\u{00A0}dBm (no light)")
                } else {
                    format!("{value:.2}\u{00A0}dBm")
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct NormalizedThresholds {
    low_alarm: Option<f64>,
    low_warning: Option<f64>,
    high_warning: Option<f64>,
    high_alarm: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CrossingSeverity {
    Alarm,
    Warning,
}

#[derive(Debug, Clone)]
struct CrossingVerdict {
    kind: ReadingKind,
    value: f64,
    lane: Option<i64>,
    is_high: bool,
    severity: CrossingSeverity,
    threshold: f64,
}

#[derive(Debug, Clone)]
struct ParsedTransceiver<'a> {
    raw: &'a Map<String, Value>,
    interface_index: i64,
    interface_name: Option<&'a str>,
    interface_alias: Option<&'a str>,
    is_present: bool,
    health: String,
    health_rank: u8,
}

fn finite_f64(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_i64().map(|i| i as f64))
                .or_else(|| v.as_str()?.trim().parse::<f64>().ok())
        })
        .filter(|n| n.is_finite())
}

fn round_2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn canonical_health(raw: Option<&str>, is_present: bool) -> (String, u8) {
    let lower = raw
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if !is_present || lower == "notdetected" {
        return ("notDetected".to_string(), 0);
    }
    match lower.as_str() {
        "alarm" => ("alarm".to_string(), 1),
        "warning" => ("warning".to_string(), 2),
        "healthy" => ("healthy".to_string(), 3),
        "notjudged" => ("notJudged".to_string(), 4),
        "portdisabled" => ("portDisabled".to_string(), 5),
        "" => ("notJudged".to_string(), 4),
        _ => (raw.unwrap_or("notJudged").trim().to_string(), 6),
    }
}

fn has_problem(optic: &ParsedTransceiver<'_>) -> bool {
    !optic.is_present || matches!(optic.health.as_str(), "notDetected" | "alarm" | "warning")
}

fn normalize_thresholds(measurement: &Map<String, Value>) -> Option<NormalizedThresholds> {
    let src = measurement
        .get("thresholds")
        .and_then(Value::as_object)
        .unwrap_or(measurement);
    let mut low_alarm = finite_f64(src.get("lowAlarm"));
    let mut low_warning = finite_f64(src.get("lowWarning"));
    let mut high_warning = finite_f64(src.get("highWarning"));
    let mut high_alarm = finite_f64(src.get("highAlarm"));

    let defined: Vec<f64> = [low_alarm, low_warning, high_warning, high_alarm]
        .into_iter()
        .flatten()
        .collect();
    if defined.is_empty() {
        return None;
    }
    if defined.len() > 1
        && defined
            .iter()
            .all(|v| (*v - defined[0]).abs() < f64::EPSILON)
    {
        return None;
    }
    if let (Some(lo), Some(hi)) = (low_alarm, high_alarm) {
        if lo >= hi {
            low_alarm = None;
            high_alarm = None;
        }
    }
    if let (Some(lo), Some(hi)) = (low_warning, high_warning) {
        if lo >= hi {
            low_warning = None;
            high_warning = None;
        }
    }
    if low_alarm.is_none()
        && low_warning.is_none()
        && high_warning.is_none()
        && high_alarm.is_none()
    {
        return None;
    }
    Some(NormalizedThresholds {
        low_alarm,
        low_warning,
        high_warning,
        high_alarm,
    })
}

fn judge_crossing(
    kind: ReadingKind,
    value: f64,
    lane: Option<i64>,
    thresholds: Option<NormalizedThresholds>,
) -> Option<CrossingVerdict> {
    let t = thresholds?;
    if let Some(hi) = t.high_alarm.filter(|&h| value >= h) {
        return Some(CrossingVerdict {
            kind,
            value,
            lane,
            is_high: true,
            severity: CrossingSeverity::Alarm,
            threshold: hi,
        });
    }
    if let Some(lo) = t.low_alarm.filter(|&l| value <= l) {
        return Some(CrossingVerdict {
            kind,
            value,
            lane,
            is_high: false,
            severity: CrossingSeverity::Alarm,
            threshold: lo,
        });
    }
    if let Some(hi) = t.high_warning.filter(|&h| value >= h) {
        return Some(CrossingVerdict {
            kind,
            value,
            lane,
            is_high: true,
            severity: CrossingSeverity::Warning,
            threshold: hi,
        });
    }
    if let Some(lo) = t.low_warning.filter(|&l| value <= l) {
        return Some(CrossingVerdict {
            kind,
            value,
            lane,
            is_high: false,
            severity: CrossingSeverity::Warning,
            threshold: lo,
        });
    }
    None
}

fn describe_optic(raw: &Map<String, Value>) -> Option<String> {
    let vendor = raw
        .get("vendor")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let model = raw
        .get("partNumber")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            raw.get("type")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
    let product = [vendor, model]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    let mut parts = Vec::new();
    if !product.is_empty() {
        parts.push(product);
    }
    if let Some(serial) = raw
        .get("serialNumber")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(format!("serial {serial}"));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(", "))
    }
}

fn describe_readings_and_verdicts(raw: &Map<String, Value>) -> (Vec<String>, Vec<CrossingVerdict>) {
    let Some(measurements) = raw.get("measurements").and_then(Value::as_object) else {
        return (Vec::new(), Vec::new());
    };
    let mut lines = Vec::new();
    let mut verdicts = Vec::new();

    for kind in ReadingKind::ALL {
        let Some(measurement) = measurements.get(kind.key()).and_then(Value::as_object) else {
            continue;
        };
        let Some(readings) = measurement.get("readings").and_then(Value::as_array) else {
            continue;
        };
        if readings.is_empty() {
            continue;
        }
        let thresholds = normalize_thresholds(measurement);
        let mut rendered = Vec::new();
        for reading in readings {
            let Some(val) = finite_f64(reading.get("value")) else {
                continue;
            };
            let lane = reading.get("lane").and_then(Value::as_i64);
            let mut text = kind.format_value(val);
            if let Some(l) = lane {
                text.push_str(&format!(" (lane {l})"));
            }
            rendered.push(text);
            if let Some(verdict) = judge_crossing(kind, val, lane, thresholds) {
                verdicts.push(verdict);
            }
        }
        if rendered.is_empty() {
            continue;
        }
        let mut limits = Vec::new();
        if let Some(t) = thresholds {
            if let Some(v) = t.low_alarm {
                limits.push(format!("low alarm {}", kind.format_value(v)));
            }
            if let Some(v) = t.low_warning {
                limits.push(format!("low warning {}", kind.format_value(v)));
            }
            if let Some(v) = t.high_warning {
                limits.push(format!("high warning {}", kind.format_value(v)));
            }
            if let Some(v) = t.high_alarm {
                limits.push(format!("high alarm {}", kind.format_value(v)));
            }
        }
        let suffix = if limits.is_empty() {
            " - the device reports no thresholds".to_string()
        } else {
            format!(" - device thresholds: {}", limits.join(", "))
        };
        lines.push(format!("{} {}{suffix}", kind.title(), rendered.join(", ")));
    }

    (lines, verdicts)
}

fn describe_issues(optic: &ParsedTransceiver<'_>, verdicts: &[CrossingVerdict]) -> Vec<String> {
    if !optic.is_present {
        let msg = optic
            .raw
            .get("missingSince")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|since| format!("Not detected since {since}"))
            .unwrap_or_else(|| "Not detected".to_string());
        return vec![msg];
    }
    if optic.health == "portDisabled" {
        return Vec::new();
    }
    let mut issues: Vec<String> = optic
        .raw
        .get("faults")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|fault| match fault {
                    "rxLossOfSignal" => "Loss of signal on receive".to_string(),
                    "txFault" => "Transmitter fault".to_string(),
                    other => other.to_string(),
                })
                .collect()
        })
        .unwrap_or_default();

    let mut sorted = verdicts.to_vec();
    sorted.sort_by_key(|v| match v.severity {
        CrossingSeverity::Alarm => 0u8,
        CrossingSeverity::Warning => 1u8,
    });
    for v in sorted {
        let lane_suffix = v.lane.map(|l| format!(" on lane {l}")).unwrap_or_default();
        let dir = if v.is_high { "above" } else { "below" };
        let side = if v.is_high { "high" } else { "low" };
        let sev = match v.severity {
            CrossingSeverity::Alarm => "alarm",
            CrossingSeverity::Warning => "warning",
        };
        issues.push(format!(
            "{} {}{lane_suffix} is {dir} the {side} {sev} threshold of {}",
            v.kind.title(),
            v.kind.format_value(v.value),
            v.kind.format_value(v.threshold)
        ));
    }
    issues
}

fn lowest_rx_power_dbm(raw: &Map<String, Value>) -> Option<f64> {
    let readings = raw
        .get("measurements")
        .and_then(|m| m.get("rxPower"))
        .and_then(|r| r.get("readings"))
        .and_then(Value::as_array)?;
    readings
        .iter()
        .filter_map(|r| finite_f64(r.get("value")))
        .reduce(f64::min)
}

struct RxPowerTrend {
    points: Vec<(String, f64)>,
    baseline_dbm: Option<f64>,
    baseline_day: Option<String>,
    drop_db: Option<f64>,
}

fn extract_rx_power_trend(raw: &Map<String, Value>) -> RxPowerTrend {
    let current_dbm = lowest_rx_power_dbm(raw);
    let mut by_day: BTreeMap<String, f64> = BTreeMap::new();

    match raw.get("rxPowerHistory") {
        // Node shape: { firstDay: "YYYY-MM-DD", dailyAverageDbm: [number | null, ...] }
        Some(Value::Object(hist)) => {
            if let (Some(first_day), Some(days)) = (
                hist.get("firstDay").and_then(Value::as_str),
                hist.get("dailyAverageDbm").and_then(Value::as_array),
            ) {
                if let Ok(start) = NaiveDate::parse_from_str(first_day.trim(), "%Y-%m-%d") {
                    for (idx, avg) in days.iter().enumerate() {
                        if let Some(val) = finite_f64(Some(avg)) {
                            let day = (start + ChronoDuration::days(idx as i64))
                                .format("%Y-%m-%d")
                                .to_string();
                            by_day.insert(day, round_2(val));
                        }
                    }
                }
            }
        }
        // Rust ou-monitor shape: [{ date: "YYYY-MM-DD", avgDbm: number, sampleCount: number }]
        Some(Value::Array(entries)) => {
            for entry in entries {
                let Some(day) = entry.get("date").and_then(Value::as_str) else {
                    continue;
                };
                if NaiveDate::parse_from_str(day.trim(), "%Y-%m-%d").is_err() {
                    continue;
                }
                if let Some(val) = finite_f64(entry.get("avgDbm")) {
                    by_day.insert(day.trim().to_string(), round_2(val));
                }
            }
        }
        _ => {}
    }

    let points: Vec<(String, f64)> = by_day.into_iter().collect();
    let mut baseline_dbm: Option<f64> = None;
    let mut baseline_day: Option<String> = None;
    if points.len() > 1 {
        for (day, avg) in &points[..points.len() - 1] {
            if baseline_dbm.is_none_or(|best| *avg > best) {
                baseline_dbm = Some(*avg);
                baseline_day = Some(day.clone());
            }
        }
    }
    let drop_db = match (baseline_dbm, current_dbm) {
        (Some(base), Some(curr)) => Some(round_2(base - curr)),
        _ => None,
    };
    RxPowerTrend {
        points,
        baseline_dbm,
        baseline_day,
        drop_db,
    }
}

fn to_transceiver_row(optic: &ParsedTransceiver<'_>) -> Row {
    let raw = optic.raw;
    let port = optic
        .interface_name
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("ifIndex {}", optic.interface_index));

    let mut row: Row = vec![
        ("port", json!(port)),
        ("health", json!(optic.health)),
        ("detected", json!(optic.is_present)),
    ];

    if let Some(alias) = optic.interface_alias.filter(|s| !s.is_empty()) {
        row.push(("portAlias", json!(alias)));
    }
    if let Some(desc) = describe_optic(raw) {
        row.push(("optic", json!(desc)));
    }
    if let Some(kind) = raw
        .get("type")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        row.push(("type", json!(kind)));
    }
    if let Some(wl) = finite_f64(raw.get("wavelengthNm")) {
        row.push(("wavelengthNm", json!(wl)));
    }
    if let Some(src) = raw
        .get("source")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        row.push(("readFrom", json!(src)));
    }

    if !optic.is_present {
        row.push((
            "missingSince",
            raw.get("missingSince").cloned().unwrap_or(Value::Null),
        ));
        row.push((
            "missingForPolls",
            json!(raw.get("missingPolls").and_then(Value::as_u64).unwrap_or(0)),
        ));
        row.push((
            "lastSeenAt",
            raw.get("lastSeenAt").cloned().unwrap_or(Value::Null),
        ));
    } else {
        row.push((
            "firstSeenAt",
            raw.get("firstSeenAt").cloned().unwrap_or(Value::Null),
        ));
    }

    let (readings, verdicts) = describe_readings_and_verdicts(raw);
    if !readings.is_empty() {
        row.push(("readings", json!(readings)));
    }
    let issues = describe_issues(optic, &verdicts);
    if !issues.is_empty() {
        row.push(("issues", json!(issues)));
    }

    let trend = extract_rx_power_trend(raw);
    if !trend.points.is_empty() {
        let start = trend.points.len().saturating_sub(MAX_TREND_POINTS);
        let formatted: Vec<String> = trend.points[start..]
            .iter()
            .map(|(day, avg)| format!("{day} {avg:.2}"))
            .collect();
        row.push(("rxPowerDailyAverageDbm", json!(formatted)));
    }
    if let Some(base) = trend.baseline_dbm {
        row.push(("rxPowerBestDayDbm", json!(base)));
        row.push(("rxPowerBestDay", json!(trend.baseline_day)));
    }
    if let Some(drop) = trend.drop_db {
        row.push(("rxPowerDropFromBestDayDb", json!(drop)));
    }

    row
}

/// [`transceiver_rows`], each as an object.
pub(crate) fn format_transceiver_rows(
    snapshot: Option<&Value>,
    interface_filter: Option<&str>,
    problems_only: bool,
) -> (Vec<Value>, &'static str) {
    let (rows, note) = transceiver_rows(snapshot, interface_filter, problems_only);
    let objects = rows
        .into_iter()
        .map(|row| row.into_iter().collect::<Value>());
    (objects.collect(), note)
}

/// The transceivers of a device's last poll as the model reads them, and what is wrong when there
/// are none.
fn transceiver_rows(
    snapshot: Option<&Value>,
    interface_filter: Option<&str>,
    problems_only: bool,
) -> (Vec<Row>, &'static str) {
    let raw_entries = snapshot
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let needle = interface_filter
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let mut parsed: Vec<ParsedTransceiver<'_>> = raw_entries
        .iter()
        .filter_map(|entry| {
            let obj = entry.as_object()?;
            let interface_index = obj
                .get("interfaceIndex")
                .or_else(|| obj.get("index"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let interface_name = obj.get("interfaceName").and_then(Value::as_str);
            let interface_alias = obj.get("interfaceAlias").and_then(Value::as_str);
            let is_present = obj
                .get("isPresent")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let (health, health_rank) =
                canonical_health(obj.get("health").and_then(Value::as_str), is_present);
            Some(ParsedTransceiver {
                raw: obj,
                interface_index,
                interface_name,
                interface_alias,
                is_present,
                health,
                health_rank,
            })
        })
        .filter(|optic| {
            if let Some(ref want) = needle {
                let name_matches = optic
                    .interface_name
                    .is_some_and(|n| n.trim().to_ascii_lowercase() == *want);
                let alias_matches = optic
                    .interface_alias
                    .is_some_and(|a| a.trim().to_ascii_lowercase() == *want);
                if !name_matches && !alias_matches {
                    return false;
                }
            }
            !problems_only || has_problem(optic)
        })
        .collect();

    parsed.sort_by(|a, b| {
        a.health_rank
            .cmp(&b.health_rank)
            .then_with(|| a.interface_index.cmp(&b.interface_index))
    });

    let rows: Vec<Row> = parsed.iter().map(to_transceiver_row).collect();
    let note = if rows.is_empty() {
        if raw_entries.is_empty() {
            "This device reports no transceivers: it has no optics, or it does not report transceiver health over SNMP (OneUptime reads ENTITY-SENSOR-MIB and the Cisco, Arista, Juniper, MikroTik, HPE Comware, HPE Aruba ProCurve and Cambium cnMatrix transceiver tables), or it has not been walked yet."
        } else {
            "No transceiver matches the filters."
        }
    } else {
        "Readings are from the device's last poll, in degrees C, volts, milliamps and dBm. Health is judged against the thresholds the device reports; an optic the device reports no thresholds for is not judged."
    };

    (rows, note)
}

impl PgClickHouseToolExecutor {
    /// Reads `NetworkDevice."transceiverSnapshot"` from PostgreSQL (under viewer RBAC when
    /// viewer-scoped), filters by `interfaceName`/`interfaceAlias` and `problemsOnly`, sorts
    /// problems first, and returns formatted optical DOM rows (`#16582`).
    pub(super) async fn tool_query_network_transceivers(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let Some(raw_id) = arg_str(args, "networkDeviceId").or_else(|| arg_str(args, "resourceId"))
        else {
            return Err(
                "networkDeviceId must be a valid OneUptime UUID. Resolve device names with query_telemetry_resources."
                    .to_string(),
            );
        };
        let device_id = Uuid::parse_str(raw_id.trim()).map_err(|_| {
            "networkDeviceId must be a valid OneUptime UUID. Resolve device names with query_telemetry_resources."
                .to_string()
        })?;

        let (device_name, snapshot): (Option<String>, Option<Value>) =
            if let Some((service, props)) = &self.viewer_resource_access {
                let table = ou_db_pg::find_table("NetworkDevice")
                    .ok_or_else(|| "Unknown PostgreSQL table 'NetworkDevice'.".to_string())?;
                let mut query = Map::new();
                query.insert("_id".to_string(), json!(device_id.to_string()));
                query.insert(
                    "projectId".to_string(),
                    json!(self.caller.project_id.to_string()),
                );
                let mut select = Map::new();
                select.insert("_id".to_string(), Value::Bool(true));
                select.insert("name".to_string(), Value::Bool(true));
                select.insert("transceiverSnapshot".to_string(), Value::Bool(true));

                match service
                    .find_by(table, query, Some(&select), None, 0, 1, props, false)
                    .await
                {
                    Ok(found) => {
                        let Some(row) = found.rows.into_iter().next() else {
                            return Err(
                                "Network device not found or you do not have access to it."
                                    .to_string(),
                            );
                        };
                        (
                            row.get("name").and_then(Value::as_str).map(str::to_string),
                            row.get("transceiverSnapshot").cloned(),
                        )
                    }
                    Err(error) if is_rbac_refusal(&error) => {
                        return Err(
                            "Network device not found or you do not have access to it.".to_string()
                        );
                    }
                    Err(error) => {
                        return Err(format!("query_network_transceivers failed: {error}"));
                    }
                }
            } else {
                let row = sqlx::query(
                    r#"SELECT "name", "transceiverSnapshot" FROM "NetworkDevice"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(device_id)
                .bind(self.caller.project_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| format!("query_network_transceivers failed: {e}"))?;
                let Some(row) = row else {
                    return Err(
                        "Network device not found or you do not have access to it.".to_string()
                    );
                };
                (
                    row.try_get::<Option<String>, _>("name").ok().flatten(),
                    row.try_get::<Option<Value>, _>("transceiverSnapshot")
                        .ok()
                        .flatten(),
                )
            };

        let interface_filter = arg_str(args, "interfaceName");
        let problems_only = args
            .get("problemsOnly")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let (rows, note) = transceiver_rows(snapshot.as_ref(), interface_filter, problems_only);
        let told = serialize_rows(&rows, HIDE_ALL);

        let source = match device_name.as_deref().filter(|name| !name.is_empty()) {
            Some(name) => Sentence::of("{{name}} transceivers", vec![("name", said(name))]),
            None => Sentence::plain("Network device transceivers"),
        };
        let page = json!({
            "type": "TelemetryResourceView",
            "params": { "resourceType": "NetworkDevice", "resourceId": device_id.to_string() },
        });
        Ok(ToolExecutionOutcome {
            success: true,
            text: format!("{}\n{note}", told.text),
            row_count: Some(told.row_count),
            error_message: None,
            details: Some(ReadDetails::of(source, Some(page)).told_as(&told)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transceiver_formatting_sorts_problems_first_and_supports_both_node_and_rust_shapes() {
        let snapshot = json!([
            {
                "interfaceIndex": 1,
                "interfaceName": "Eth1/1",
                "interfaceAlias": "Server-A",
                "isPresent": true,
                "vendor": "FS",
                "partNumber": "SFP-10GLR-31",
                "serialNumber": "F111",
                "health": "healthy",
                "measurements": {
                    "rxPower": {
                        "readings": [{ "value": -4.5 }],
                        "thresholds": { "lowAlarm": -16.4, "lowWarning": -14.0, "highWarning": 0.5, "highAlarm": 2.0 }
                    },
                    "temperature": {
                        "readings": [{ "value": 34.2 }],
                        "thresholds": { "lowAlarm": -5.0, "highAlarm": 75.0 }
                    }
                },
                "rxPowerHistory": {
                    "firstDay": "2026-04-01",
                    "dailyAverageDbm": [-3.0, -3.5, -4.5],
                    "lastDaySamples": 4
                }
            },
            {
                "interfaceIndex": 2,
                "interfaceName": "Eth1/2",
                "interfaceAlias": "Core-Uplink",
                "isPresent": true,
                "vendor": "Cisco",
                "type": "QSFP28 100G-LR4",
                "wavelengthNm": 1310,
                "source": "CISCO-ENTITY-SENSOR-MIB",
                "health": "Alarm",
                "faults": ["rxLossOfSignal"],
                "measurements": {
                    "rxPower": {
                        "readings": [{ "value": -42.0, "lane": 1 }],
                        "lowAlarm": -16.4,
                        "lowWarning": -14.0
                    },
                    "voltage": {
                        "readings": [{ "value": 3.31 }]
                    },
                    "biasCurrent": {
                        "readings": [{ "value": 42.5, "lane": 1 }],
                        "highWarning": 40.0,
                        "highAlarm": 80.0
                    },
                    "txPower": {
                        "readings": [{ "value": 3.2 }],
                        "highAlarm": 2.5
                    }
                },
                "rxPowerHistory": [
                    { "date": "2026-04-01", "avgDbm": -3.1, "sampleCount": 10 },
                    { "date": "2026-04-02", "avgDbm": -42.0, "sampleCount": 2 }
                ]
            },
            {
                "interfaceIndex": 3,
                "interfaceName": "Eth1/3",
                "isPresent": false,
                "health": "notDetected",
                "missingSince": "2026-04-02T10:00:00Z",
                "missingPolls": 4
            },
            {
                "interfaceIndex": 4,
                "interfaceName": "Eth1/4",
                "isPresent": true,
                "health": "portDisabled",
                "measurements": {
                    "rxPower": {
                        "readings": [{ "value": -40.0 }],
                        "thresholds": { "lowAlarm": 0.0, "highAlarm": 0.0 }
                    }
                }
            }
        ]);

        // Unfiltered: sorted NotDetected -> Alarm -> Healthy -> PortDisabled
        let (all, note) = format_transceiver_rows(Some(&snapshot), None, false);
        assert_eq!(all.len(), 4);
        assert!(note.contains("last poll"));
        assert_eq!(all[0]["port"], "Eth1/3");
        assert_eq!(all[0]["detected"], false);
        assert_eq!(all[0]["missingForPolls"], 4);
        assert_eq!(all[1]["port"], "Eth1/2");
        assert_eq!(all[1]["health"], "alarm");
        assert!(all[1]["issues"].as_array().is_some_and(|i| i
            .iter()
            .any(|x| x.as_str().is_some_and(|s| s.contains("Loss of signal")))
            && i.iter()
                .any(|x| x.as_str().is_some_and(|s| s.contains("low alarm")))
            && i.iter()
                .any(|x| x.as_str().is_some_and(|s| s.contains("high alarm")))
            && i.iter()
                .any(|x| x.as_str().is_some_and(|s| s.contains("high warning")))));
        assert_eq!(all[1]["rxPowerBestDayDbm"], json!(-3.1));
        assert_eq!(all[1]["rxPowerDropFromBestDayDb"], json!(38.9));
        assert_eq!(all[2]["port"], "Eth1/1");
        assert_eq!(all[2]["optic"], "FS SFP-10GLR-31, serial F111");
        assert_eq!(all[2]["rxPowerBestDayDbm"], json!(-3.0));
        assert_eq!(all[2]["rxPowerDropFromBestDayDb"], json!(1.5));
        assert_eq!(all[3]["port"], "Eth1/4");
        assert!(all[3].get("issues").is_none());

        // problemsOnly filters out Healthy and PortDisabled
        let (problems, _) = format_transceiver_rows(Some(&snapshot), None, true);
        assert_eq!(problems.len(), 2);

        // interfaceName matches interfaceAlias case-insensitively
        let (by_alias, _) = format_transceiver_rows(Some(&snapshot), Some("core-uplink"), false);
        assert_eq!(by_alias.len(), 1);
        assert_eq!(by_alias[0]["port"], "Eth1/2");

        // No match vs empty snapshot notes
        let (none, filter_note) = format_transceiver_rows(Some(&snapshot), Some("Eth9/9"), false);
        assert!(none.is_empty());
        assert_eq!(filter_note, "No transceiver matches the filters.");
        let (empty, empty_note) = format_transceiver_rows(None, None, false);
        assert!(empty.is_empty());
        assert!(empty_note.contains("ENTITY-SENSOR-MIB"));

        // Cover lowWarning, highWarning, txFault, txDisable, temperature/voltage alarms,
        // invalid history dates, and fallback ifIndex port naming
        let extra = json!([
            {
                "interfaceIndex": 9,
                "isPresent": true,
                "health": "warning",
                "faults": ["txFault", "txDisable", "customFault"],
                "measurements": {
                    "temperature": {
                        "readings": [{ "value": 82.0 }],
                        "highAlarm": 75.0,
                        "highWarning": 70.0,
                        "lowWarning": 0.0,
                        "lowAlarm": -5.0
                    },
                    "voltage": {
                        "readings": [{ "value": 3.05 }],
                        "lowWarning": 3.1,
                        "lowAlarm": 2.9
                    },
                    "rxPower": {
                        "readings": [{ "value": -15.0 }],
                        "lowWarning": -14.0,
                        "lowAlarm": -18.0
                    }
                },
                "rxPowerHistory": [
                    { "date": "not-a-date", "avgDbm": -5.0 },
                    { "date": "2026-04-01", "avgDbm": -15.0 }
                ]
            }
        ]);
        let (extra_rows, _) = format_transceiver_rows(Some(&extra), None, false);
        assert_eq!(extra_rows.len(), 1);
        assert_eq!(extra_rows[0]["port"], "ifIndex 9");
        assert_eq!(extra_rows[0]["health"], "warning");
        let issues_str = extra_rows[0]["issues"].to_string();
        assert!(issues_str.contains("high alarm"), "{issues_str}");
        assert!(issues_str.contains("low warning"), "{issues_str}");

        // Cover normalize_health variants, normalize_thresholds inverted/equal bounds, describe_optic variants
        for (raw, expected) in [
            (Some("notDetected"), "notDetected"),
            (Some("alarm"), "alarm"),
            (Some("warning"), "warning"),
            (Some("healthy"), "healthy"),
            (Some("notJudged"), "notJudged"),
            (Some("portDisabled"), "portDisabled"),
            (Some(""), "notJudged"),
            (Some("otherCustom"), "otherCustom"),
            (None, "notJudged"),
        ] {
            assert_eq!(canonical_health(raw, true).0, expected);
        }
        assert_eq!(canonical_health(Some("healthy"), false).0, "notDetected");
        let inverted = json!({
            "lowAlarm": 10.0,
            "highAlarm": 5.0,
            "lowWarning": 8.0,
            "highWarning": 4.0
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        assert!(normalize_thresholds(&inverted).is_none());
        let empty_t = Map::new();
        assert!(normalize_thresholds(&empty_t).is_none());
        assert_eq!(
            describe_optic(
                &json!({ "serialNumber": "SN-9" })
                    .as_object()
                    .cloned()
                    .unwrap_or_default()
            )
            .as_deref(),
            Some("serial SN-9")
        );
        assert!(describe_optic(&Map::new()).is_none());
    }
}
