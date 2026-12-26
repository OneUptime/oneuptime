use super::optics::judge_optics;
use super::snmp_value::{asked_in_words, asked_text, SnmpValue};
use super::*;
use crate::snmp_tables::readable_row;
use ou_config::js;
use ou_network_events::device_text::readable_name;
use ou_network_events::rmon_alarm::RmonAlarm;
use ou_network_events::snmp_trap::noted_trap_interface;

// ============================================================================
// 7. Server Monitor (`#14430` Findings 2 & 3)
// ============================================================================

/// Normalizes a disk path or device string for case-insensitive, slash-normalized
/// comparison (`ServerMonitorCriteria.normalizeDiskPath`).
pub fn normalize_disk_path(raw: Option<&str>) -> String {
    let s = raw.unwrap_or("").trim().to_lowercase();
    if s == "/" {
        return "/".to_string();
    }
    let replaced = s.replace('\\', "/");
    let trimmed = replaced.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Converts a user-configured disk path (e.g. `C:\`, `/mnt/data/`) to the canonical
/// form reported by the infrastructure agent (`C:`, `/mnt/data`).
pub fn to_agent_disk_path(raw: Option<&str>) -> String {
    let replaced = raw.unwrap_or("").trim().replace('\\', "/");
    let trimmed = replaced.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".to_string();
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return trimmed.to_ascii_uppercase();
    }
    trimmed.to_string()
}

/// Finds a disk entry matching `wanted` first by normalized `diskPath`, falling back
/// to normalized `device` (e.g. `/dev/sda1`).
pub fn find_disk_metric<'a>(disks: &'a [Value], wanted: Option<&str>) -> Option<&'a Value> {
    let target = normalize_disk_path(wanted);
    if let Some(found) = disks.iter().find(|d| {
        d.get("diskPath")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some_and(|dp| normalize_disk_path(Some(dp)) == target)
    }) {
        return Some(found);
    }
    disks.iter().find(|d| {
        d.get("device")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some_and(|dev| normalize_disk_path(Some(dev)) == target)
    })
}

/// Computes disk usage percentage from `percentUsed`, `100 - percentFree`, or `used / total * 100`.
pub fn compute_disk_usage_percent(disk: &Value) -> Option<f64> {
    if let Some(pct) = disk
        .get("percentUsed")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
    {
        return Some(pct);
    }
    if let Some(free) = disk
        .get("percentFree")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
    {
        return Some((100.0 - free).clamp(0.0, 100.0));
    }
    let used = disk
        .get("used")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())?;
    let total = disk
        .get("total")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)?;
    Some((used / total) * 100.0)
}

/// Whether a server's check is that its agent has not reported (`onlyCheckRequestReceivedAt`).
/// What it carries is the last report, and says nothing of the server now.
pub(crate) fn is_only_missed(response: &Value) -> bool {
    response.get("onlyCheckRequestReceivedAt") == Some(&Value::Bool(true))
}

pub(super) fn judge_server_filter(
    response: &Value,
    filter: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Option<EvaluationText> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let threshold = filter.get("value");
    let metrics = response.get("basicInfrastructureMetrics");

    if check_on == "Is Online" {
        let offline_minutes = if truthy(filter.get("evaluateOverTime")) {
            filter
                .get("evaluateOverTimeOptions")
                .and_then(|v| v.get("timeValueInMinutes"))
                .and_then(|v| convert_to_number(Some(v)))
                .filter(|&m| m > 0.0)
                .unwrap_or(3.0)
        } else {
            3.0
        };
        let is_online = if let Some(b) = response.get("isOnline").and_then(Value::as_bool) {
            b
        } else if let Some(received) = date_at(response.get("requestReceivedAt")) {
            let checked_at = date_at(response.get("timeNow")).unwrap_or(now);
            (minutes_between(received, checked_at) as f64) < offline_minutes
        } else {
            false
        };
        return cmp_bool(check_on, Some(is_online), ft);
    }

    if is_only_missed(response) {
        return None;
    }

    match check_on {
        extra_check_on::CPU_USAGE_PERCENT => cmp_num(
            check_on,
            metrics
                .and_then(|m| m.pointer("/cpuMetrics/percentUsed"))
                .and_then(Value::as_f64),
            parse_float(threshold),
            ft,
        ),
        extra_check_on::CPU_IO_WAIT_PERCENT => {
            // Agent omits zero `timeIoWaitPercent` via `skip_serializing_if`; when `cpuMetrics`
            // is an object, missing `timeIoWaitPercent` counts as 0.0 (`ServerMonitorCriteria.ts:299`).
            let cpu_obj = metrics
                .and_then(|m| m.get("cpuMetrics"))
                .and_then(Value::as_object)?;
            let val = cpu_obj
                .get("timeIoWaitPercent")
                .or_else(|| cpu_obj.get("ioWaitPercent"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            cmp_num(check_on, Some(val), parse_float(threshold), ft)
        }
        extra_check_on::MEMORY_USAGE_PERCENT => cmp_num(
            check_on,
            metrics
                .and_then(|m| m.pointer("/memoryMetrics/percentUsed"))
                .and_then(Value::as_f64),
            parse_float(threshold),
            ft,
        ),
        extra_check_on::SWAP_USAGE_PERCENT => {
            let mem_obj = metrics
                .and_then(|m| m.get("memoryMetrics"))
                .and_then(Value::as_object)?;
            let val = mem_obj
                .get("swapPercentUsed")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            cmp_num(check_on, Some(val), parse_float(threshold), ft)
        }
        extra_check_on::LOAD_AVERAGE_1M => cmp_num(
            check_on,
            metrics
                .and_then(|m| {
                    m.pointer("/loadMetrics/load1")
                        .or_else(|| m.pointer("/loadMetrics/load1m"))
                })
                .and_then(Value::as_f64),
            parse_float(threshold),
            ft,
        ),
        extra_check_on::LOAD_AVERAGE_5M => cmp_num(
            check_on,
            metrics
                .and_then(|m| {
                    m.pointer("/loadMetrics/load5")
                        .or_else(|| m.pointer("/loadMetrics/load5m"))
                })
                .and_then(Value::as_f64),
            parse_float(threshold),
            ft,
        ),
        extra_check_on::LOAD_AVERAGE_15M => cmp_num(
            check_on,
            metrics
                .and_then(|m| {
                    m.pointer("/loadMetrics/load15")
                        .or_else(|| m.pointer("/loadMetrics/load15m"))
                })
                .and_then(Value::as_f64),
            parse_float(threshold),
            ft,
        ),
        extra_check_on::DISK_USAGE_PERCENT => {
            let disks = metrics
                .and_then(|m| m.get("diskMetrics"))
                .and_then(Value::as_array)?;
            let wanted_path = filter
                .get("serverMonitorOptions")
                .and_then(|o| o.get("diskPath"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("/");
            let judge = |disk: &Value| {
                let path = disk.get("diskPath").and_then(Value::as_str);
                let path = path.filter(|path| !path.is_empty()).unwrap_or(wanted_path);
                let named = (
                    on_disk(SentenceValue::term(check_on), path),
                    NumberStyle::default(),
                );
                let used = compute_disk_usage_percent(disk);
                cmp_named_num(named, used, parse_float(threshold), ft)
            };
            if wanted_path == EVERY_ENTITY {
                return disks.iter().find_map(judge);
            }
            judge(find_disk_metric(disks, Some(wanted_path))?)
        }
        extra_check_on::SERVER_PROCESS_NAME
        | extra_check_on::SERVER_PROCESS_COMMAND
        | extra_check_on::SERVER_PROCESS_PID => {
            let kind = ProcessFilterKind::of_written(check_on)?;
            let raw_wanted = threshold.map(val_to_string).unwrap_or_default();
            let wanted_norm = normalize_process_value(threshold.unwrap_or(&Value::Null));
            if wanted_norm.is_empty() {
                return None;
            }
            let procs = reported_processes(response)?;
            let process_count = metrics
                .and_then(|m| m.pointer("/hostMetrics/numProcesses"))
                .and_then(Value::as_f64);
            let presence = find_process(
                &procs,
                response.get("watchedProcesses"),
                process_count,
                kind,
                &wanted_norm,
            );
            let subject = match kind {
                ProcessFilterKind::Names => format!("Process {}", raw_wanted.trim()),
                ProcessFilterKind::Commands => {
                    format!("Process with command {}", raw_wanted.trim())
                }
                ProcessFilterKind::Pids => format!("Process with PID {}", raw_wanted.trim()),
            };
            match (ft, presence) {
                (extra_filter_type::IS_EXECUTING, ProcessPresence::Running) => {
                    Some(format!("{subject} is executing.").into())
                }
                (extra_filter_type::IS_NOT_EXECUTING, ProcessPresence::NotRunning) => {
                    Some(format!("{subject} is not executing.").into())
                }
                _ => None,
            }
        }
        other => {
            tracing::warn!(
                monitor_type = monitor_type::SERVER,
                check_on = other,
                filter_type = ft,
                "unrecognized server monitor criteria filter; skipping"
            );
            None
        }
    }
}

// ============================================================================
// 8. Incoming Email Monitor
// ============================================================================

/// A text of an email against a filter. Capitals do not count here, nor do blanks for Is Empty
/// (`IncomingEmailCriteria.evaluateStringCriteria`).
fn cmp_email_text(
    text: &str,
    actual: &str,
    threshold: Option<&Value>,
    ft: &str,
) -> Option<EvaluationText> {
    let is_there = !actual.trim().is_empty();
    let relation = match ft {
        extra_filter_type::IS_EMPTY => {
            return (!is_there).then(|| format!("{text} is empty.").into());
        }
        extra_filter_type::IS_NOT_EMPTY => {
            let value = || quoted(&Value::from(actual));
            return is_there.then(|| format!("{text} is not empty. Value: {}", value()).into());
        }
        filter_type::CONTAINS => "contains",
        filter_type::NOT_CONTAINS => "does not contain",
        filter_type::EQUAL_TO => "equals",
        filter_type::NOT_EQUAL_TO => "does not equal",
        extra_filter_type::STARTS_WITH => "starts with",
        extra_filter_type::ENDS_WITH => "ends with",
        _ => return None,
    };
    let expected = val_to_string(written_value(threshold)?);
    is_text_met(&actual.to_lowercase(), &expected.to_lowercase(), ft)
        .then(|| format!("{text} {relation} \"{expected}\".").into())
}

pub(super) fn judge_incoming_email_filter(
    response: &Value,
    filter: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Option<EvaluationText> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let threshold = filter.get("value");

    // During periodic incoming-email silence sweeps (`onlyCheckForIncomingEmailReceivedAt`),
    // only `Email Received At` is evaluated; content filters on the last email are skipped
    // (`IncomingEmailCriteria.ts:127-177`).
    if response
        .get("onlyCheckForIncomingEmailReceivedAt")
        .and_then(Value::as_bool)
        == Some(true)
        && check_on != extra_check_on::EMAIL_RECEIVED_AT
    {
        return None;
    }

    match check_on {
        extra_check_on::EMAIL_RECEIVED_AT => {
            let received_at = date_at(response.get("emailReceivedAt"))?;
            let checked_at = date_at(response.get("checkedAt")).unwrap_or(now);
            let minutes = heartbeat_minutes(threshold)?;
            let silence = minutes_between(received_at, checked_at) as f64;
            let window = js_number(minutes);
            let received = match ft {
                filter_type::RECEIVED_IN_MINUTES if silence <= minutes => "received",
                filter_type::NOT_RECEIVED_IN_MINUTES if silence > minutes => "not received",
                _ => return None,
            };
            Some(
                format!(
                    "Email {received} in {window} minutes. It was received {silence} minutes ago."
                )
                .into(),
            )
        }
        extra_check_on::EMAIL_SUBJECT => {
            let s = response
                .get("emailSubject")
                .and_then(Value::as_str)
                .unwrap_or("");
            cmp_email_text("Email subject", s, threshold, ft)
        }
        extra_check_on::EMAIL_FROM => {
            let s = response
                .get("emailFrom")
                .and_then(Value::as_str)
                .unwrap_or("");
            cmp_email_text("Email from", s, threshold, ft)
        }
        extra_check_on::EMAIL_TO => {
            let s = response
                .get("emailTo")
                .and_then(Value::as_str)
                .unwrap_or("");
            cmp_email_text("Email to", s, threshold, ft)
        }
        extra_check_on::EMAIL_BODY => {
            let s = response
                .get("emailBody")
                .and_then(Value::as_str)
                .unwrap_or("");
            cmp_email_text("Email body", s, threshold, ft)
        }
        _ => None,
    }
}

// ============================================================================
// 9. Network Device (SNMP + ICMP + Traps + Tables + Transceivers) (`#14428`)
// ============================================================================

/// Normalizes an SNMP OID by trimming whitespace and stripping any leading dots
/// (`SnmpOidListUtil.normalizeOid`).
pub fn normalize_snmp_oid(oid: &str) -> String {
    oid.trim().trim_start_matches('.').to_string()
}

/// The name of a port as filters compare it: whatever the capitals and the blanks around it, and
/// whether a probe wrote it as text or in hex (#17787).
pub(crate) fn name_as_key(name: &str) -> String {
    readable_name(name).trim().to_lowercase()
}

/// Whether a port, or the optic in it, is one that a filter names: by its name or its alias.
/// Without a name, or with "*", every one is.
pub(crate) fn interface_matches_scope(iface: &Value, scope: Option<&str>) -> bool {
    let Some(wanted) = scope.map(str::trim).filter(|s| !s.is_empty() && *s != "*") else {
        return true;
    };
    let wanted = name_as_key(wanted);
    names_of_interface(iface).any(|name| name == wanted)
}

/// The names that a filter finds a port under, or the optic in it.
pub(crate) fn names_of_interface(iface: &Value) -> impl Iterator<Item = String> + '_ {
    let fields = [("name", "interfaceName"), ("alias", "interfaceAlias")];
    fields.into_iter().filter_map(|(field, field_of_optic)| {
        let name = iface.get(field).or_else(|| iface.get(field_of_optic));
        name.and_then(Value::as_str).map(name_as_key)
    })
}

pub(crate) fn interface_is_down(iface: &Value) -> Option<bool> {
    let admin_up = iface.get("isAdministrativelyUp").and_then(Value::as_bool);
    let oper_up = iface.get("isOperationallyUp").and_then(Value::as_bool);
    if admin_up.is_some() || oper_up.is_some() {
        // Admin-down ports are intentionally off and MUST NOT count as failures!
        return Some(admin_up.unwrap_or(true) && !oper_up.unwrap_or(true));
    }
    if let Some(d) = iface.get("isDown").and_then(Value::as_bool) {
        return Some(d);
    }
    iface
        .get("operStatus")
        .and_then(Value::as_str)
        .map(|s| !s.eq_ignore_ascii_case("up"))
}

/// The index of the row a scope names by its index (`index:1.2`) and not by its name.
fn row_index_of_scope(scope: &str) -> Option<&str> {
    let (prefix, index) = scope.split_at_checked("index:".len())?;
    prefix.eq_ignore_ascii_case("index:").then(|| index.trim())
}

/// What a filter calls a row of a table.
#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) enum NameOfRow {
    Index(String),
    /// Its name, or its index in the place of one.
    Label(String),
}

impl NameOfRow {
    /// By its name, compared as that of a port is (`name_as_key`).
    fn label(name: &str) -> Self {
        Self::Label(readable_row(name).trim().to_lowercase())
    }

    /// The row that a scope names; `None` for one that names every row.
    pub(crate) fn of_scope(scope: &str) -> Option<Self> {
        let scope = Some(scope.trim()).filter(|scope| !scope.is_empty() && *scope != "*")?;
        Some(match row_index_of_scope(scope) {
            Some(index) => Self::Index(index.to_string()),
            None => Self::label(scope),
        })
    }
}

/// The names that a filter finds a row under.
pub(crate) fn names_of_table_row(row: &Value) -> Vec<NameOfRow> {
    let text = |field: &str| row.get(field).and_then(Value::as_str).unwrap_or("");
    let index = NameOfRow::Index(text("index").to_string());
    vec![
        index,
        NameOfRow::label(text("label")),
        NameOfRow::label(text("index")),
    ]
}

pub(crate) fn snmp_table_row_matches(row: &Value, scope: Option<&str>) -> bool {
    let wanted = scope.and_then(NameOfRow::of_scope);
    wanted.is_none_or(|wanted| names_of_table_row(row).contains(&wanted))
}

pub(super) fn genuine_number(val: &Value) -> Option<f64> {
    match val {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                t.parse::<f64>().ok().filter(|f| f.is_finite())
            }
        }
        _ => None,
    }
}

/// Whether `check_on` is about what a device sends on its own.
pub(crate) fn is_check_of_trap(check_on: &str) -> bool {
    matches!(
        check_on,
        extra_check_on::SNMP_TRAP_RECEIVED | extra_check_on::SNMP_TRAP_VARBIND
    )
}

/// Whether a device's check says nothing of what `check_on` is about, nor lets the checks before
/// it say it (`SnmpMonitorCriteria.ts:559-583`): a trap is an event of its own, and a poll that
/// walked nothing - the device has no credentials, or was only pinged - knows nothing of a walk.
pub(crate) fn device_says_nothing_of(response: &Value, check_on: &str) -> bool {
    let has = |key: &str| response.get(key).is_some_and(|value| !value.is_null());
    let is_of_walk = matches!(
        check_on,
        extra_check_on::SNMP_WALK_SUCCEEDING
            | extra_check_on::SNMP_RESPONSE_TIME
            | "Response Time (in ms)"
            | extra_check_on::SNMP_OID_EXISTS
            | extra_check_on::SNMP_OID_VALUE
            | extra_check_on::SNMP_OID_RATE
            | extra_check_on::SNMP_INTERFACE_IS_DOWN
            | extra_check_on::SNMP_INTERFACE_UTILIZATION
            | extra_check_on::SNMP_INTERFACE_ERRORS
            | extra_check_on::SNMP_FIBRE_CHANNEL_COUNTER
            | extra_check_on::SNMP_TABLE_VALUE
            | extra_check_on::SNMP_TABLE_ROW_COUNT
            | extra_check_on::SNMP_TABLE_ROW_UNHEALTHY
            | extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED
            | extra_check_on::SNMP_TRANSCEIVER_ALARM
            | extra_check_on::SNMP_TRANSCEIVER_WARNING
            | extra_check_on::SNMP_TRANSCEIVER_READING
            | extra_check_on::SNMP_TRANSCEIVER_RX_DROP
    );
    (has("snmpTrapResponse") && !is_check_of_trap(check_on)) || (is_of_walk && !has("snmpResponse"))
}

pub(super) fn judge_network_device_filter(
    response: &Value,
    filter: &Map<String, Value>,
) -> Option<EvaluationText> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let threshold = filter.get("value");
    let snmp = response.get("snmpResponse").filter(|v| !v.is_null());
    let ping = response.get("pingResponse").filter(|v| !v.is_null());
    let trap = response.get("snmpTrapResponse").filter(|v| !v.is_null());
    if device_says_nothing_of(response, check_on) {
        return None;
    }

    match check_on {
        extra_check_on::SNMP_IS_ONLINE | "Is Online" => {
            // Top-level `isOnline` ("answered ping OR SNMP walk succeeded") takes strict
            // precedence (`SnmpMonitorCriteria.ts:662-671`)!
            let online = response
                .get("isOnline")
                .and_then(Value::as_bool)
                .or_else(|| {
                    if response.get("isStalePoll") == Some(&Value::Bool(true)) {
                        Some(false)
                    } else {
                        snmp.and_then(|s| s.get("isOnline"))
                            .and_then(Value::as_bool)
                            .or_else(|| {
                                ping.and_then(|p| {
                                    p.get("isReachable")
                                        .or_else(|| p.get("isOnline"))
                                        .and_then(Value::as_bool)
                                })
                            })
                    }
                });
            cmp_bool(check_on, online, ft)
        }
        extra_check_on::SNMP_RESPONSE_TIME | "Response Time (in ms)" => {
            let rt = snmp
                .and_then(|s| s.get("responseTimeInMs"))
                .and_then(Value::as_f64)
                .or_else(|| response.get("responseTimeInMs").and_then(Value::as_f64));
            cmp_num(check_on, rt, parse_float(threshold), ft)
        }
        extra_check_on::ICMP_IS_REACHABLE => {
            let reachable = ping
                .and_then(|p| p.get("isReachable"))
                .and_then(Value::as_bool)
                .or_else(|| {
                    ping.and_then(|p| p.get("packetLossPercent"))
                        .and_then(Value::as_f64)
                        .map(|loss| loss < 100.0)
                });
            cmp_bool(check_on, reachable, ft)
        }
        extra_check_on::ICMP_RESPONSE_TIME => cmp_num(
            check_on,
            ping.and_then(|p| p.get("avgRoundTripTimeInMs"))
                .and_then(Value::as_f64),
            parse_float(threshold),
            ft,
        ),
        extra_check_on::ICMP_PACKET_LOSS => cmp_num(
            check_on,
            ping.and_then(|p| p.get("packetLossPercent"))
                .and_then(Value::as_f64),
            parse_float(threshold),
            ft,
        ),
        extra_check_on::SNMP_WALK_SUCCEEDING => {
            let ok = snmp
                .and_then(|s| s.get("isOnline").or_else(|| s.get("walkSucceeded")))
                .and_then(Value::as_bool);
            cmp_bool(check_on, ok, ft)
        }
        extra_check_on::SNMP_OID_EXISTS
        | extra_check_on::SNMP_OID_VALUE
        | extra_check_on::SNMP_OID_RATE => {
            judge_snmp_oid_filter(snmp, filter, check_on, ft, threshold)
        }
        extra_check_on::SNMP_INTERFACE_IS_DOWN
        | extra_check_on::SNMP_INTERFACE_UTILIZATION
        | extra_check_on::SNMP_INTERFACE_ERRORS
        | extra_check_on::SNMP_FIBRE_CHANNEL_COUNTER => {
            judge_snmp_interface_filter(snmp, filter, check_on, ft, threshold)
        }
        extra_check_on::SNMP_TABLE_ROW_COUNT
        | extra_check_on::SNMP_TABLE_VALUE
        | extra_check_on::SNMP_TABLE_ROW_UNHEALTHY => {
            judge_snmp_table_filter(snmp, filter, check_on, ft, threshold)
        }
        extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED
        | extra_check_on::SNMP_TRANSCEIVER_ALARM
        | extra_check_on::SNMP_TRANSCEIVER_WARNING
        | extra_check_on::SNMP_TRANSCEIVER_READING
        | extra_check_on::SNMP_TRANSCEIVER_RX_DROP => {
            judge_optics(snmp, filter, check_on, ft, threshold).map(EvaluationText::from)
        }
        extra_check_on::SNMP_TRAP_RECEIVED => {
            let trap = trap?;
            let oid = trap.get("trapOid").and_then(Value::as_str);
            let oid = oid.map(normalize_snmp_oid)?;
            // A filter that names no OID says nothing of a trap, also not that it is another one.
            let wanted = threshold.map(|v| normalize_snmp_oid(&val_to_string(v)));
            let wanted = wanted.filter(|wanted| !wanted.is_empty())?;
            let wanted = Value::String(wanted);
            cmp_str(check_on, &oid, Some(&wanted), ft).map(|_| reason_of_trap(trap, &oid).into())
        }
        extra_check_on::SNMP_TRAP_VARBIND => {
            judge_snmp_trap_varbind_filter(trap, filter, ft, threshold)
        }
        other => {
            tracing::warn!(
                monitor_type = monitor_type::NETWORK_DEVICE,
                check_on = other,
                filter_type = ft,
                "unrecognized network device criteria filter; skipping"
            );
            None
        }
    }
}

/// Why a trap of the OID that a criterion names opens an alert. An RMON alarm, which is how the
/// policy of a switch reports a port, says which counter crossed which threshold on which port.
fn reason_of_trap(trap: &Value, oid: &str) -> String {
    let sender = trap.get("sourceIpAddress").and_then(Value::as_str);
    let received = format!(
        "SNMP trap {oid} received from {}.",
        sender.unwrap_or("an unknown address")
    );
    let Some(alarm) = RmonAlarm::of(trap) else {
        return received;
    };
    let alarm = alarm.describe(&noted_trap_interface(trap));
    format!("Alarm: {alarm}. {received}")
}

/// A filter on one OID. What is found names the OID as the filter does, and as the device's list
/// does.
fn judge_snmp_oid_filter(
    snmp: Option<&Value>,
    filter: &Map<String, Value>,
    check_on: &str,
    ft: &str,
    threshold: Option<&Value>,
) -> Option<EvaluationText> {
    let asked = filter.get("snmpMonitorOptions")?.get("oid")?.as_str()?;
    let wanted = Some(normalize_snmp_oid(asked)).filter(|oid| !oid.is_empty())?;
    let answers = snmp?.get("oidResponses")?.as_array()?;
    let answer = answers.iter().find(|answer| {
        let oid = answer.get("oid").and_then(Value::as_str);
        oid.is_some_and(|oid| normalize_snmp_oid(oid) == wanted)
    });
    let value = answer
        .and_then(|answer| answer.get("value"))
        .filter(|value| !value.is_null());
    let name = answer.and_then(|answer| text_at(answer, "name"));
    let of_oid = |found: EvaluationText| {
        let name = name.unwrap_or(asked);
        format!("SNMP OID {asked} ({name}): {found}").into()
    };
    match check_on {
        // An OID without a value does not exist.
        extra_check_on::SNMP_OID_EXISTS => {
            cmp_bool(check_on, Some(value.is_some()), ft)?;
            Some(if value.is_some() {
                format!("SNMP OID {asked} exists and returned a value.").into()
            } else {
                format!("SNMP OID {asked} does not exist or returned no value.").into()
            })
        }
        extra_check_on::SNMP_OID_RATE => {
            let rate = answer.and_then(|answer| answer.get("ratePerSecond"));
            let rate = rate.and_then(Value::as_f64);
            cmp_num(check_on, rate, parse_float(threshold), ft).map(of_oid)
        }
        _ => {
            let value = value?;
            if let (Some(number), Some(limit)) = (genuine_number(value), parse_float(threshold)) {
                let found = cmp_num(check_on, Some(number), Some(limit), ft);
                let is_of_numbers = matches!(
                    ft,
                    filter_type::GREATER_THAN
                        | filter_type::GREATER_THAN_OR_EQUAL_TO
                        | filter_type::LESS_THAN
                        | filter_type::LESS_THAN_OR_EQUAL_TO
                        | filter_type::EQUAL_TO
                        | filter_type::NOT_EQUAL_TO
                );
                if found.is_some() || is_of_numbers {
                    return found.map(of_oid);
                }
            }
            cmp_str(check_on, &val_to_string(value), threshold, ft).map(of_oid)
        }
    }
}

/// A filter on the interfaces in its scope. Of a number it judges the interface that reads the
/// most, and what is found names it.
fn judge_snmp_interface_filter(
    snmp: Option<&Value>,
    filter: &Map<String, Value>,
    check_on: &str,
    ft: &str,
    threshold: Option<&Value>,
) -> Option<EvaluationText> {
    let options = filter.get("snmpMonitorOptions");
    let option = |name: &str| options?.get(name)?.as_str();
    let scope = option("interfaceName");
    let interfaces = snmp?.get("interfaces")?.as_array()?;
    let in_scope: Vec<&Value> = interfaces
        .iter()
        .filter(|interface| interface_matches_scope(interface, scope))
        .collect();
    if in_scope.is_empty() {
        // A port that the criteria asks for by its name, and that the device no longer has, is
        // down: the module it was on is gone, for instance.
        let gone = unlisted_port(snmp?, scope?).filter(|port| {
            check_on == extra_check_on::SNMP_INTERFACE_IS_DOWN
                && port.get("isGone") == Some(&Value::Bool(true))
        })?;
        cmp_bool(check_on, Some(true), ft)?;
        let down = device::which_are_down(&[device::port(gone)]);
        return Some(format!("{down} The device no longer lists it.").into());
    }
    let field = match check_on {
        extra_check_on::SNMP_INTERFACE_IS_DOWN => {
            let down = device::down(&in_scope);
            cmp_bool(check_on, Some(!down.is_empty()), ft)?;
            return Some(device::which_are_down(&down).into());
        }
        extra_check_on::SNMP_FIBRE_CHANNEL_COUNTER => {
            let (counter, title) = device::counter(option("fibreChannelCounter")?.trim())?;
            let (port, rate) = device::highest(in_scope, |port| device::rate_of(port, counter))?;
            let limit = parse_float(threshold);
            cmp_num(check_on, Some(rate), limit, ft)?;
            let (rate, limit) = (device::rate_in_words(rate), device::rate_in_words(limit?));
            let (port, relation) = (device::port(port), ft.to_lowercase());
            return Some(
                format!(
                    "Fibre Channel {title} on {port} is {rate} per second, {relation} {limit}."
                )
                .into(),
            );
        }
        extra_check_on::SNMP_INTERFACE_UTILIZATION => "utilizationPercent",
        extra_check_on::SNMP_INTERFACE_ERRORS => "errorsPerSecond",
        _ => return None,
    };
    let (busiest, value) = device::highest(in_scope, |interface| interface.get(field)?.as_f64())?;
    let found = cmp_num(check_on, Some(value), parse_float(threshold), ft)?;
    Some(about_series(&device::port(busiest), found))
}

/// The most of a varbind's value an incident's text repeats, in UTF-16 code units.
const MAX_VARBIND_LENGTH_IN_FINDING: usize = 200;

/// The varbinds in scope are those whose OID is the filter's or lies under it (an instance such
/// as `.0`), or all of them when it names none. A filter that says what a value is not (Not Equal
/// To, Not Contains, Is Empty) is met when no varbind in scope is that, so also by a trap that
/// carries none (`SnmpTableCriteria.evaluateTrapVarbind`).
fn judge_snmp_trap_varbind_filter(
    trap: Option<&Value>,
    filter: &Map<String, Value>,
    ft: &str,
    threshold: Option<&Value>,
) -> Option<EvaluationText> {
    let trap = trap?;
    let positive = match ft {
        filter_type::NOT_EQUAL_TO => filter_type::EQUAL_TO,
        filter_type::NOT_CONTAINS => filter_type::CONTAINS,
        extra_filter_type::IS_EMPTY => extra_filter_type::IS_NOT_EMPTY,
        other => other,
    };
    let is_negative = ft != positive;
    if is_negative && ft != extra_filter_type::IS_EMPTY && asked_text(threshold).is_none() {
        return None;
    }

    let scope = filter
        .get("snmpMonitorOptions")
        .and_then(|options| options.get("oid"))
        .and_then(Value::as_str)
        .map(normalize_snmp_oid)
        .filter(|oid| !oid.is_empty());
    let is_in_scope = |oid: &str| {
        scope.as_deref().is_none_or(|scope| {
            normalize_snmp_oid(oid)
                .strip_prefix(scope)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        })
    };
    let text_at = |value: &Value, key: &str| {
        let text = value.get(key).and_then(Value::as_str);
        text.unwrap_or_default().to_string()
    };
    let found = trap
        .get("varbinds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|varbind| {
            let value = varbind.get("value").map(val_to_string);
            (text_at(varbind, "oid"), value.unwrap_or_default())
        })
        .find(|(oid, value)| {
            is_in_scope(oid) && SnmpValue::of_text(value).meets(positive, threshold)
        });

    let finding = match (found, is_negative) {
        (Some((oid, value)), false) => {
            let shown = js::utf16_prefix(&value, MAX_VARBIND_LENGTH_IN_FINDING);
            let cut = if shown.len() < value.len() { "…" } else { "" };
            let asked = asked_in_words(ft, threshold);
            format!("varbind {oid} = \"{shown}{cut}\" {asked}")
        }
        (None, true) => {
            let under = scope.map(|oid| format!(" under {oid}")).unwrap_or_default();
            let asked = if ft == extra_filter_type::IS_EMPTY {
                "has a value".to_string()
            } else {
                asked_in_words(positive, threshold)
            };
            format!("no varbind{under} {asked}")
        }
        _ => return None,
    };
    let (trap_oid, source) = (text_at(trap, "trapOid"), text_at(trap, "sourceIpAddress"));
    Some(format!("SNMP trap {trap_oid} from {source}: {finding}.").into())
}

// ============================================================================
// 10. Probe Status
// ============================================================================

/// How many of the probes are behind: the count that the check kept or, for one from before it
/// was kept, read from its probes (`ProbeStatusMonitorUtil.getBehindProbeCount`).
pub(crate) fn behind_probe_count(response: &Value) -> Option<f64> {
    let kept = ["behindProbeCount", "probesBehindCount"]
        .iter()
        .find_map(|name| response.get(*name).and_then(Value::as_f64));
    kept.or_else(|| {
        let probes = response.get("probes")?.as_array()?;
        let says = |probe: &Value, what: &str| probe.get(what) == Some(&Value::Bool(true));
        let behind = probes
            .iter()
            .filter(|probe| says(probe, "isConnected") && says(probe, "isBehind"));
        Some(behind.count() as f64)
    })
}

pub(super) fn judge_probe_status_filter(
    response: &Value,
    filter: &Map<String, Value>,
) -> Option<EvaluationText> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let threshold = parse_float(filter.get("value"));

    // Node's names (`ProbeStatusMonitorResponse`), then the ones this server once wrote.
    let count = |names: [&str; 2]| {
        names
            .iter()
            .find_map(|name| response.get(*name).and_then(Value::as_f64))
    };
    let val = match check_on {
        extra_check_on::CONNECTED_PROBES => count(["connectedProbeCount", "connectedProbesCount"]),
        extra_check_on::DISCONNECTED_PROBES => {
            count(["disconnectedProbeCount", "disconnectedProbesCount"])
        }
        extra_check_on::PROBES_BEHIND => behind_probe_count(response),
        _ => None,
    };
    let found = cmp_num(check_on, val, threshold, ft)?;
    Some(match probes::described(response) {
        Some(probes) => format!("{found} {probes}").into(),
        None => found,
    })
}

#[cfg(test)]
mod infra_and_network_unit_tests {
    use super::*;
    use serde_json::json;

    /// The sixth byte of "Fan-1ü" is inside its last letter: the check that read the name as an
    /// index was cut there and failed.
    #[test]
    fn a_table_row_is_found_by_its_name_in_any_language_or_by_its_index() {
        let row = json!({ "index": "1.2", "label": " Fan-1ü " });
        for (scope, is_found) in [
            ("Fan-1ü", true),
            ("FAN-1Ü", true),
            ("Fan-2ü", false),
            ("ü", false),
            ("1.2", true),
            ("index:1.2", true),
            ("Index: 1.2", true),
            ("index:1.20", false),
            ("index:", false),
            ("*", true),
            (" ", true),
        ] {
            assert_eq!(
                snmp_table_row_matches(&row, Some(scope)),
                is_found,
                "scope {scope:?}"
            );
        }
    }

    #[test]
    fn unknown_check_on_and_over_time_window_cover_edge_branches() {
        let mut f = Map::new();
        f.insert("checkOn".to_string(), json!("Unknown Server Field"));
        f.insert("filterType".to_string(), json!("True"));
        f.insert(
            "evaluateOverTimeOptions".to_string(),
            json!({ "timeValueInMinutes": 10 }),
        );
        assert!(judge_server_filter(&json!({}), &f, Utc::now()).is_none());
        assert!(judge_network_device_filter(&json!({}), &f).is_none());
        assert!(judge_probe_status_filter(&json!({}), &f).is_none());

        // Probe status behind count fallback from `probes` array when `behindProbeCount` absent
        let mut ps_f = Map::new();
        ps_f.insert("checkOn".to_string(), json!(extra_check_on::PROBES_BEHIND));
        ps_f.insert("filterType".to_string(), json!(filter_type::EQUAL_TO));
        ps_f.insert("value".to_string(), json!(1));
        let ps_res = judge_probe_status_filter(
            &json!({
                "probes": [
                    { "isConnected": true, "isBehind": true },
                    { "isConnected": false, "isBehind": true }
                ]
            }),
            &ps_f,
        );
        assert!(ps_res.is_some());

        // Server Is Online with evaluateOverTimeOptions.timeValueInMinutes
        let now = Utc::now();
        let old = now - chrono::Duration::minutes(10);
        let srv_filter = json!({
            "checkOn": "Is Online",
            "filterType": "False",
            "evaluateOverTime": true,
            "evaluateOverTimeOptions": { "timeValueInMinutes": 5 }
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        assert!(judge_server_filter(
            &json!({ "requestReceivedAt": old.to_rfc3339(), "timeNow": now.to_rfc3339() }),
            &srv_filter,
            now
        )
        .is_some());
    }
}
