use super::*;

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
) -> Option<String> {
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
            if wanted_path == "*" {
                for disk in disks {
                    let dpath = disk.get("diskPath").and_then(Value::as_str).unwrap_or("");
                    let pct = compute_disk_usage_percent(disk);
                    if let Some(res) = cmp_num(check_on, pct, parse_float(threshold), ft) {
                        return Some(format!("Disk {dpath}: {res}"));
                    }
                }
                return None;
            }
            let disk = find_disk_metric(disks, Some(wanted_path))?;
            let dpath = disk
                .get("diskPath")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(wanted_path);
            let pct = compute_disk_usage_percent(disk);
            cmp_num(check_on, pct, parse_float(threshold), ft)
                .map(|res| format!("Disk {dpath}: {res}"))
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
                    Some(format!("{subject} is executing."))
                }
                (extra_filter_type::IS_NOT_EXECUTING, ProcessPresence::NotRunning) => {
                    Some(format!("{subject} is not executing."))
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

pub(super) fn judge_incoming_email_filter(
    response: &Value,
    filter: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Option<String> {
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
            match ft {
                filter_type::RECEIVED_IN_MINUTES if silence <= minutes => Some(format!(
                    "Incoming email received in {window} minutes. It was received {} minutes ago.",
                    silence as i64
                )),
                filter_type::NOT_RECEIVED_IN_MINUTES if silence > minutes => Some(format!(
                    "Incoming email not received in {window} minutes. It was received {} minutes ago.",
                    silence as i64
                )),
                _ => None,
            }
        }
        extra_check_on::EMAIL_SUBJECT => {
            let s = response
                .get("emailSubject")
                .and_then(Value::as_str)
                .unwrap_or("");
            cmp_str(check_on, s, threshold, ft)
        }
        extra_check_on::EMAIL_FROM => {
            let s = response
                .get("emailFrom")
                .and_then(Value::as_str)
                .unwrap_or("");
            cmp_str(check_on, s, threshold, ft)
        }
        extra_check_on::EMAIL_TO => {
            let s = response
                .get("emailTo")
                .and_then(Value::as_str)
                .unwrap_or("");
            cmp_str(check_on, s, threshold, ft)
        }
        extra_check_on::EMAIL_BODY => {
            let s = response
                .get("emailBody")
                .and_then(Value::as_str)
                .unwrap_or("");
            cmp_str(check_on, s, threshold, ft)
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

pub(crate) fn interface_matches_scope(iface: &Value, scope: Option<&str>) -> bool {
    let Some(wanted) = scope.map(str::trim).filter(|s| !s.is_empty() && *s != "*") else {
        return true;
    };
    let name = iface
        .get("name")
        .or_else(|| iface.get("interfaceName"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let alias = iface
        .get("alias")
        .or_else(|| iface.get("interfaceAlias"))
        .and_then(Value::as_str)
        .unwrap_or("");
    name.eq_ignore_ascii_case(wanted) || alias.eq_ignore_ascii_case(wanted)
}

pub(super) fn interface_is_down(iface: &Value) -> Option<bool> {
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
pub(crate) fn row_index_of_scope(scope: &str) -> Option<&str> {
    let (prefix, index) = scope.split_at_checked("index:".len())?;
    prefix.eq_ignore_ascii_case("index:").then(|| index.trim())
}

pub(crate) fn snmp_table_row_matches(row: &Value, scope: Option<&str>) -> bool {
    let Some(wanted) = scope.map(str::trim).filter(|s| !s.is_empty() && *s != "*") else {
        return true;
    };
    let row_index = row.get("index").and_then(Value::as_str).unwrap_or("");
    if let Some(wanted) = row_index_of_scope(wanted) {
        return row_index == wanted;
    }
    let row_label = row.get("label").and_then(Value::as_str).unwrap_or("");
    let wanted = wanted.to_lowercase();
    [row_label, row_index]
        .iter()
        .any(|name| name.trim().to_lowercase() == wanted)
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

pub(super) fn cmp_table_cell(
    subject: &str,
    cell: &Value,
    threshold: Option<&Value>,
    ft: &str,
) -> Option<String> {
    let is_numeric_only = matches!(
        ft,
        filter_type::GREATER_THAN
            | filter_type::GREATER_THAN_OR_EQUAL_TO
            | filter_type::LESS_THAN
            | filter_type::LESS_THAN_OR_EQUAL_TO
    );
    if is_numeric_only {
        let num = cell
            .get("numeric")
            .and_then(Value::as_f64)
            .or_else(|| cell.get("raw").and_then(genuine_number))
            .or_else(|| genuine_number(cell));
        return cmp_num(subject, num, parse_float(threshold), ft);
    }

    let raw_str = cell
        .get("raw")
        .map(val_to_string)
        .unwrap_or_else(|| val_to_string(cell));
    let display_str = cell
        .get("display")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| raw_str.clone());

    if matches!(ft, filter_type::EQUAL_TO | filter_type::NOT_EQUAL_TO) {
        if let (Some(n), Some(t)) = (
            cell.get("numeric")
                .and_then(Value::as_f64)
                .or_else(|| cell.get("raw").and_then(genuine_number)),
            parse_float(threshold),
        ) {
            if let Some(res) = cmp_num(subject, Some(n), Some(t), ft) {
                return Some(res);
            }
            if ft == filter_type::NOT_EQUAL_TO {
                return None;
            }
        }
    }

    let is_negative = matches!(ft, filter_type::NOT_EQUAL_TO | filter_type::NOT_CONTAINS);
    if is_negative {
        let r_ok = cmp_str(subject, &raw_str, threshold, ft)?;
        let _d_ok = cmp_str(subject, &display_str, threshold, ft)?;
        Some(r_ok)
    } else {
        cmp_str(subject, &display_str, threshold, ft)
            .or_else(|| cmp_str(subject, &raw_str, threshold, ft))
    }
}

/// Whether a device's check says nothing of what `check_on` is about, nor lets the checks before
/// it say it (`SnmpMonitorCriteria.ts:559-583`): a trap is an event of its own, and a poll that
/// walked nothing - the device has no credentials, or was only pinged - knows nothing of a walk.
pub(crate) fn device_says_nothing_of(response: &Value, check_on: &str) -> bool {
    let has = |key: &str| response.get(key).is_some_and(|value| !value.is_null());
    let is_of_trap = matches!(
        check_on,
        extra_check_on::SNMP_TRAP_RECEIVED | extra_check_on::SNMP_TRAP_VARBIND
    );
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
    (has("snmpTrapResponse") && !is_of_trap) || (is_of_walk && !has("snmpResponse"))
}

pub(super) fn judge_network_device_filter(
    response: &Value,
    filter: &Map<String, Value>,
) -> Option<String> {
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
            judge_snmp_interface_filter(response, snmp, filter, check_on, ft, threshold)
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
            judge_snmp_transceiver_filter(snmp, filter, check_on, ft, threshold)
        }
        extra_check_on::SNMP_TRAP_RECEIVED => {
            let oid = trap
                .and_then(|t| t.get("trapOid"))
                .and_then(Value::as_str)
                .map(normalize_snmp_oid)?;
            let norm_threshold = threshold.map(|v| match v {
                Value::String(s) => Value::String(normalize_snmp_oid(s)),
                other => other.clone(),
            });
            cmp_str(check_on, &oid, norm_threshold.as_ref(), ft)
        }
        extra_check_on::SNMP_TRAP_VARBIND => {
            judge_snmp_trap_varbind_filter(trap, filter, check_on, ft, threshold)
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

fn judge_snmp_oid_filter(
    snmp: Option<&Value>,
    filter: &Map<String, Value>,
    check_on: &str,
    ft: &str,
    threshold: Option<&Value>,
) -> Option<String> {
    let target_oid = filter
        .get("snmpMonitorOptions")
        .and_then(|o| o.get("oid"))
        .and_then(Value::as_str)
        .map(normalize_snmp_oid)
        .filter(|s| !s.is_empty())?;
    let oids = snmp
        .and_then(|s| s.get("oidResponses"))
        .and_then(Value::as_array)?;
    let found = oids.iter().find(|o| {
        o.get("oid")
            .and_then(Value::as_str)
            .is_some_and(|oid| normalize_snmp_oid(oid) == target_oid)
    });
    match check_on {
        extra_check_on::SNMP_OID_EXISTS => {
            // An OID with `value: null` does NOT exist (`SnmpMonitorCriteria.ts`).
            let exists = found
                .and_then(|o| o.get("value"))
                .is_some_and(|v| !v.is_null());
            cmp_bool(check_on, Some(exists), ft)
        }
        extra_check_on::SNMP_OID_RATE => {
            let rate = found
                .and_then(|o| o.get("ratePerSecond"))
                .and_then(Value::as_f64);
            cmp_num(check_on, rate, parse_float(threshold), ft)
        }
        _ => {
            let val = found
                .and_then(|o| o.get("value"))
                .filter(|v| !v.is_null())?;
            if let (Some(n), Some(t)) = (genuine_number(val), parse_float(threshold)) {
                if let Some(res) = cmp_num(check_on, Some(n), Some(t), ft) {
                    return Some(res);
                }
                if matches!(
                    ft,
                    filter_type::GREATER_THAN
                        | filter_type::GREATER_THAN_OR_EQUAL_TO
                        | filter_type::LESS_THAN
                        | filter_type::LESS_THAN_OR_EQUAL_TO
                        | filter_type::EQUAL_TO
                        | filter_type::NOT_EQUAL_TO
                ) {
                    return None;
                }
            }
            cmp_str(check_on, &val_to_string(val), threshold, ft)
        }
    }
}

fn judge_snmp_interface_filter(
    response: &Value,
    snmp: Option<&Value>,
    filter: &Map<String, Value>,
    check_on: &str,
    ft: &str,
    threshold: Option<&Value>,
) -> Option<String> {
    if check_on == extra_check_on::SNMP_FIBRE_CHANNEL_COUNTER {
        let opts = filter.get("snmpMonitorOptions")?;
        let iface_scope = opts.get("interfaceName").and_then(Value::as_str);
        let counter = opts
            .get("fibreChannelCounter")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        let ifaces = snmp
            .and_then(|s| s.get("interfaces"))
            .and_then(Value::as_array)?;
        let worst = ifaces
            .iter()
            .filter(|i| interface_matches_scope(i, iface_scope))
            .filter_map(|i| {
                let val = i
                    .get("fibreChannel")
                    .and_then(|fc| fc.get("ratesPerSecond"))
                    .and_then(|r| r.get(counter))
                    .and_then(Value::as_f64)?;
                let name = i.get("name").and_then(Value::as_str).unwrap_or("interface");
                Some((name, val))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))?;
        return cmp_num(check_on, Some(worst.1), parse_float(threshold), ft)
            .map(|res| format!("Interface {} ({counter}): {res}", worst.0));
    }

    let iface_scope = filter
        .get("snmpMonitorOptions")
        .and_then(|o| o.get("interfaceName"))
        .and_then(Value::as_str);
    let ifaces = snmp
        .and_then(|s| s.get("interfaces"))
        .and_then(Value::as_array)?;
    let in_scope: Vec<&Value> = ifaces
        .iter()
        .filter(|iface| interface_matches_scope(iface, iface_scope))
        .collect();
    if in_scope.is_empty() {
        return None;
    }
    match check_on {
        extra_check_on::SNMP_INTERFACE_IS_DOWN => {
            let down_names: Vec<&str> = in_scope
                .iter()
                .filter(|i| interface_is_down(i) == Some(true))
                .map(|i| i.get("name").and_then(Value::as_str).unwrap_or("interface"))
                .collect();
            let any_down = !down_names.is_empty();
            let msg = cmp_bool(check_on, Some(any_down), ft)?;
            if any_down {
                Some(format!("Interface {}: {msg}", down_names.join(", ")))
            } else {
                Some(msg)
            }
        }
        extra_check_on::SNMP_INTERFACE_UTILIZATION => {
            if is_anomaly_filter_type(ft) {
                return judge_snmp_interface_utilization_anomaly(
                    response, snmp, &in_scope, filter, ft,
                );
            }
            let worst = in_scope
                .iter()
                .filter_map(|i| {
                    let val = i.get("utilizationPercent").and_then(Value::as_f64)?;
                    let name = i.get("name").and_then(Value::as_str).unwrap_or("interface");
                    Some((name, val))
                })
                .max_by(|a, b| a.1.total_cmp(&b.1))?;
            cmp_num(check_on, Some(worst.1), parse_float(threshold), ft)
                .map(|res| format!("Interface {}: {res}", worst.0))
        }
        extra_check_on::SNMP_INTERFACE_ERRORS => {
            let worst = in_scope
                .iter()
                .filter_map(|i| {
                    let val = i.get("errorsPerSecond").and_then(Value::as_f64)?;
                    let name = i.get("name").and_then(Value::as_str).unwrap_or("interface");
                    Some((name, val))
                })
                .max_by(|a, b| a.1.total_cmp(&b.1))?;
            cmp_num(check_on, Some(worst.1), parse_float(threshold), ft)
                .map(|res| format!("Interface {}: {res}", worst.0))
        }
        _ => None,
    }
}

/// Evaluates per-interface SNMP utilization anomalies (`SnmpMonitorCriteria.ts:210-310`),
/// comparing each in-scope interface against its own learned baseline and naming the
/// interface furthest outside its expected band.
fn judge_snmp_interface_utilization_anomaly(
    response: &Value,
    snmp: Option<&Value>,
    in_scope: &[&Value],
    filter: &Map<String, Value>,
    ft: &str,
) -> Option<String> {
    let baselines_map = response
        .get("snmpInterfaceBaselines")
        .or_else(|| snmp.and_then(|s| s.get("interfaceBaselines")))
        .and_then(Value::as_object);
    let anom = extract_anomaly_options(filter);
    let use_median_mad = anom.method.map(str::trim).is_some_and(|m| {
        m.eq_ignore_ascii_case("Median & MAD")
            || m.eq_ignore_ascii_case("MedianMad")
            || m.eq_ignore_ascii_case("Median + MAD")
    });

    let mut breaches: Vec<(&str, f64, String)> = Vec::new();
    for iface in in_scope {
        let Some(observed) = iface
            .get("utilizationPercent")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
        else {
            continue;
        };
        let name = iface
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("interface");
        let baseline_val = iface.get("utilizationBaseline").or_else(|| {
            baselines_map.and_then(|m| {
                m.get(name).or_else(|| {
                    m.iter()
                        .find(|(k, _)| k.trim().eq_ignore_ascii_case(name))
                        .map(|(_, v)| v)
                })
            })
        });
        let Some(baseline) = parse_learned_baseline(baseline_val) else {
            continue;
        };
        let Some(msg) = evaluate_anomaly_value_with_options(
            extra_check_on::SNMP_INTERFACE_UTILIZATION,
            observed,
            &baseline,
            ft,
            AnomalyEvalOptions {
                sensitivity: anom.sensitivity,
                method: anom.method,
                sigma_count: anom.sigma_count,
                min_samples: anom.min_samples,
                minimum_count: anom.minimum_count,
                allow_low: true,
                unit_scale_factor: 1.0,
            },
        ) else {
            continue;
        };

        let center = if use_median_mad {
            baseline.median.unwrap_or(baseline.mean)
        } else {
            baseline.mean
        };
        let raw_spread = if use_median_mad {
            baseline.mad.map(|m| m * 1.4826).unwrap_or(baseline.stddev)
        } else {
            baseline.stddev
        };
        let total_spread = (raw_spread * raw_spread + baseline.level_variance.max(0.0)).sqrt();
        let sigmas_away = if total_spread <= 1e-12 {
            f64::INFINITY
        } else {
            (observed - center).abs() / total_spread
        };
        breaches.push((name, sigmas_away, msg));
    }

    if breaches.is_empty() {
        return None;
    }
    breaches.sort_by(|a, b| b.1.total_cmp(&a.1));
    let (worst_name, _, worst_msg) = &breaches[0];
    let others = if breaches.len() > 1 {
        let extra_names: Vec<&str> = breaches[1..breaches.len().min(6)]
            .iter()
            .map(|(n, _, _)| *n)
            .collect();
        let ellipsis = if breaches.len() > 6 { ", …" } else { "" };
        format!(
            " {} more interface(s) are outside their own baselines too: {}{ellipsis}.",
            breaches.len() - 1,
            extra_names.join(", ")
        )
    } else {
        String::new()
    };
    Some(format!("Interface {worst_name}: {worst_msg}{others}"))
}

fn judge_snmp_table_filter(
    snmp: Option<&Value>,
    filter: &Map<String, Value>,
    check_on: &str,
    ft: &str,
    threshold: Option<&Value>,
) -> Option<String> {
    let opts = filter.get("snmpMonitorOptions")?;
    let table_key = opts
        .get("tableKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let row_scope = opts.get("tableRow").and_then(Value::as_str);
    let tables_val = snmp.and_then(|s| s.get("tables"))?;

    // Primary format: Node's `tables: Vec<SnmpTableSnapshot>` (`[{ key, columns, rows, failureCause }]`).
    if let Some(tables_arr) = tables_val.as_array() {
        let snapshot = tables_arr.iter().find(|t| {
            t.get("key")
                .and_then(Value::as_str)
                .is_some_and(|k| k.trim().eq_ignore_ascii_case(table_key))
        })?;
        if snapshot
            .get("failureCause")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
        {
            return None;
        }
        let all_rows = snapshot.get("rows").and_then(Value::as_array)?;
        let in_scope: Vec<&Value> = all_rows
            .iter()
            .filter(|r| snmp_table_row_matches(r, row_scope))
            .collect();

        return match check_on {
            extra_check_on::SNMP_TABLE_ROW_COUNT => cmp_num(
                check_on,
                Some(in_scope.len() as f64),
                parse_float(threshold),
                ft,
            ),
            extra_check_on::SNMP_TABLE_ROW_UNHEALTHY => {
                let status_col_oids: Vec<String> = snapshot
                    .get("columns")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|c| {
                        c.get("healthyValues")
                            .and_then(Value::as_array)
                            .is_some_and(|hv| !hv.is_empty())
                    })
                    .filter_map(|c| c.get("oid").and_then(Value::as_str).map(normalize_snmp_oid))
                    .collect();
                if status_col_oids.is_empty() || in_scope.is_empty() {
                    return None;
                }
                let mut unhealthy_labels: Vec<String> = Vec::new();
                for row in &in_scope {
                    let cells = row.get("cells").and_then(Value::as_object);
                    let is_bad = status_col_oids.iter().any(|col_oid| {
                        cells
                            .and_then(|c| c.iter().find(|(k, _)| normalize_snmp_oid(k) == *col_oid))
                            .and_then(|(_, cell)| cell.get("isHealthy"))
                            .and_then(Value::as_bool)
                            == Some(false)
                    });
                    if is_bad {
                        let label = row
                            .get("label")
                            .or_else(|| row.get("index"))
                            .and_then(Value::as_str)
                            .unwrap_or("row");
                        unhealthy_labels.push(label.to_string());
                    }
                }
                let any_unhealthy = !unhealthy_labels.is_empty();
                let msg = cmp_bool(check_on, Some(any_unhealthy), ft)?;
                if any_unhealthy {
                    Some(format!(
                        "Table {table_key} ({}): {msg}",
                        unhealthy_labels.join(", ")
                    ))
                } else {
                    Some(msg)
                }
            }
            _ => {
                let col_oid = opts
                    .get("tableColumnOid")
                    .and_then(Value::as_str)
                    .map(normalize_snmp_oid)
                    .filter(|s| !s.is_empty())?;
                for row in &in_scope {
                    let Some(cells) = row.get("cells").and_then(Value::as_object) else {
                        continue;
                    };
                    let Some((_, cell)) =
                        cells.iter().find(|(k, _)| normalize_snmp_oid(k) == col_oid)
                    else {
                        continue;
                    };
                    if let Some(res) = cmp_table_cell(check_on, cell, threshold, ft) {
                        let label = row
                            .get("label")
                            .or_else(|| row.get("index"))
                            .and_then(Value::as_str)
                            .unwrap_or("row");
                        return Some(format!("Table {table_key} ({label}): {res}"));
                    }
                }
                None
            }
        };
    }

    // Legacy map fallback (`tables: { [tableKey]: [{ isUnhealthy, ... }] }`).
    let rows = tables_val.get(table_key).and_then(Value::as_array)?;
    match check_on {
        extra_check_on::SNMP_TABLE_ROW_COUNT => cmp_num(
            check_on,
            Some(rows.len() as f64),
            parse_float(threshold),
            ft,
        ),
        extra_check_on::SNMP_TABLE_ROW_UNHEALTHY => {
            let unhealthy = rows
                .iter()
                .any(|r| r.get("isUnhealthy") == Some(&Value::Bool(true)));
            cmp_bool(check_on, Some(unhealthy), ft)
        }
        _ => {
            let col = opts.get("tableColumnOid").and_then(Value::as_str)?;
            for row in rows {
                if let Some(val) = row.get(col) {
                    if let Some(res) = cmp_table_cell(check_on, val, threshold, ft) {
                        return Some(res);
                    }
                }
            }
            None
        }
    }
}

fn judge_snmp_transceiver_filter(
    snmp: Option<&Value>,
    filter: &Map<String, Value>,
    check_on: &str,
    ft: &str,
    threshold: Option<&Value>,
) -> Option<String> {
    let opts = filter.get("snmpMonitorOptions");
    let iface_scope = opts
        .and_then(|o| o.get("interfaceName"))
        .and_then(Value::as_str);
    let transceivers = snmp
        .and_then(|s| s.get("transceivers"))
        .and_then(Value::as_array)?;
    let in_scope: Vec<&Value> = transceivers
        .iter()
        .filter(|t| interface_matches_scope(t, iface_scope))
        .collect();
    if in_scope.is_empty() {
        return None;
    }
    match check_on {
        extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED => {
            // Confirmed missing iff !isPresent && missingPolls >= 3 (`TRANSCEIVER_MISSING_CONFIRMATION_POLLS = 3`).
            let missing: Vec<&str> = in_scope
                .iter()
                .filter(|t| {
                    t.get("isPresent") == Some(&Value::Bool(false))
                        && t.get("missingPolls").and_then(Value::as_u64).unwrap_or(0) >= 3
                })
                .map(|t| {
                    t.get("interfaceName")
                        .and_then(Value::as_str)
                        .unwrap_or("transceiver")
                })
                .collect();
            let any_missing = !missing.is_empty();
            let msg = cmp_bool(check_on, Some(any_missing), ft)?;
            if any_missing {
                Some(format!("Transceiver {}: {msg}", missing.join(", ")))
            } else {
                Some(msg)
            }
        }
        extra_check_on::SNMP_TRANSCEIVER_ALARM | extra_check_on::SNMP_TRANSCEIVER_WARNING => {
            let judged: Vec<&Value> = in_scope
                .into_iter()
                .filter(|t| {
                    let h = t.get("health").and_then(Value::as_str).unwrap_or("").trim();
                    t.get("isPresent") != Some(&Value::Bool(false))
                        && !h.is_empty()
                        && !h.eq_ignore_ascii_case("portDisabled")
                        && !h.eq_ignore_ascii_case("notJudged")
                })
                .collect();
            if judged.is_empty() {
                return None;
            }
            let tripped: Vec<&str> = judged
                .iter()
                .filter(|t| {
                    let h = t.get("health").and_then(Value::as_str).unwrap_or("").trim();
                    if check_on == extra_check_on::SNMP_TRANSCEIVER_ALARM {
                        h.eq_ignore_ascii_case("alarm")
                    } else {
                        h.eq_ignore_ascii_case("alarm") || h.eq_ignore_ascii_case("warning")
                    }
                })
                .map(|t| {
                    t.get("interfaceName")
                        .and_then(Value::as_str)
                        .unwrap_or("transceiver")
                })
                .collect();
            let any_tripped = !tripped.is_empty();
            let msg = cmp_bool(check_on, Some(any_tripped), ft)?;
            if any_tripped {
                Some(format!("Transceiver {}: {msg}", tripped.join(", ")))
            } else {
                Some(msg)
            }
        }
        extra_check_on::SNMP_TRANSCEIVER_READING => {
            let kind = opts
                .and_then(|o| o.get("transceiverReading"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let mut vals: Vec<(&str, f64)> = Vec::new();
            for t in &in_scope {
                if t.get("isPresent") == Some(&Value::Bool(false))
                    || t.get("health")
                        .and_then(Value::as_str)
                        .is_some_and(|h| h.trim().eq_ignore_ascii_case("portDisabled"))
                {
                    continue;
                }
                let iname = t
                    .get("interfaceName")
                    .and_then(Value::as_str)
                    .unwrap_or("transceiver");
                if let Some(readings) = t
                    .get("measurements")
                    .and_then(|m| m.get(kind))
                    .and_then(|k| k.get("readings"))
                    .and_then(Value::as_array)
                {
                    for r in readings {
                        if let Some(v) = r.get("value").and_then(Value::as_f64) {
                            if v.is_finite() {
                                vals.push((iname, v));
                            }
                        }
                    }
                }
            }
            if vals.is_empty() {
                return None;
            }
            let pick_min = matches!(
                ft,
                filter_type::LESS_THAN | filter_type::LESS_THAN_OR_EQUAL_TO
            );
            let chosen = if pick_min {
                vals.into_iter().min_by(|a, b| a.1.total_cmp(&b.1))?
            } else {
                vals.into_iter().max_by(|a, b| a.1.total_cmp(&b.1))?
            };
            cmp_num(check_on, Some(chosen.1), parse_float(threshold), ft)
                .map(|res| format!("Transceiver {} ({kind}): {res}", chosen.0))
        }
        extra_check_on::SNMP_TRANSCEIVER_RX_DROP => {
            let mut drops: Vec<(&str, f64)> = Vec::new();
            for t in &in_scope {
                if t.get("isPresent") == Some(&Value::Bool(false))
                    || t.get("health")
                        .and_then(Value::as_str)
                        .is_some_and(|h| h.trim().eq_ignore_ascii_case("portDisabled"))
                {
                    continue;
                }
                let iname = t
                    .get("interfaceName")
                    .and_then(Value::as_str)
                    .unwrap_or("transceiver");
                let current_dbm = t
                    .pointer("/measurements/rxPower/readings")
                    .and_then(Value::as_array)
                    .and_then(|arr| {
                        arr.iter()
                            .filter_map(|r| r.get("value").and_then(Value::as_f64))
                            .filter(|v| v.is_finite())
                            .min_by(|a, b| a.total_cmp(b))
                    });
                // Canonical `TransceiverRxPowerHistory` object `{ firstDay, dailyAverageDbm, lastDaySamples }`
                // excludes today's slot (the final element) from the baseline peak (`TransceiverHealthUtil.ts:525-565`).
                // Legacy array shape `[{ date, avgDbm, sampleCount }]` is also accepted for backward compatibility.
                let best_daily = match t.get("rxPowerHistory") {
                    Some(Value::Object(obj)) => obj
                        .get("dailyAverageDbm")
                        .and_then(Value::as_array)
                        .filter(|arr| arr.len() > 1)
                        .and_then(|arr| {
                            arr[..arr.len() - 1]
                                .iter()
                                .filter_map(Value::as_f64)
                                .filter(|v| v.is_finite())
                                .max_by(|a, b| a.total_cmp(b))
                        }),
                    Some(Value::Array(hist)) => hist
                        .iter()
                        .filter_map(|d| {
                            d.get("avgDbm")
                                .or_else(|| d.get("averageDbm"))
                                .or_else(|| d.get("value"))
                                .and_then(Value::as_f64)
                                .filter(|v| v.is_finite())
                        })
                        .max_by(|a, b| a.total_cmp(b)),
                    _ => None,
                };
                if let (Some(curr), Some(best)) = (current_dbm, best_daily) {
                    drops.push((iname, best - curr));
                }
            }
            let worst = drops.into_iter().max_by(|a, b| a.1.total_cmp(&b.1))?;
            cmp_num(check_on, Some(worst.1), parse_float(threshold), ft)
                .map(|res| format!("Transceiver {}: {res}", worst.0))
        }
        _ => None,
    }
}

fn judge_snmp_trap_varbind_filter(
    trap: Option<&Value>,
    filter: &Map<String, Value>,
    check_on: &str,
    ft: &str,
    threshold: Option<&Value>,
) -> Option<String> {
    let varbinds = trap
        .and_then(|t| t.get("varbinds"))
        .and_then(Value::as_array)?;
    let target_oid = filter
        .get("snmpMonitorOptions")
        .and_then(|o| o.get("oid"))
        .and_then(Value::as_str)
        .map(normalize_snmp_oid)
        .filter(|s| !s.is_empty());
    let matching_vbs: Vec<&Value> = varbinds
        .iter()
        .filter(|vb| {
            let Some(ref scope) = target_oid else {
                return true;
            };
            vb.get("oid").and_then(Value::as_str).is_some_and(|raw| {
                let norm = normalize_snmp_oid(raw);
                norm == *scope || norm.starts_with(&format!("{scope}."))
            })
        })
        .collect();

    if ft == extra_filter_type::IS_EMPTY {
        let all_empty = matching_vbs.iter().all(|vb| {
            vb.get("value")
                .map(val_to_string)
                .is_none_or(|s| s.trim().is_empty())
        });
        return all_empty.then(|| format!("{check_on} is empty."));
    }
    if ft == extra_filter_type::IS_NOT_EMPTY {
        let any_non_empty = matching_vbs.iter().any(|vb| {
            vb.get("value")
                .map(val_to_string)
                .is_some_and(|s| !s.trim().is_empty())
        });
        return any_non_empty.then(|| format!("{check_on} is not empty."));
    }

    if matches!(ft, filter_type::NOT_EQUAL_TO | filter_type::NOT_CONTAINS) {
        if matching_vbs.is_empty() {
            return None;
        }
        let positive_ft = if ft == filter_type::NOT_EQUAL_TO {
            filter_type::EQUAL_TO
        } else {
            filter_type::CONTAINS
        };
        let any_positive = matching_vbs.iter().any(|vb| {
            vb.get("value")
                .and_then(|val| cmp_str(check_on, &val_to_string(val), threshold, positive_ft))
                .is_some()
        });
        return (!any_positive)
            .then(|| format!("No matching {check_on} matched the excluded value."));
    }

    for vb in matching_vbs {
        if let Some(val) = vb.get("value") {
            if let Some(res) = cmp_str(check_on, &val_to_string(val), threshold, ft) {
                return Some(res);
            }
        }
    }
    None
}

// ============================================================================
// 10. Probe Status
// ============================================================================

pub(super) fn judge_probe_status_filter(
    response: &Value,
    filter: &Map<String, Value>,
) -> Option<String> {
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
        // An evaluation from before the count was kept: the probes behind, from its probes
        // (`ProbeStatusMonitorUtil.getBehindProbeCount`).
        extra_check_on::PROBES_BEHIND => {
            count(["behindProbeCount", "probesBehindCount"]).or_else(|| {
                response
                    .get("probes")
                    .and_then(Value::as_array)
                    .map(|probes| {
                        probes
                            .iter()
                            .filter(|probe| {
                                probe.get("isConnected") == Some(&Value::Bool(true))
                                    && probe.get("isBehind") == Some(&Value::Bool(true))
                            })
                            .count() as f64
                    })
            })
        }
        _ => None,
    };
    cmp_num(check_on, val, threshold, ft)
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
    fn unknown_check_on_over_time_window_and_raw_table_cells_cover_edge_branches() {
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

        // SNMP table cell with `{ "raw": 42 }`
        assert!(cmp_table_cell(
            "c1",
            &json!({ "raw": 42 }),
            Some(&json!(10)),
            filter_type::GREATER_THAN
        )
        .is_some());
        assert!(cmp_table_cell(
            "c1",
            &json!(42),
            Some(&json!(10)),
            filter_type::GREATER_THAN
        )
        .is_some());
        assert!(cmp_table_cell(
            "c1",
            &json!({ "raw": "ok", "display": "OK" }),
            Some(&json!("ok")),
            filter_type::EQUAL_TO
        )
        .is_some());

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
