//! What a poll of a network device found.

use super::*;
use crate::criteria::words::numbers::hundredths;
use crate::criteria::words::quoted::cut;
use crate::criteria_types::{
    interface_is_down, interface_matches_scope, normalize_snmp_oid, snmp_table_row_matches,
    EVERY_ENTITY,
};
use crate::snmp_transceivers::TRANSCEIVER_MISSING_CONFIRMATION_POLLS;
use ou_config::js::number_to_string;
use ou_sandbox::js::builtins::format_number_to_fixed;

/// How many rows, ports or varbinds a sentence names.
const LISTED_PARTS: usize = 5;
/// How much of a varbind's value a sentence shows.
const VARBIND_CHARS: usize = 120;
/// An optic that reads this little gets no light at all.
const NO_LIGHT_DBM: f64 = -40.0;
const NO_BREAK_SPACE: char = '\u{00A0}';

pub(super) fn observed(judged: Judged<'_>) -> Option<EvaluationText> {
    let text = match judged.check_on() {
        extra_check_on::SNMP_IS_ONLINE => reachability(judged),
        extra_check_on::SNMP_WALK_SUCCEEDING => walk(judged),
        extra_check_on::SNMP_RESPONSE_TIME => match judged.number("/snmpResponse/responseTimeInMs")
        {
            Some(time) => format!("SNMP response time was {}ms.", hundredths(time)),
            None => "SNMP response time was not recorded.".to_string(),
        },
        extra_check_on::ICMP_IS_REACHABLE
        | extra_check_on::ICMP_RESPONSE_TIME
        | extra_check_on::ICMP_PACKET_LOSS => ping(judged),
        extra_check_on::SNMP_OID_EXISTS
        | extra_check_on::SNMP_OID_VALUE
        | extra_check_on::SNMP_OID_RATE => oid(judged),
        extra_check_on::SNMP_INTERFACE_IS_DOWN
        | extra_check_on::SNMP_INTERFACE_UTILIZATION
        | extra_check_on::SNMP_INTERFACE_ERRORS => interfaces(judged),
        extra_check_on::SNMP_FIBRE_CHANNEL_COUNTER => fibre_channel(judged),
        extra_check_on::SNMP_TABLE_VALUE
        | extra_check_on::SNMP_TABLE_ROW_COUNT
        | extra_check_on::SNMP_TABLE_ROW_UNHEALTHY => table(judged),
        extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED
        | extra_check_on::SNMP_TRANSCEIVER_ALARM
        | extra_check_on::SNMP_TRANSCEIVER_WARNING
        | extra_check_on::SNMP_TRANSCEIVER_READING
        | extra_check_on::SNMP_TRANSCEIVER_RX_DROP => optics(judged)?,
        extra_check_on::SNMP_TRAP_RECEIVED | extra_check_on::SNMP_TRAP_VARBIND => trap(judged),
        _ => return None,
    };
    Some(text.into())
}

/// What the criteria says of the part of the device it is about.
fn option<'a>(judged: Judged<'a>, name: &str) -> Option<&'a str> {
    let options = judged.filter.get("snmpMonitorOptions");
    let option = options?.get(name)?.as_str()?.trim();
    (!option.is_empty()).then_some(option)
}

fn list<'a>(judged: Judged<'a>, pointer: &str) -> Option<&'a [Value]> {
    let list = judged.at(pointer)?.as_array()?;
    Some(list.as_slice())
}

fn text_of<'a>(value: &'a Value, field: &str) -> Option<&'a str> {
    let text = value.get(field)?.as_str()?.trim();
    (!text.is_empty()).then_some(text)
}

/// Whether a poll that failed never left the probe: it says nothing of the device then.
fn is_of_the_probe(cause: &str) -> bool {
    ["This probe ", "ICMP ping is not usable on this probe"]
        .iter()
        .any(|start| cause.starts_with(start))
}

/// Whether the device answered its ping or its walk: one without credentials is only pinged.
fn reachability(judged: Judged<'_>) -> String {
    let is_online = judged.at("/isOnline").and_then(Value::as_bool);
    match (is_online, judged.cause("/failureCause")) {
        (None, _) => "Device reachability was not recorded.".to_string(),
        (Some(true), _) => "Device is reachable (answered ping or SNMP).".to_string(),
        (_, Some(cause)) if is_of_the_probe(&cause) => {
            format!("Device could not be checked from this probe: {cause}")
        }
        (_, Some(cause)) => format!("Device is unreachable by ping and SNMP: {cause}"),
        (_, None) => "Device is unreachable by ping and SNMP.".to_string(),
    }
}

fn walk(judged: Judged<'_>) -> String {
    if judged.at("/snmpResponse").is_none() {
        return "No SNMP walk ran on this poll (the device is only pinged).".to_string();
    }
    if truthy(judged.at("/snmpResponse/isOnline")) {
        return "SNMP walk succeeded.".to_string();
    }
    match judged.cause("/snmpResponse/failureCause") {
        Some(cause) => format!("SNMP walk failed: {cause}"),
        None => "SNMP walk failed.".to_string(),
    }
}

fn ping(judged: Judged<'_>) -> String {
    if judged.at("/pingResponse").is_none() {
        return "The device's ping was not recorded on this poll.".to_string();
    }
    let loss = judged.number("/pingResponse/packetLossPercent");
    let is_reachable = judged
        .at("/pingResponse/isReachable")
        .and_then(Value::as_bool);
    let is_reachable = is_reachable.unwrap_or_else(|| loss.is_some_and(|loss| loss < 100.0));
    match judged.check_on() {
        extra_check_on::ICMP_PACKET_LOSS => match loss {
            Some(loss) => format!("ICMP packet loss was {}%.", hundredths(loss)),
            None => "ICMP packet loss was not recorded.".to_string(),
        },
        extra_check_on::ICMP_RESPONSE_TIME => {
            match judged.number("/pingResponse/avgRoundTripTimeInMs") {
                Some(time) if is_reachable => {
                    format!("ICMP response time was {}ms.", hundredths(time))
                }
                // A connection that was made in place of the ping has no time of an echo.
                _ if is_reachable || judged.at("/pingFallback").is_some() => {
                    "ICMP response time was not recorded.".to_string()
                }
                _ => "No echo came back, so the ping has no response time.".to_string(),
            }
        }
        _ if is_reachable => "Device answered ping (ICMP).".to_string(),
        _ => {
            // Beside a walk, the poll's own cause is about SNMP.
            let was_walked = judged.at("/snmpResponse").is_some();
            let cause = judged
                .cause("/pingResponse/failureCause")
                .or_else(|| judged.cause("/failureCause").filter(|_| !was_walked));
            match cause {
                Some(cause) if is_of_the_probe(&cause) => {
                    format!("The device's ping could not be sent from this probe: {cause}")
                }
                Some(cause) => format!("Device did not answer ping (ICMP): {cause}"),
                None => "Device did not answer ping (ICMP).".to_string(),
            }
        }
    }
}

/// A number with two digits after the point at most: 1200, 4.5.
fn reading(value: &Value) -> String {
    match value.as_f64() {
        Some(number) => number_to_string((number * 100.0).round() / 100.0),
        None => js_string(value),
    }
}

fn oid(judged: Judged<'_>) -> String {
    let asks_whether_it_exists = judged.check_on() == extra_check_on::SNMP_OID_EXISTS;
    let Some(asked) = option(judged, "oid") else {
        let hint = " Pick one from the OID dropdown in the criteria editor.";
        let hint = if asks_whether_it_exists { "" } else { hint };
        return format!("No OID is configured on this criteria.{hint}");
    };
    if judged.at("/snmpResponse").is_none() {
        return format!("SNMP response for OID {asked} was unavailable.");
    }
    let wanted = normalize_snmp_oid(asked);
    let answers = list(judged, "/snmpResponse/oidResponses").unwrap_or_default();
    let answer = answers
        .iter()
        .find(|answer| text_of(answer, "oid").is_some_and(|oid| normalize_snmp_oid(oid) == wanted));
    let value = answer.and_then(|answer| answer.get("value"));
    let value = value.filter(|value| !value.is_null()).map(reading);
    let kind = answer.and_then(|answer| text_of(answer, "type"));
    let kind = kind.unwrap_or("unknown type");
    if asks_whether_it_exists {
        return match value {
            Some(value) => format!("SNMP OID {asked} returned {value} ({kind})."),
            None => format!("SNMP OID {asked} did not return a value."),
        };
    }
    let Some(answer) = answer else {
        return format!("SNMP OID {asked} was not returned by the device.");
    };
    let label = match text_of(answer, "name") {
        Some(name) => format!("{name} ({asked})"),
        None => asked.to_string(),
    };
    if judged.check_on() == extra_check_on::SNMP_OID_VALUE {
        return match value {
            Some(value) => format!("SNMP OID {label} value was {value} ({kind})"),
            None => format!("SNMP OID {asked} returned no value ({kind})."),
        };
    }
    if !kind.starts_with("Counter") {
        return format!("SNMP OID {label} is not a counter ({kind}), so it has no rate.");
    }
    match answer.get("ratePerSecond").filter(|rate| rate.is_number()) {
        Some(rate) => format!("SNMP OID {label} grew {} per second.", reading(rate)),
        None => format!(
            "SNMP OID {label} has no rate yet: it needs two polls, and a counter that went back \
             (wrapped, or the device restarted) starts again."
        ),
    }
}

/// How the port, or the optic in it, is called.
pub(in crate::criteria) fn port(part: &Value) -> String {
    let name = text_of(part, "name").or_else(|| text_of(part, "interfaceName"));
    let name = name.map(str::to_string).unwrap_or_else(|| {
        let index = part.get("interfaceIndex").map(js_string);
        format!("interface {}", index.unwrap_or_default())
    });
    let alias = text_of(part, "alias").or_else(|| text_of(part, "interfaceAlias"));
    match alias.filter(|alias| *alias != name) {
        Some(alias) => format!("{name} ({alias})"),
        None => name,
    }
}

/// The part of the device that reads the most, and what it reads.
pub(in crate::criteria) fn highest<'a>(
    parts: impl IntoIterator<Item = &'a Value>,
    read: impl Fn(&Value) -> Option<f64>,
) -> Option<(&'a Value, f64)> {
    let parts = parts.into_iter();
    let readings = parts.filter_map(|part| Some((part, read(part)?)));
    readings.reduce(|highest, next| if next.1 > highest.1 { next } else { highest })
}

/// Node says nothing of these: which ports are down, and which one is the busiest.
fn interfaces(judged: Judged<'_>) -> String {
    let scope = option(judged, "interfaceName");
    let Some(all) = list(judged, "/snmpResponse/interfaces") else {
        return "The device's interfaces were not read on this poll.".to_string();
    };
    let of_scope = |interface: &&Value| interface_matches_scope(interface, scope);
    let interfaces: Vec<&Value> = all.iter().filter(of_scope).collect();
    if interfaces.is_empty() {
        return match scope {
            Some(name) if name != EVERY_ENTITY => format!("The device has no interface {name}."),
            _ => "The device reports no interfaces.".to_string(),
        };
    }
    let (what, field, unit, the_most) = match judged.check_on() {
        extra_check_on::SNMP_INTERFACE_UTILIZATION => {
            ("utilization was", "utilizationPercent", "%", "the highest")
        }
        extra_check_on::SNMP_INTERFACE_ERRORS => {
            ("errors were", "errorsPerSecond", " per second", "the most")
        }
        _ => {
            let down = down(&interfaces);
            return match interfaces.as_slice() {
                [only] if down.is_empty() => format!("Interface {} is not down.", port(only)),
                _ => which_are_down(&down),
            };
        }
    };
    let read = |interface: &Value| interface.get(field).and_then(Value::as_f64);
    match highest(interfaces.iter().copied(), read) {
        Some((interface, value)) => {
            let of = match interfaces.len() {
                1 => String::new(),
                count => format!(", {the_most} of {count} interfaces"),
            };
            let value = reading(&Value::from(value));
            format!("Interface {what} {value}{unit} on {}{of}.", port(interface))
        }
        None => {
            "No interface in scope has a rate yet: it needs two polls, and a counter that went \
                 back (wrapped, or the device restarted) starts again."
                .to_string()
        }
    }
}

/// The names of the interfaces that are down. One that is switched off is not.
pub(in crate::criteria) fn down(interfaces: &[&Value]) -> Vec<String> {
    let interfaces = interfaces.iter().copied();
    let down = interfaces.filter(|interface| interface_is_down(interface) == Some(true));
    down.map(port).collect()
}

pub(in crate::criteria) fn which_are_down(down: &[String]) -> String {
    match down.len() {
        0 => "All administratively enabled interfaces are up.".to_string(),
        count => format!("{count} interface(s) down: {}.", listed(down)),
    }
}

/// How the counters of a Fibre Channel port are called in a sentence.
const FIBRE_CHANNEL_COUNTERS: [(&str, &str); 9] = [
    ("crcErrors", "crc errors"),
    ("invalidTransmissionWords", "invalid transmission words"),
    ("linkFailures", "link failures"),
    ("lossOfSync", "loss of sync"),
    ("lossOfSignal", "loss of signal"),
    ("discards", "discards"),
    ("timeoutDiscards", "timeout discards"),
    ("creditLoss", "credit loss"),
    ("bbCreditZero", "bb credit zero"),
];

/// The counter a filter asks for, and how it is called in a sentence.
pub(in crate::criteria) fn counter(asked: &str) -> Option<(&'static str, &'static str)> {
    let mut counters = FIBRE_CHANNEL_COUNTERS.into_iter();
    counters.find(|(counter, _)| *counter == asked)
}

/// How fast a counter of a Fibre Channel port grew since the poll before.
pub(in crate::criteria) fn rate_of(port: &Value, counter: &str) -> Option<f64> {
    let rates = port.pointer("/fibreChannel/ratesPerSecond")?;
    rates.get(counter)?.as_f64()
}

/// A rate with four digits after the point at most: 0.0033, 2, 12.5.
pub(in crate::criteria) fn rate_in_words(rate: f64) -> String {
    number_to_string((rate * 10_000.0).round() / 10_000.0)
}

fn fibre_channel(judged: Judged<'_>) -> String {
    let Some((counter, title)) = option(judged, "fibreChannelCounter").and_then(counter) else {
        return "No Fibre Channel counter is chosen on this criteria. Pick one in the criteria \
                editor."
            .to_string();
    };
    let scope = option(judged, "interfaceName");
    let interfaces = list(judged, "/snmpResponse/interfaces").unwrap_or_default();
    let of_scope = |interface: &&Value| interface_matches_scope(interface, scope);
    let ports: Vec<&Value> = interfaces
        .iter()
        .filter(|interface| truthy(interface.get("fibreChannel")))
        .collect();
    if ports.is_empty() {
        return "The device reported no Fibre Channel ports on this poll.".to_string();
    }
    let read = |port: &Value| rate_of(port, counter);
    match highest(ports.into_iter().filter(of_scope), read) {
        Some((interface, rate)) => format!(
            "Fibre Channel {title}: highest on {}, {} per second.",
            port(interface),
            rate_in_words(rate)
        ),
        None => format!(
            "No port has a rate for Fibre Channel {title} yet: it needs two polls, and a counter \
             that went back (wrapped, or the switch's counters were cleared) starts again."
        ),
    }
}

fn table(judged: Judged<'_>) -> String {
    let Some(key) = option(judged, "tableKey") else {
        return "No SNMP table is configured on this criteria. Pick one in the criteria editor."
            .to_string();
    };
    let mut tables = list(judged, "/snmpResponse/tables")
        .unwrap_or_default()
        .iter();
    let is_wanted =
        |table: &&Value| text_of(table, "key").is_some_and(|known| known.eq_ignore_ascii_case(key));
    let Some(table) = tables.find(is_wanted) else {
        return format!("SNMP table {key} was not walked on this poll.");
    };
    let name = text_of(table, "name").unwrap_or(key);
    if let Some(cause) = text_of(table, "failureCause") {
        let cause = why_it_failed(cause);
        return format!("SNMP table {name} could not be walked: {cause}");
    }
    let scope = option(judged, "tableRow");
    let rows = table.get("rows").and_then(Value::as_array);
    let rows: Vec<&Value> = rows
        .into_iter()
        .flatten()
        .filter(|row| snmp_table_row_matches(row, scope))
        .collect();
    let count = rows.len();
    match judged.check_on() {
        extra_check_on::SNMP_TABLE_ROW_COUNT => {
            return format!("SNMP table {name} had {count} row(s).");
        }
        extra_check_on::SNMP_TABLE_ROW_UNHEALTHY => {
            let is_unhealthy = |row: &&&Value| {
                let cells = row.get("cells").and_then(Value::as_object);
                let mut cells = cells.into_iter().flatten();
                cells.any(|(_, cell)| cell.get("isHealthy") == Some(&Value::Bool(false)))
            };
            let unhealthy = rows.iter().filter(is_unhealthy).count();
            return format!(
                "SNMP table {name} had {count} row(s) in scope, {unhealthy} of them unhealthy."
            );
        }
        _ => {}
    }
    let asked = option(judged, "tableColumnOid");
    let wanted = asked.map(normalize_snmp_oid);
    let is_wanted = |oid: &str| Some(normalize_snmp_oid(oid)) == wanted;
    let columns = table.get("columns").and_then(Value::as_array);
    let mut columns = columns.into_iter().flatten();
    let column = columns.find(|column| text_of(column, "oid").is_some_and(is_wanted));
    let Some(column) = column else {
        let asked = asked.unwrap_or("(none selected)");
        return format!("SNMP table {name} has no column {asked}.");
    };
    if rows.is_empty() {
        return format!("SNMP table {name} had no rows in scope.");
    }
    let shown = rows.iter().take(LISTED_PARTS).map(|row| {
        let cells = row.get("cells").and_then(Value::as_object);
        let cell = cells.and_then(|cells| cells.iter().find(|(oid, _)| is_wanted(oid)));
        let shown = cell.and_then(|(_, cell)| text_of(cell, "display"));
        let row = text_of(row, "label").or_else(|| text_of(row, "index"));
        format!("{}: {}", row.unwrap_or("row"), shown.unwrap_or("(empty)"))
    });
    let shown: Vec<String> = shown.collect();
    let more = match count.saturating_sub(LISTED_PARTS) {
        0 => String::new(),
        more => format!(", and {more} more row(s)"),
    };
    let column = text_of(column, "name").unwrap_or("Column");
    format!(
        "{column} in SNMP table {name} was {}{more}.",
        shown.join(", ")
    )
}

fn is_plugged_in(optic: &Value) -> bool {
    truthy(optic.get("isPresent"))
}

/// The weakest lane of an optic: the one that takes the link down.
fn lowest_reading(optic: &Value, kind: &str) -> Option<f64> {
    let readings = optic
        .get("measurements")?
        .get(kind)?
        .get("readings")?
        .as_array()?;
    let readings = readings
        .iter()
        .filter_map(|reading| reading.get("value")?.as_f64());
    readings.reduce(f64::min)
}

/// How far an optic's light is below the best day of the last weeks, without today.
fn lost_light(optic: &Value) -> Option<f64> {
    let days = optic
        .pointer("/rxPowerHistory/dailyAverageDbm")?
        .as_array()?;
    let (_, earlier) = days.split_last()?;
    let best = earlier.iter().filter_map(Value::as_f64).reduce(f64::max)?;
    Some(best - lowest_reading(optic, "rxPower")?)
}

fn optics(judged: Judged<'_>) -> Option<String> {
    let Some(all) = list(judged, "/snmpResponse/transceivers") else {
        return Some("Transceivers were not read on this poll.".to_string());
    };
    let scope = option(judged, "interfaceName");
    let optics = all
        .iter()
        .filter(|optic| interface_matches_scope(optic, scope));
    let optics: Vec<&Value> = optics.collect();
    if optics.is_empty() {
        return Some(match scope.filter(|name| *name != EVERY_ENTITY) {
            Some(name) => format!("No transceiver on interface {name}."),
            None => "The device reports no transceivers.".to_string(),
        });
    }
    let count = optics.len();
    // What each optic that is plugged in reads.
    let each = |written: &dyn Fn(&Value) -> String| {
        let plugged_in = optics.iter().filter(|optic| is_plugged_in(optic));
        let read = plugged_in
            .take(LISTED_PARTS)
            .map(|optic| format!("{}: {}", port(optic), written(optic)));
        let read: Vec<String> = read.collect();
        if read.is_empty() {
            "no readings".to_string()
        } else {
            read.join(", ")
        }
    };
    Some(match judged.check_on() {
        extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED => {
            let missing = optics.iter().filter(|optic| {
                let polls = optic.get("missingPolls").and_then(Value::as_u64);
                !is_plugged_in(optic)
                    && polls.unwrap_or(0) >= TRANSCEIVER_MISSING_CONFIRMATION_POLLS
            });
            let missing = missing.count();
            format!("{missing} of {count} transceiver(s) in scope not detected.")
        }
        extra_check_on::SNMP_TRANSCEIVER_READING => {
            let kind = option(judged, "transceiverReading");
            let kinds = [
                ("temperature", "Temperature", "°C", 1),
                ("voltage", "Supply Voltage", "V", 2),
                ("biasCurrent", "Bias Current", "mA", 2),
                ("txPower", "TX Power", "dBm", 2),
                ("rxPower", "RX Power", "dBm", 2),
            ];
            let Some((kind, title, unit, digits)) =
                kinds.into_iter().find(|(known, ..)| Some(*known) == kind)
            else {
                return Some("No transceiver reading is selected on this criteria.".to_string());
            };
            let read = each(&|optic| match lowest_reading(optic, kind) {
                Some(value) => {
                    let is_dark = unit == "dBm" && value <= NO_LIGHT_DBM;
                    let light = if is_dark { " (no light)" } else { "" };
                    let value = format_number_to_fixed(value, digits);
                    format!("{value}{NO_BREAK_SPACE}{unit}{light}")
                }
                None => "no reading".to_string(),
            });
            format!("{title} in scope - {read}.")
        }
        extra_check_on::SNMP_TRANSCEIVER_RX_DROP => {
            let read = each(&|optic| match lost_light(optic) {
                Some(drop) => format!("{} dB", hundredths(drop)),
                None => "no baseline yet".to_string(),
            });
            format!("RX power drop against the best day of the last 30 - {read}.")
        }
        extra_check_on::SNMP_TRANSCEIVER_ALARM | extra_check_on::SNMP_TRANSCEIVER_WARNING => {
            let past = |threshold: &str| {
                let health = optics.iter().filter_map(|optic| text_of(optic, "health"));
                health
                    .filter(|health| health.eq_ignore_ascii_case(threshold))
                    .count()
            };
            format!(
                "{count} transceiver(s) in scope: {} past an alarm threshold, {} past a warning \
                 threshold.",
                past("alarm"),
                past("warning")
            )
        }
        _ => return None,
    })
}

fn trap(judged: Judged<'_>) -> String {
    if judged.at("/snmpTrapResponse").is_none() {
        return "Only evaluated when an SNMP trap arrives from the device.".to_string();
    }
    let oid = judged.text("/snmpTrapResponse/trapOid").unwrap_or("(none)");
    if judged.check_on() == extra_check_on::SNMP_TRAP_RECEIVED {
        return format!("SNMP trap {oid} was received.");
    }
    let varbinds = list(judged, "/snmpTrapResponse/varbinds").unwrap_or_default();
    if varbinds.is_empty() {
        return format!("SNMP trap {oid} carried no varbinds.");
    }
    let varbinds = varbinds.iter().take(LISTED_PARTS).map(|varbind| {
        let value = varbind.get("value").filter(|value| !value.is_null());
        let value = value.map(js_string).unwrap_or_default();
        let oid = text_of(varbind, "oid").unwrap_or_default();
        format!("{oid} = \"{}\"", cut(&value, VARBIND_CHARS))
    });
    let varbinds: Vec<String> = varbinds.collect();
    format!("SNMP trap {oid} carried: {}.", varbinds.join(", "))
}
